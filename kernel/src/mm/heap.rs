//! Global kernel heap powered by `zeld_alloc::heap::LockedHeap`.

use zeld_alloc::heap::LockedHeap;

/// Kernel-wide `#[global_allocator]` instance.
#[cfg_attr(all(target_arch = "x86_64", target_os = "none"), global_allocator)]
pub static KERNEL_HEAP: LockedHeap = LockedHeap::empty();

/// Initializes the kernel heap over the mapped `[start, start + size)` virtual region.
///
/// # Safety
///
/// `[start, start + size)` must be mapped, writable, and exclusively owned by the kernel heap.
pub unsafe fn init(start: usize, size: usize) {
    // SAFETY: Caller guarantees mapped virtual heap region.
    unsafe { KERNEL_HEAP.init(start, size) };
}

/// Returns `(total_bytes, free_bytes)` of the kernel heap.
#[must_use]
pub fn stats() -> (usize, usize) {
    KERNEL_HEAP.stats()
}
