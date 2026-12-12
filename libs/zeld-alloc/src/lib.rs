//! Physical and heap memory allocation primitives for Zeld OS.

#![cfg_attr(not(test), no_std)]

pub mod frame;
pub mod heap;

/// Simple monotonic bump region tracker over an address interval `[base, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BumpRegion {
    next: usize,
    end: usize,
}

impl BumpRegion {
    /// Creates a new [`BumpRegion`] spanning `size` bytes starting at `base`.
    ///
    /// Returns `None` if `base + size` overflows `usize`.
    #[must_use]
    pub const fn new(base: usize, size: usize) -> Option<Self> {
        let Some(end) = base.checked_add(size) else {
            return None;
        };
        Some(Self { next: base, end })
    }

    /// Allocates `size` bytes aligned to `align` (must be a non-zero power of two).
    pub fn allocate(&mut self, size: usize, align: usize) -> Option<usize> {
        if !align.is_power_of_two() || size == 0 {
            return None;
        }
        let mask = align - 1;
        let aligned = self.next.checked_add(mask)? & !mask;
        let after = aligned.checked_add(size)?;
        if after > self.end {
            return None;
        }
        self.next = after;
        Some(aligned)
    }

    /// Remaining unallocated bytes in this region.
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.end.saturating_sub(self.next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bump_region_aligns_and_bounds_checks() {
        let mut region = BumpRegion::new(0x1003, 64).expect("valid range");
        let ptr1 = region.allocate(8, 16).expect("aligned allocation");
        assert_eq!(ptr1, 0x1010);
        assert_eq!(region.remaining(), 0x1043 - 0x1018);

        assert!(region.allocate(128, 8).is_none());
        assert!(region.allocate(4, 3).is_none());
        assert!(region.allocate(0, 8).is_none());
    }
}
