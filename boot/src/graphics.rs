//! Linear framebuffer drawing and Zeld OS boot logo composition.

use crate::font::{GLYPH_HEIGHT, GLYPH_WIDTH, glyph};
use zeld_abi::{FramebufferInfo, PixelBitmask, PixelFormat};

/// 24-bit RGB color value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    /// Creates an RGB color.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// Deep midnight slate background color (`#0B0F1A`).
pub const BG_COLOR: RgbColor = RgbColor::new(0x0B, 0x0F, 0x1A);
/// Crisp off-white primary wordmark color (`#F1F5F9`).
pub const FG_COLOR: RgbColor = RgbColor::new(0xF1, 0xF5, 0xF9);
/// Cyan-teal accent bar and emblem highlight (`#38BDF8`).
pub const ACCENT_COLOR: RgbColor = RgbColor::new(0x38, 0xBD, 0xF8);
/// Secondary muted slate label color (`#94A3B8`).
pub const SUBTLE_COLOR: RgbColor = RgbColor::new(0x94, 0xA3, 0xB8);

/// Abstraction over a 2D RGB drawing surface (hardware framebuffer or test buffer).
pub trait PixelSink {
    /// Returns `(width, height)` in pixels.
    fn dimensions(&self) -> (usize, usize);

    /// Draws an axis-aligned solid rectangle clipped to screen bounds.
    fn fill_rect(&mut self, x: usize, y: usize, width: usize, height: usize, color: RgbColor);
}

/// Encodes an [`RgbColor`] into a 32-bit pixel matching the framebuffer layout.
#[must_use]
pub const fn encode_pixel(color: RgbColor, format: PixelFormat, bitmask: PixelBitmask) -> u32 {
    match format {
        PixelFormat::Rgb => u32::from_le_bytes([color.r, color.g, color.b, 0]),
        PixelFormat::Bgr => u32::from_le_bytes([color.b, color.g, color.r, 0]),
        PixelFormat::Bitmask => {
            encode_channel(color.r, bitmask.red)
                | encode_channel(color.g, bitmask.green)
                | encode_channel(color.b, bitmask.blue)
        }
    }
}

const fn encode_channel(value: u8, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let width = (mask >> shift).count_ones();
    if width == 0 {
        return 0;
    }
    let clamped_width = if width > 32 { 32 } else { width };
    let max_val = ((1u64 << clamped_width) - 1) as u32;
    let scaled = ((value as u32) * max_val + 127) / 255;
    (scaled << shift) & mask
}

/// Volatile-write wrapper over a UEFI GOP linear framebuffer.
pub struct LinearFramebuffer {
    base: *mut u32,
    pixel_capacity: usize,
    width: usize,
    height: usize,
    stride: usize,
    format: PixelFormat,
    bitmask: PixelBitmask,
}

impl LinearFramebuffer {
    /// Constructs a [`LinearFramebuffer`] from validated [`FramebufferInfo`].
    ///
    /// # Safety
    ///
    /// `info.addr` must point to a writable, 4-byte aligned, mapped linear
    /// framebuffer valid for at least `info.size` bytes.
    #[must_use]
    pub unsafe fn from_info(info: FramebufferInfo) -> Option<Self> {
        if !info.is_valid() || !info.addr.is_multiple_of(4) {
            return None;
        }
        let Ok(pixel_capacity) = usize::try_from(info.size / 4) else {
            return None;
        };
        let Ok(width) = usize::try_from(info.width) else {
            return None;
        };
        let Ok(height) = usize::try_from(info.height) else {
            return None;
        };
        let Ok(stride) = usize::try_from(info.stride) else {
            return None;
        };
        Some(Self {
            base: info.addr as *mut u32,
            pixel_capacity,
            width,
            height,
            stride,
            format: info.format,
            bitmask: info.bitmask,
        })
    }
}

impl PixelSink for LinearFramebuffer {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn fill_rect(&mut self, x: usize, y: usize, width: usize, height: usize, color: RgbColor) {
        let x_end = x.saturating_add(width).min(self.width);
        let y_end = y.saturating_add(height).min(self.height);
        if x >= x_end || y >= y_end {
            return;
        }
        let encoded = encode_pixel(color, self.format, self.bitmask);
        for row in y..y_end {
            let row_offset = row.saturating_mul(self.stride);
            for col in x..x_end {
                let idx = row_offset + col;
                if idx < self.pixel_capacity {
                    // SAFETY: `idx < pixel_capacity` and `self.base` is valid per
                    // `LinearFramebuffer::from_info` contract.
                    unsafe {
                        self.base.add(idx).write_volatile(encoded);
                    }
                }
            }
        }
    }
}

/// Renders an uppercase string with `scale` pixel magnification and `gap` pixel spacing.
pub fn draw_text<S: PixelSink>(
    sink: &mut S,
    text: &str,
    start_x: usize,
    start_y: usize,
    scale: usize,
    gap: usize,
    color: RgbColor,
) {
    if scale == 0 {
        return;
    }
    let advance = GLYPH_WIDTH * scale + gap;
    let mut cursor_x = start_x;
    for ch in text.chars() {
        let rows = glyph(ch);
        for (row_idx, &row_bits) in rows.iter().enumerate() {
            for col_idx in 0..GLYPH_WIDTH {
                if (row_bits & (0x80 >> col_idx)) != 0 {
                    sink.fill_rect(
                        cursor_x + col_idx * scale,
                        start_y + row_idx * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
        cursor_x = cursor_x.saturating_add(advance);
    }
}

/// Computes `(width, height)` in pixels of a rendered string.
#[must_use]
pub fn measure_text(text: &str, scale: usize, gap: usize) -> (usize, usize) {
    let count = text.chars().count();
    if count == 0 || scale == 0 {
        return (0, 0);
    }
    let width = count * GLYPH_WIDTH * scale + (count - 1) * gap;
    let height = GLYPH_HEIGHT * scale;
    (width, height)
}

/// Paints the dark boot background and draws the centered `"ZELD"` logo and accent mark.
pub fn render_boot_screen<S: PixelSink>(sink: &mut S) {
    let (screen_w, screen_h) = sink.dimensions();
    sink.fill_rect(0, 0, screen_w, screen_h, BG_COLOR);

    // Choose a crisp integer scale that fits comfortably on any display (>= 320px).
    let scale = (screen_w / 64).clamp(3, 10);
    let gap = scale * 2;
    let title = "ZELD";
    let (text_w, text_h) = measure_text(title, scale, gap);

    let title_x = screen_w.saturating_sub(text_w) / 2;
    let title_y = screen_h.saturating_sub(text_h) / 2;

    // Original geometric Zeld emblem bar centered cleanly above/below the wordmark.
    let bar_h = (scale / 2).max(3);
    let bar_y = title_y.saturating_add(text_h + scale);
    sink.fill_rect(title_x, bar_y, text_w, bar_h, ACCENT_COLOR);

    // Corner accent notch on the left of the bar.
    let notch_size = bar_h * 2;
    let notch_y = title_y.saturating_sub(notch_size + scale);
    sink.fill_rect(title_x, notch_y, text_w / 3, bar_h, ACCENT_COLOR);

    // Primary centered "ZELD" wordmark.
    draw_text(sink, title, title_x, title_y, scale, gap, FG_COLOR);

    // Subtle status subtitle beneath the accent bar if vertical space permits.
    let sub_scale = (scale / 4).max(2);
    let sub_gap = sub_scale;
    let subtitle = "UEFI BOOT";
    let (sub_w, sub_h) = measure_text(subtitle, sub_scale, sub_gap);
    let sub_y = bar_y.saturating_add(bar_h + scale * 2);
    if sub_y + sub_h <= screen_h {
        let sub_x = screen_w.saturating_sub(sub_w) / 2;
        draw_text(
            sink,
            subtitle,
            sub_x,
            sub_y,
            sub_scale,
            sub_gap,
            SUBTLE_COLOR,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestBuffer {
        width: usize,
        height: usize,
        pixels: Vec<RgbColor>,
    }

    impl TestBuffer {
        fn new(width: usize, height: usize) -> Self {
            Self {
                width,
                height,
                pixels: vec![RgbColor::new(0, 0, 0); width * height],
            }
        }

        fn pixel_at(&self, x: usize, y: usize) -> RgbColor {
            self.pixels[y * self.width + x]
        }
    }

    impl PixelSink for TestBuffer {
        fn dimensions(&self) -> (usize, usize) {
            (self.width, self.height)
        }

        fn fill_rect(&mut self, x: usize, y: usize, width: usize, height: usize, color: RgbColor) {
            let x_end = x.saturating_add(width).min(self.width);
            let y_end = y.saturating_add(height).min(self.height);
            for row in y..y_end {
                for col in x..x_end {
                    self.pixels[row * self.width + col] = color;
                }
            }
        }
    }

    #[test]
    fn render_boot_screen_paints_background_and_centered_logo() {
        let mut buf = TestBuffer::new(640, 480);
        render_boot_screen(&mut buf);

        // Corners retain dark background.
        assert_eq!(buf.pixel_at(0, 0), BG_COLOR);
        assert_eq!(buf.pixel_at(639, 479), BG_COLOR);

        // Foreground wordmark pixels and accent pixels are drawn in the center region.
        let fg_count = buf.pixels.iter().filter(|&&p| p == FG_COLOR).count();
        let accent_count = buf.pixels.iter().filter(|&&p| p == ACCENT_COLOR).count();
        assert!(fg_count > 500, "expected visible ZELD wordmark pixels");
        assert!(accent_count > 100, "expected accent bar pixels");
    }

    #[test]
    fn pixel_encoding_matches_rgb_bgr_and_bitmask() {
        let c = RgbColor::new(0x12, 0x34, 0x56);
        assert_eq!(
            encode_pixel(c, PixelFormat::Rgb, PixelBitmask::default()),
            0x0056_3412
        );
        assert_eq!(
            encode_pixel(c, PixelFormat::Bgr, PixelBitmask::default()),
            0x0012_3456
        );
        let mask = PixelBitmask {
            red: 0x00FF_0000,
            green: 0x0000_FF00,
            blue: 0x0000_00FF,
            reserved: 0,
        };
        assert_eq!(encode_pixel(c, PixelFormat::Bitmask, mask), 0x0012_3456);
    }
}
