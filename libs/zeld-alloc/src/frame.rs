//! Physical 4 KiB frame allocator backed by a bitset derived from [`MemoryRegion`]s.

use zeld_abi::{MemoryRegion, MemoryRegionKind};

/// Size of a standard x86_64 physical memory frame (4 KiB).
pub const FRAME_SIZE: u64 = 4096;

/// Lowest physical address handed out for general kernel allocations (reserves first 1 MiB
/// for legacy BIOS / SMP startup trampolines).
pub const MIN_ALLOCATABLE_PHYS: u64 = 0x0010_0000;

/// Bitmap-backed physical 4 KiB frame allocator.
///
/// Bit value `0` means free, `1` means allocated/reserved.
pub struct BitmapFrameAllocator<'a> {
    words: &'a mut [u64],
    total_frames: usize,
    free_frames: usize,
    next_hint: usize,
}

impl<'a> BitmapFrameAllocator<'a> {
    /// Returns the number of `u64` bitmap words required to track `frame_count` frames.
    #[must_use]
    pub const fn words_for_frames(frame_count: usize) -> usize {
        frame_count.div_ceil(64)
    }

    /// Initializes the bitmap allocator from `regions`, reserving `[0, MIN_ALLOCATABLE_PHYS)`
    /// as well as `[bitmap_phys, bitmap_phys + bitmap_bytes)` and any non-usable regions.
    pub fn from_memory_map(
        words: &'a mut [u64],
        regions: &[MemoryRegion],
        max_phys_limit: u64,
        reserved_ranges: &[(u64, u64)],
    ) -> Self {
        words.fill(u64::MAX);

        let max_trackable = (words.len() as u64)
            .saturating_mul(64)
            .saturating_mul(FRAME_SIZE);
        let effective_limit = max_phys_limit.min(max_trackable);
        let total_frames = (effective_limit / FRAME_SIZE) as usize;

        let mut alloc = Self {
            words,
            total_frames,
            free_frames: 0,
            next_hint: (MIN_ALLOCATABLE_PHYS / FRAME_SIZE) as usize,
        };

        for region in regions {
            if region.kind != MemoryRegionKind::Usable {
                continue;
            }
            let Some(end) = region.end() else {
                continue;
            };
            let start = align_up_4k(region.start.max(MIN_ALLOCATABLE_PHYS));
            let clamped_end = align_down_4k(end.min(effective_limit));
            if clamped_end <= start {
                continue;
            }
            let first_frame = (start / FRAME_SIZE) as usize;
            let last_frame = (clamped_end / FRAME_SIZE) as usize;
            for frame in first_frame..last_frame {
                alloc.mark_free_internal(frame);
            }
        }

        for &(res_start, res_len) in reserved_ranges {
            if res_len == 0 {
                continue;
            }
            let res_end = res_start.saturating_add(res_len);
            let start = align_down_4k(res_start);
            let end = align_up_4k(res_end).min(effective_limit);
            if end <= start {
                continue;
            }
            let first_frame = (start / FRAME_SIZE) as usize;
            let last_frame = (end / FRAME_SIZE) as usize;
            for frame in first_frame..last_frame {
                alloc.mark_used_internal(frame);
            }
        }

        alloc
    }

    /// Total frames tracked up to the configured physical limit.
    #[must_use]
    pub const fn total_frames(&self) -> usize {
        self.total_frames
    }

    /// Number of currently free 4 KiB frames.
    #[must_use]
    pub const fn free_frames(&self) -> usize {
        self.free_frames
    }

    /// Allocates a single 4 KiB physical frame, returning its physical base address.
    pub fn alloc_frame(&mut self) -> Option<u64> {
        if self.free_frames == 0 || self.total_frames == 0 {
            return None;
        }
        let word_count = Self::words_for_frames(self.total_frames);
        let start_word = (self.next_hint / 64).min(word_count.saturating_sub(1));

        for offset in 0..word_count {
            let word_idx = (start_word + offset) % word_count;
            let word = self.words[word_idx];
            if word != u64::MAX {
                let bit = (!word).trailing_zeros() as usize;
                let frame = word_idx * 64 + bit;
                if frame < self.total_frames {
                    self.mark_used_internal(frame);
                    self.next_hint = (frame + 1) % self.total_frames;
                    return Some((frame as u64) * FRAME_SIZE);
                }
            }
        }
        None
    }

    /// Allocates `count` contiguous 4 KiB physical frames, returning the base physical address.
    pub fn alloc_contiguous(&mut self, count: usize) -> Option<u64> {
        if count == 0 {
            return None;
        }
        if count == 1 {
            return self.alloc_frame();
        }
        if self.free_frames < count {
            return None;
        }

        let start_frame = (MIN_ALLOCATABLE_PHYS / FRAME_SIZE) as usize;
        let mut run_start = start_frame;
        let mut run_len = 0usize;

        for frame in start_frame..self.total_frames {
            if self.is_free(frame) {
                if run_len == 0 {
                    run_start = frame;
                }
                run_len += 1;
                if run_len == count {
                    for f in run_start..run_start + count {
                        self.mark_used_internal(f);
                    }
                    self.next_hint = (run_start + count) % self.total_frames;
                    return Some((run_start as u64) * FRAME_SIZE);
                }
            } else {
                run_len = 0;
            }
        }
        None
    }

    /// Frees a previously allocated 4 KiB frame at physical address `phys`.
    ///
    /// Returns `false` if `phys` is unaligned, out of range, or already free.
    pub fn free_frame(&mut self, phys: u64) -> bool {
        if !phys.is_multiple_of(FRAME_SIZE) || phys < MIN_ALLOCATABLE_PHYS {
            return false;
        }
        let frame = (phys / FRAME_SIZE) as usize;
        if frame >= self.total_frames || self.is_free(frame) {
            return false;
        }
        self.mark_free_internal(frame);
        if frame < self.next_hint {
            self.next_hint = frame;
        }
        true
    }

    #[inline]
    fn is_free(&self, frame: usize) -> bool {
        if frame >= self.total_frames {
            return false;
        }
        let word = self.words[frame / 64];
        (word & (1u64 << (frame % 64))) == 0
    }

    #[inline]
    fn mark_free_internal(&mut self, frame: usize) {
        if frame >= self.total_frames {
            return;
        }
        let mask = 1u64 << (frame % 64);
        let word = &mut self.words[frame / 64];
        if (*word & mask) != 0 {
            *word &= !mask;
            self.free_frames += 1;
        }
    }

    #[inline]
    fn mark_used_internal(&mut self, frame: usize) {
        if frame >= self.total_frames {
            return;
        }
        let mask = 1u64 << (frame % 64);
        let word = &mut self.words[frame / 64];
        if (*word & mask) == 0 {
            *word |= mask;
            self.free_frames -= 1;
        }
    }
}

const fn align_down_4k(addr: u64) -> u64 {
    addr & !(FRAME_SIZE - 1)
}

const fn align_up_4k(addr: u64) -> u64 {
    let mask = FRAME_SIZE - 1;
    addr.saturating_add(mask) & !mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_reserves_and_frees_frames() {
        // Track 4 MiB = 1024 frames = 16 u64 words.
        let mut words = [0u64; 16];
        let regions = [
            MemoryRegion::new(0x0, 0x0010_0000, MemoryRegionKind::Usable), // below 1 MiB: reserved
            MemoryRegion::new(0x0010_0000, 0x0010_0000, MemoryRegionKind::Usable), // 1 MiB..2 MiB (256 frames)
            MemoryRegion::new(0x0020_0000, 0x0002_0000, MemoryRegionKind::KernelAndModules),
            MemoryRegion::new(0x0022_0000, 0x000E_0000, MemoryRegionKind::Usable), // 224 frames
        ];
        // Reserve 2 frames inside [0x10_0000, 0x10_2000) (e.g. bitmap itself).
        let reserved = [(0x0010_0000, 0x2000)];
        let mut alloc =
            BitmapFrameAllocator::from_memory_map(&mut words, &regions, 0x0040_0000, &reserved);

        assert_eq!(alloc.free_frames(), 256 + 224 - 2);

        let f1 = alloc.alloc_frame().expect("first frame");
        assert_eq!(f1, 0x0010_2000);
        let f2 = alloc.alloc_frame().expect("second frame");
        assert_eq!(f2, 0x0010_3000);

        // Double free rejected, valid free restores count.
        assert!(alloc.free_frame(f1));
        assert!(!alloc.free_frame(f1));
        assert!(!alloc.free_frame(0x0001_0000)); // below 1 MiB
        assert!(!alloc.free_frame(0x0010_0005)); // unaligned

        let contig = alloc.alloc_contiguous(4).expect("4 contiguous frames");
        assert_eq!(contig, 0x0010_4000);
    }
}
