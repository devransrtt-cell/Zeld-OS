//! Global physical 4 KiB frame allocator backed by `zeld_alloc::frame::BitmapFrameAllocator`.

use crate::sync::IrqSpinLock;
use zeld_abi::{BootInfo, MemoryRegion, MemoryRegionKind};
use zeld_alloc::frame::{BitmapFrameAllocator, FRAME_SIZE, MIN_ALLOCATABLE_PHYS};

/// Maximum physical memory tracked by the boot bitmap (16 GiB).
const MAX_TRACKED_PHYS: u64 = 16 * 1024 * 1024 * 1024;

struct FrameState {
    allocator: Option<BitmapFrameAllocator<'static>>,
    hhdm_offset: u64,
}

static FRAME_STATE: IrqSpinLock<FrameState> = IrqSpinLock::new(FrameState {
    allocator: None,
    hhdm_offset: 0,
});

/// Initializes the global physical frame allocator from [`BootInfo`].
///
/// # Safety
///
/// Must be called once during BSP boot while `BootInfo::memory_map()` and HHDM are valid.
pub unsafe fn init(info: &BootInfo) -> (usize, usize) {
    // SAFETY: Caller guarantees `info.memory_map()` is mapped and valid.
    let regions = unsafe { info.memory_map() };

    let mut max_phys = 0u64;
    for r in regions {
        if matches!(
            r.kind,
            MemoryRegionKind::Usable
                | MemoryRegionKind::BootloaderReclaimable
                | MemoryRegionKind::KernelAndModules
                | MemoryRegionKind::AcpiReclaimable
                | MemoryRegionKind::AcpiNvs
        ) && let Some(end) = r.end()
        {
            max_phys = max_phys.max(end);
        }
    }
    let tracked_limit = align_up_4k(max_phys).min(MAX_TRACKED_PHYS);
    let frame_count = (tracked_limit / FRAME_SIZE) as usize;
    let word_count = BitmapFrameAllocator::words_for_frames(frame_count).max(1);
    let bitmap_bytes = (word_count * size_of::<u64>()) as u64;
    let bitmap_aligned_bytes = align_up_4k(bitmap_bytes);

    let bitmap_phys = find_bitmap_region(regions, bitmap_aligned_bytes)
        .expect("no usable physical region large enough for frame bitmap");

    let bitmap_virt = info
        .phys_to_virt(bitmap_phys)
        .expect("bitmap virtual address overflow") as *mut u64;

    // SAFETY: `bitmap_phys.. + bitmap_aligned_bytes` lies inside a `Usable` region,
    // is 4 KiB aligned, and is mapped via `hhdm_offset`.
    let bitmap_slice = unsafe { core::slice::from_raw_parts_mut(bitmap_virt, word_count) };

    let boot_info_phys = (core::ptr::from_ref(info) as u64).saturating_sub(info.hhdm_offset);
    let mmap_bytes = info
        .memory_map_len
        .saturating_mul(size_of::<MemoryRegion>() as u64);

    let reserved = [
        (bitmap_phys, bitmap_aligned_bytes),
        (info.kernel_phys_base, info.kernel_size),
        (boot_info_phys, FRAME_SIZE),
        (info.memory_map_phys, mmap_bytes),
    ];

    let allocator =
        BitmapFrameAllocator::from_memory_map(bitmap_slice, regions, tracked_limit, &reserved);
    let total = allocator.total_frames();
    let free = allocator.free_frames();

    let mut guard = FRAME_STATE.lock();
    guard.allocator = Some(allocator);
    guard.hhdm_offset = info.hhdm_offset;

    (total, free)
}

fn find_bitmap_region(regions: &[MemoryRegion], needed_bytes: u64) -> Option<u64> {
    for r in regions {
        if r.kind != MemoryRegionKind::Usable {
            continue;
        }
        let Some(end) = r.end() else {
            continue;
        };
        let start = align_up_4k(r.start.max(MIN_ALLOCATABLE_PHYS));
        if end > start && (end - start) >= needed_bytes {
            return Some(start);
        }
    }
    None
}

/// Allocates one 4 KiB physical frame.
#[must_use]
pub fn alloc_frame() -> Option<u64> {
    FRAME_STATE
        .lock()
        .allocator
        .as_mut()
        .and_then(BitmapFrameAllocator::alloc_frame)
}

/// Allocates one 4 KiB physical frame and zeroes its contents via HHDM.
#[must_use]
pub fn alloc_zeroed_frame() -> Option<u64> {
    let mut guard = FRAME_STATE.lock();
    let hhdm = guard.hhdm_offset;
    let phys = guard
        .allocator
        .as_mut()
        .and_then(BitmapFrameAllocator::alloc_frame)?;
    let virt = hhdm.checked_add(phys)? as *mut u8;
    // SAFETY: Newly allocated frame is mapped in HHDM and uniquely owned.
    unsafe {
        virt.write_bytes(0, FRAME_SIZE as usize);
    }
    Some(phys)
}

/// Allocates `count` contiguous 4 KiB physical frames.
#[must_use]
pub fn alloc_contiguous(count: usize) -> Option<u64> {
    FRAME_STATE
        .lock()
        .allocator
        .as_mut()
        .and_then(|a| a.alloc_contiguous(count))
}

/// Frees a physical frame previously allocated by [`alloc_frame`].
pub fn free_frame(phys: u64) -> bool {
    FRAME_STATE
        .lock()
        .allocator
        .as_mut()
        .is_some_and(|a| a.free_frame(phys))
}

/// Returns `(total_frames, free_frames)`.
#[must_use]
pub fn stats() -> (usize, usize) {
    let guard = FRAME_STATE.lock();
    guard
        .allocator
        .as_ref()
        .map_or((0, 0), |a| (a.total_frames(), a.free_frames()))
}

/// Returns the active HHDM offset recorded at frame-allocator initialization.
#[must_use]
pub fn hhdm_offset() -> u64 {
    FRAME_STATE.lock().hhdm_offset
}

const fn align_up_4k(addr: u64) -> u64 {
    let mask = FRAME_SIZE - 1;
    addr.saturating_add(mask) & !mask
}
