//! Clean-room intrusive free-list heap allocator (`GlobalAlloc`) for Zeld OS.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::{self, NonNull};
use core::sync::atomic::{AtomicBool, Ordering};

const MIN_BLOCK_SIZE: usize = 16;
const BLOCK_ALIGN: usize = 16;

#[repr(C, align(16))]
struct FreeNode {
    size: usize,
    next: Option<NonNull<FreeNode>>,
}

const _: () = assert!(size_of::<FreeNode>() == MIN_BLOCK_SIZE);
const _: () = assert!(align_of::<FreeNode>() == BLOCK_ALIGN);

/// Intrusive address-ordered free-list allocator with immediate block coalescing.
pub struct LinkedListHeap {
    head: Option<NonNull<FreeNode>>,
    total_bytes: usize,
    free_bytes: usize,
}

// SAFETY: `LinkedListHeap` is only mutated when protected by external synchronization (`LockedHeap`).
unsafe impl Send for LinkedListHeap {}

impl LinkedListHeap {
    /// Creates an uninitialized, empty heap.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            head: None,
            total_bytes: 0,
            free_bytes: 0,
        }
    }

    /// Initializes the heap over the memory range `[start, start + size)`.
    ///
    /// # Safety
    ///
    /// `[start, start + size)` must be valid, writable, exclusively owned memory
    /// that remains mapped for the lifetime of the allocator. Must be called at most once.
    pub unsafe fn init(&mut self, start: usize, size: usize) {
        let Some(end) = start.checked_add(size) else {
            return;
        };
        let aligned_start = align_up_usize(start, BLOCK_ALIGN).unwrap_or(end);
        let aligned_end = end & !(BLOCK_ALIGN - 1);
        if aligned_end <= aligned_start {
            return;
        }
        let usable = aligned_end - aligned_start;
        if usable < MIN_BLOCK_SIZE {
            return;
        }

        let node_ptr = aligned_start as *mut FreeNode;
        // SAFETY: `aligned_start` is 16-byte aligned and `[aligned_start, aligned_end)` is
        // exclusively owned writable memory >= `size_of::<FreeNode>()`.
        unsafe {
            node_ptr.write(FreeNode {
                size: usable,
                next: None,
            });
        }
        self.head = NonNull::new(node_ptr);
        self.total_bytes = usable;
        self.free_bytes = usable;
    }

    /// Total managed bytes in the heap.
    #[must_use]
    pub const fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Currently free bytes available across all free blocks.
    #[must_use]
    pub const fn free_bytes(&self) -> usize {
        self.free_bytes
    }

    /// Allocates a block satisfying `layout`, returning null on OOM or overflow.
    pub fn allocate(&mut self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return layout.align() as *mut u8;
        }
        let eff_align = layout.align().max(BLOCK_ALIGN);
        let Some(alloc_size) = align_up_usize(layout.size().max(MIN_BLOCK_SIZE), BLOCK_ALIGN)
        else {
            return ptr::null_mut();
        };

        let mut prev: Option<NonNull<FreeNode>> = None;
        let mut curr = self.head;

        while let Some(node_nn) = curr {
            let node_addr = node_nn.as_ptr() as usize;
            // SAFETY: Every node in `self.head` points to a valid `FreeNode` in heap memory.
            let (node_size, node_next) = unsafe {
                let r = node_nn.as_ref();
                (r.size, r.next)
            };

            let Some(alloc_start) = align_up_usize(node_addr, eff_align) else {
                prev = curr;
                curr = node_next;
                continue;
            };
            let Some(alloc_end) = alloc_start.checked_add(alloc_size) else {
                prev = curr;
                curr = node_next;
                continue;
            };
            let node_end = node_addr + node_size;

            if alloc_end <= node_end {
                let prefix_size = alloc_start - node_addr;
                let suffix_size = node_end - alloc_end;
                debug_assert!(prefix_size == 0 || prefix_size >= MIN_BLOCK_SIZE);
                debug_assert!(suffix_size == 0 || suffix_size >= MIN_BLOCK_SIZE);

                let suffix_nn = if suffix_size >= MIN_BLOCK_SIZE {
                    let s_ptr = alloc_end as *mut FreeNode;
                    // SAFETY: `[alloc_end, node_end)` is unused, 16-byte aligned, >= 16 bytes.
                    unsafe {
                        s_ptr.write(FreeNode {
                            size: suffix_size,
                            next: node_next,
                        });
                    }
                    NonNull::new(s_ptr)
                } else {
                    node_next
                };

                if prefix_size >= MIN_BLOCK_SIZE {
                    // SAFETY: `node_nn` remains the prefix block; update its size and next.
                    unsafe {
                        let r = node_nn.as_ptr();
                        (*r).size = prefix_size;
                        (*r).next = suffix_nn;
                    }
                } else if let Some(prev_nn) = prev {
                    // SAFETY: `prev_nn` is a valid `FreeNode` in the list.
                    unsafe {
                        (*prev_nn.as_ptr()).next = suffix_nn;
                    }
                } else {
                    self.head = suffix_nn;
                }

                self.free_bytes -= alloc_size;
                return alloc_start as *mut u8;
            }

            prev = curr;
            curr = node_next;
        }

        ptr::null_mut()
    }

    /// Frees a block previously returned by [`Self::allocate`] with the same `layout`.
    ///
    /// # Safety
    ///
    /// `ptr` must have been returned by [`Self::allocate`] with an identical `layout`
    /// and must not be freed more than once.
    pub unsafe fn deallocate(&mut self, ptr: *mut u8, layout: Layout) {
        if layout.size() == 0 || ptr.is_null() {
            return;
        }
        let Some(alloc_size) = align_up_usize(layout.size().max(MIN_BLOCK_SIZE), BLOCK_ALIGN)
        else {
            return;
        };
        let addr = ptr as usize;
        debug_assert!(addr.is_multiple_of(BLOCK_ALIGN));

        self.free_bytes += alloc_size;

        let new_ptr = addr as *mut FreeNode;
        // SAFETY: Caller hands back ownership of `[addr, addr + alloc_size)` which is
        // 16-byte aligned and >= `MIN_BLOCK_SIZE`.
        unsafe {
            new_ptr.write(FreeNode {
                size: alloc_size,
                next: None,
            });
        }
        let Some(new_nn) = NonNull::new(new_ptr) else {
            return;
        };

        // Insert into address-sorted free list and coalesce adjacent neighbors.
        let mut prev: Option<NonNull<FreeNode>> = None;
        let mut curr = self.head;
        while let Some(node_nn) = curr {
            if (node_nn.as_ptr() as usize) > addr {
                break;
            }
            prev = curr;
            // SAFETY: `node_nn` is a valid `FreeNode`.
            curr = unsafe { node_nn.as_ref().next };
        }

        // Link `new_nn -> curr` (and coalesce with `curr` if contiguous).
        if let Some(curr_nn) = curr {
            let curr_addr = curr_nn.as_ptr() as usize;
            if addr + alloc_size == curr_addr {
                // SAFETY: Both blocks are valid and contiguous.
                unsafe {
                    let curr_ref = curr_nn.as_ref();
                    (*new_nn.as_ptr()).size = alloc_size + curr_ref.size;
                    (*new_nn.as_ptr()).next = curr_ref.next;
                }
            } else {
                // SAFETY: `new_nn` is uniquely owned.
                unsafe {
                    (*new_nn.as_ptr()).next = Some(curr_nn);
                }
            }
        }

        // Link `prev -> new_nn` (and coalesce with `prev` if contiguous).
        if let Some(prev_nn) = prev {
            let prev_addr = prev_nn.as_ptr() as usize;
            // SAFETY: `prev_nn` is a valid `FreeNode` in the list.
            let prev_size = unsafe { prev_nn.as_ref().size };
            if prev_addr + prev_size == addr {
                // SAFETY: `prev_nn` and `new_nn` are valid and contiguous.
                unsafe {
                    (*prev_nn.as_ptr()).size = prev_size + (*new_nn.as_ptr()).size;
                    (*prev_nn.as_ptr()).next = (*new_nn.as_ptr()).next;
                }
            } else {
                // SAFETY: `prev_nn` is a valid `FreeNode`.
                unsafe {
                    (*prev_nn.as_ptr()).next = Some(new_nn);
                }
            }
        } else {
            self.head = Some(new_nn);
        }
    }
}

/// Thread-safe, interrupt-safe spinlock wrapper around [`LinkedListHeap`] implementing [`GlobalAlloc`].
pub struct LockedHeap {
    locked: AtomicBool,
    inner: core::cell::UnsafeCell<LinkedListHeap>,
}

// SAFETY: Access to `inner` is serialized by the `locked` atomic flag.
unsafe impl Sync for LockedHeap {}

impl LockedHeap {
    /// Creates an empty [`LockedHeap`] suitable for `static` initialization.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            locked: AtomicBool::new(false),
            inner: core::cell::UnsafeCell::new(LinkedListHeap::empty()),
        }
    }

    /// Initializes the underlying heap over `[start, start + size)`.
    ///
    /// # Safety
    ///
    /// See [`LinkedListHeap::init`].
    pub unsafe fn init(&self, start: usize, size: usize) {
        self.with_lock(|heap| {
            // SAFETY: Caller guarantees `[start, start + size)` validity.
            unsafe { heap.init(start, size) };
        });
    }

    /// Returns `(total_bytes, free_bytes)` statistics.
    #[must_use]
    pub fn stats(&self) -> (usize, usize) {
        self.with_lock(|heap| (heap.total_bytes(), heap.free_bytes()))
    }

    fn with_lock<R>(&self, f: impl FnOnce(&mut LinkedListHeap) -> R) -> R {
        let irq_guard = save_and_disable_irq();
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            while self.locked.load(Ordering::Relaxed) {
                core::hint::spin_loop();
            }
        }
        // SAFETY: `self.locked` was atomically acquired.
        let result = f(unsafe { &mut *self.inner.get() });
        self.locked.store(false, Ordering::Release);
        restore_irq(irq_guard);
        result
    }
}

// SAFETY: `LockedHeap` serializes `LinkedListHeap` operations across CPUs and interrupts.
unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.with_lock(|heap| heap.allocate(layout))
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.with_lock(|heap| {
            // SAFETY: Caller upholds `GlobalAlloc::dealloc` contract.
            unsafe { heap.deallocate(ptr, layout) };
        });
    }
}

const fn align_up_usize(value: usize, align: usize) -> Option<usize> {
    if !align.is_power_of_two() {
        return None;
    }
    let mask = align - 1;
    match value.checked_add(mask) {
        Some(v) => Some(v & !mask),
        None => None,
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn save_and_disable_irq() -> u64 {
    let rflags: u64;
    // SAFETY: Reading `rflags` and disabling interrupts prevents same-CPU IRQ reentrancy.
    unsafe {
        core::arch::asm!(
            "pushfq",
            "pop {flags}",
            "cli",
            flags = out(reg) rflags,
            options(nomem, preserves_flags)
        );
    }
    rflags
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn restore_irq(rflags: u64) {
    if (rflags & (1 << 9)) != 0 {
        // SAFETY: Re-enabling interrupts only if IF was set prior to `save_and_disable_irq`.
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack, preserves_flags));
        }
    }
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn save_and_disable_irq() -> u64 {
    0
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn restore_irq(_rflags: u64) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C, align(4096))]
    struct HeapBacking([u8; 64 * 1024]);

    #[test]
    fn alloc_align_and_coalesce_restores_full_capacity() {
        let mut backing = HeapBacking([0u8; 64 * 1024]);
        let heap = LockedHeap::empty();
        let base = backing.0.as_mut_ptr() as usize;
        // SAFETY: `backing` outlives `heap` inside this test.
        unsafe { heap.init(base, backing.0.len()) };

        let (total, free0) = heap.stats();
        assert_eq!(total, 64 * 1024);
        assert_eq!(free0, total);

        let l1 = Layout::from_size_align(24, 8).unwrap();
        let l2 = Layout::from_size_align(128, 256).unwrap();
        let l3 = Layout::from_size_align(4096, 4096).unwrap();

        // SAFETY: Layouts are valid and non-zero.
        let p1 = unsafe { heap.alloc(l1) };
        let p2 = unsafe { heap.alloc(l2) };
        let p3 = unsafe { heap.alloc(l3) };
        assert!(!p1.is_null());
        assert!(!p2.is_null());
        assert!(!p3.is_null());
        assert_eq!((p2 as usize) % 256, 0);
        assert_eq!((p3 as usize) % 4096, 0);

        // Free out of order (middle, first, last) to exercise left + right coalescing.
        // SAFETY: Each pointer came from `heap.alloc` with the matching layout.
        unsafe {
            heap.dealloc(p2, l2);
            heap.dealloc(p1, l1);
            heap.dealloc(p3, l3);
        }

        let (_, free_after) = heap.stats();
        assert_eq!(free_after, total);

        // Entire heap should now be a single contiguous block again.
        let full = Layout::from_size_align(total, 16).unwrap();
        // SAFETY: `full` matches total capacity.
        let p_full = unsafe { heap.alloc(full) };
        assert!(!p_full.is_null());
        // SAFETY: `p_full` came from `heap.alloc(full)`.
        unsafe { heap.dealloc(p_full, full) };
    }

    #[test]
    fn returns_null_on_oom() {
        let mut backing = HeapBacking([0u8; 64 * 1024]);
        let heap = LockedHeap::empty();
        // SAFETY: `backing` is valid for this test.
        unsafe { heap.init(backing.0.as_mut_ptr() as usize, backing.0.len()) };

        let too_big = Layout::from_size_align(128 * 1024, 16).unwrap();
        // SAFETY: Valid layout.
        assert!(unsafe { heap.alloc(too_big) }.is_null());
    }
}
