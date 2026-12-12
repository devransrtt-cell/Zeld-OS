//! Shared boot and kernel ABI types for Zeld OS.

#![cfg_attr(not(test), no_std)]

/// Magic number identifying a valid [`BootInfo`] structure (`"ZELDBOOT"`).
pub const ZELD_BOOT_MAGIC: u64 = 0x5A45_4C44_424F_4F54;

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
    pub size: usize,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub format: PixelFormat,
    pub bitmask: PixelBitmask,
}

impl FramebufferInfo {
    /// Returns the total byte size of one scanline assuming 4 bytes per pixel.
    #[must_use]
    pub const fn pitch_bytes(&self) -> Option<usize> {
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

/// Top-level boot information structure passed to `zeld-kernel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct BootInfo {
    pub magic: u64,
    pub framebuffer: Option<FramebufferInfo>,
}

impl BootInfo {
    /// Creates a [`BootInfo`] populated with [`ZELD_BOOT_MAGIC`].
    #[must_use]
    pub const fn new(framebuffer: Option<FramebufferInfo>) -> Self {
        Self {
            magic: ZELD_BOOT_MAGIC,
            framebuffer,
        }
    }

    /// Returns `true` when the magic signature matches [`ZELD_BOOT_MAGIC`].
    #[must_use]
    pub const fn has_valid_magic(&self) -> bool {
        self.magic == ZELD_BOOT_MAGIC
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_info_magic_validates() {
        let info = BootInfo::new(None);
        assert!(info.has_valid_magic());
        assert_eq!(info.magic, 0x5A45_4C44_424F_4F54);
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
        };
        assert!(valid.is_valid());
        assert_eq!(valid.pitch_bytes(), Some(4096));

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
