//! Shared boot and kernel ABI types for Zeld OS.

#![cfg_attr(not(test), no_std)]

/// Magic number identifying a valid [`BootInfo`] structure (`"ZELDBOOT"`).
pub const ZELD_BOOT_MAGIC: u64 = 0x5A45_4C44_424F_4F54;

/// Default Higher-Half Direct Map (HHDM) virtual base address for physical RAM.
pub const HHDM_OFFSET: u64 = 0xFFFF_8000_0000_0000;

/// Virtual base address where the higher-half kernel ELF is linked.
pub const KERNEL_VIRT_BASE: u64 = 0xFFFF_FFFF_8000_0000;

/// Pixel memory layout reported by UEFI GOP or a linear framebuffer device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum PixelFormat {
    /// 32-bit little-endian `[R, G, B, _]` pixel format.
    Rgb = 0,
    /// 32-bit little-endian `[B, G, R, _]` pixel format.
    Bgr = 1,
    /// Custom 32-bit bitmask format defined by [`PixelBitmask`].
    Bitmask = 2,
}

/// Bitmasks used when [`PixelFormat::Bitmask`] is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(C)]
pub struct PixelBitmask {
    pub red: u32,
    pub green: u32,
    pub blue: u32,
    pub reserved: u32,
}

/// Linear framebuffer descriptor handed off from the bootloader to the kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct FramebufferInfo {
    pub addr: u64,
    pub size: u64,
    pub width: u64,
    pub height: u64,
    pub stride: u64,
    pub format: PixelFormat,
    pub bitmask: PixelBitmask,
    pub _reserved: u32,
}

impl FramebufferInfo {
    /// Returns a zeroed placeholder [`FramebufferInfo`] for use when no framebuffer is present.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            addr: 0,
            size: 0,
            width: 0,
            height: 0,
            stride: 0,
            format: PixelFormat::Rgb,
            bitmask: PixelBitmask {
                red: 0,
                green: 0,
                blue: 0,
                reserved: 0,
            },
            _reserved: 0,
        }
    }

    /// Returns the total byte size of one scanline assuming 4 bytes per pixel.
    #[must_use]
    pub const fn pitch_bytes(&self) -> Option<u64> {
        self.stride.checked_mul(4)
    }

    /// Validates that the framebuffer dimensions and stride fit within `size`.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        if self.addr == 0 || self.width == 0 || self.height == 0 || self.stride < self.width {
            return false;
        }
        let Some(pitch) = self.pitch_bytes() else {
            return false;
        };
        let Some(required) = pitch.checked_mul(self.height) else {
            return false;
        };
        required <= self.size
    }
}

/// Classification of a physical memory region passed from the bootloader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum MemoryRegionKind {
    /// Free conventional RAM usable by the kernel's physical frame allocator.
    Usable = 0,
    /// Firmware-reserved or MMIO region that must never be allocated.
    Reserved = 1,
    /// ACPI tables that can be reclaimed once parsed.
    AcpiReclaimable = 2,
    /// ACPI non-volatile storage that must remain untouched.
    AcpiNvs = 3,
    /// Bootloader code/data (boot info, initial page tables, stack) reclaimable later.
    BootloaderReclaimable = 4,
    /// Loaded kernel image and initial modules.
    KernelAndModules = 5,
    /// Defective RAM reported by firmware.
    Unusable = 6,
}

/// Single physical memory map descriptor in `[start, start + len)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct MemoryRegion {
    pub start: u64,
    pub len: u64,
    pub kind: MemoryRegionKind,
    pub _reserved: u32,
}

impl MemoryRegion {
    /// Creates a new [`MemoryRegion`].
    #[must_use]
    pub const fn new(start: u64, len: u64, kind: MemoryRegionKind) -> Self {
        Self {
            start,
            len,
            kind,
            _reserved: 0,
        }
    }

    /// Returns the exclusive end address if `start + len` does not overflow.
    #[must_use]
    pub const fn end(&self) -> Option<u64> {
        self.start.checked_add(self.len)
    }
}

/// Top-level boot information structure passed to `zeld-kernel` using strict C ABI layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct BootInfo {
    pub magic: u64,
    pub hhdm_offset: u64,
    pub kernel_phys_base: u64,
    pub kernel_virt_base: u64,
    pub kernel_size: u64,
    pub rsdp_phys: u64,
    pub memory_map_phys: u64,
    pub memory_map_len: u64,
    pub has_framebuffer: u32,
    pub _pad: u32,
    pub framebuffer: FramebufferInfo,
}

impl BootInfo {
    /// Creates an empty [`BootInfo`] populated with [`ZELD_BOOT_MAGIC`] and [`HHDM_OFFSET`].
    #[must_use]
    pub const fn new(framebuffer: Option<FramebufferInfo>) -> Self {
        let (has_framebuffer, fb) = match framebuffer {
            Some(fb) => (1, fb),
            None => (0, FramebufferInfo::empty()),
        };
        Self {
            magic: ZELD_BOOT_MAGIC,
            hhdm_offset: HHDM_OFFSET,
            kernel_phys_base: 0,
            kernel_virt_base: KERNEL_VIRT_BASE,
            kernel_size: 0,
            rsdp_phys: 0,
            memory_map_phys: 0,
            memory_map_len: 0,
            has_framebuffer,
            _pad: 0,
            framebuffer: fb,
        }
    }

    /// Returns `true` when the magic signature matches [`ZELD_BOOT_MAGIC`].
    #[must_use]
    pub const fn has_valid_magic(&self) -> bool {
        self.magic == ZELD_BOOT_MAGIC
    }

    /// Returns the framebuffer descriptor if the bootloader provided one.
    #[must_use]
    pub const fn framebuffer(&self) -> Option<FramebufferInfo> {
        if self.has_framebuffer != 0 {
            Some(self.framebuffer)
        } else {
            None
        }
    }

    /// Converts a physical address to its higher-half direct-map virtual address.
    #[must_use]
    pub const fn phys_to_virt(&self, phys: u64) -> Option<u64> {
        self.hhdm_offset.checked_add(phys)
    }

    /// Returns the physical memory map slice via the HHDM mapping.
    ///
    /// # Safety
    ///
    /// `memory_map_phys` and `memory_map_len` must describe an initialized,
    /// properly aligned array of [`MemoryRegion`] mapped at `hhdm_offset + memory_map_phys`.
    #[must_use]
    pub unsafe fn memory_map(&self) -> &[MemoryRegion] {
        if self.memory_map_phys == 0 || self.memory_map_len == 0 {
            return &[];
        }
        let Some(virt) = self.phys_to_virt(self.memory_map_phys) else {
            return &[];
        };
        let Ok(len) = usize::try_from(self.memory_map_len) else {
            return &[];
        };
        // SAFETY: Caller guarantees `memory_map_phys.. + memory_map_len` is valid and mapped.
        unsafe { core::slice::from_raw_parts(virt as *const MemoryRegion, len) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_info_magic_and_hhdm_validate() {
        let info = BootInfo::new(None);
        assert!(info.has_valid_magic());
        assert_eq!(info.magic, 0x5A45_4C44_424F_4F54);
        assert_eq!(info.hhdm_offset, HHDM_OFFSET);
        assert_eq!(info.phys_to_virt(0x1000), Some(HHDM_OFFSET + 0x1000));
        assert!(info.framebuffer().is_none());
    }

    #[test]
    fn memory_region_end_checks_overflow() {
        let r = MemoryRegion::new(0x10_0000, 0x20_0000, MemoryRegionKind::Usable);
        assert_eq!(r.end(), Some(0x30_0000));

        let overflow = MemoryRegion::new(u64::MAX - 4, 8, MemoryRegionKind::Reserved);
        assert_eq!(overflow.end(), None);
    }

    #[test]
    fn framebuffer_validation_checks_bounds_and_stride() {
        let valid = FramebufferInfo {
            addr: 0xE000_0000,
            size: 1024 * 768 * 4,
            width: 800,
            height: 600,
            stride: 1024,
            format: PixelFormat::Bgr,
            bitmask: PixelBitmask::default(),
            _reserved: 0,
        };
        assert!(valid.is_valid());
        assert_eq!(valid.pitch_bytes(), Some(4096));

        let info = BootInfo::new(Some(valid));
        assert_eq!(info.framebuffer(), Some(valid));

        let bad_stride = FramebufferInfo {
            stride: 640,
            ..valid
        };
        assert!(!bad_stride.is_valid());

        let too_small = FramebufferInfo {
            size: 1024,
            ..valid
        };
        assert!(!too_small.is_valid());
    }
}
