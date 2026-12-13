//! Double-buffered 32-bit RGB canvas and GOP linear framebuffer presenter.

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use zeld_abi::FramebufferInfo;
use zeld_abi::{PixelBitmask, PixelFormat};

use super::font::{GLYPH_W, glyph};

/// Software backbuffer storing `0x00RRGGBB` pixels before flushing to GOP VRAM.
pub struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u32>,
}

impl Canvas {
    /// Allocates a black canvas of `width x height` pixels.
    #[must_use]
    pub fn new(width: usize, height: usize) -> Self {
        let len = width.saturating_mul(height);
        Self {
            width,
            height,
            pixels: vec![0; len],
        }
    }

    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    #[must_use]
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    /// Fills a clipped rectangle with `rgb` (`0x00RRGGBB`).
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = (x.saturating_add(w)).min(self.width as i32).max(0) as usize;
        let y1 = (y.saturating_add(h)).min(self.height as i32).max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for row in y0..y1 {
            let start = row * self.width + x0;
            let end = row * self.width + x1;
            self.pixels[start..end].fill(rgb);
        }
    }

    /// Fills a clipped rectangle with a vertical linear gradient from `top_rgb` to `bottom_rgb`.
    pub fn fill_gradient_v(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        top_rgb: u32,
        bottom_rgb: u32,
    ) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = (x.saturating_add(w)).min(self.width as i32).max(0) as usize;
        let y1 = (y.saturating_add(h)).min(self.height as i32).max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let span = (h - 1).max(1) as i64;
        let r0 = ((top_rgb >> 16) & 0xFF) as i64;
        let g0 = ((top_rgb >> 8) & 0xFF) as i64;
        let b0 = (top_rgb & 0xFF) as i64;
        let r1 = ((bottom_rgb >> 16) & 0xFF) as i64;
        let g1 = ((bottom_rgb >> 8) & 0xFF) as i64;
        let b1 = (bottom_rgb & 0xFF) as i64;

        for row in y0..y1 {
            let t = (row as i64 - y as i64).clamp(0, span);
            let r = (r0 + ((r1 - r0) * t) / span) as u32;
            let g = (g0 + ((g1 - g0) * t) / span) as u32;
            let b = (b0 + ((b1 - b0) * t) / span) as u32;
            let color = (r << 16) | (g << 8) | b;
            let start = row * self.width + x0;
            let end = row * self.width + x1;
            self.pixels[start..end].fill(color);
        }
    }

    /// Draws a 1-pixel outline rectangle.
    pub fn draw_rect_outline(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.fill_rect(x, y, w, 1, rgb);
        self.fill_rect(x, y + h - 1, w, 1, rgb);
        self.fill_rect(x, y, 1, h, rgb);
        self.fill_rect(x + w - 1, y, 1, h, rgb);
    }

    /// Draws one 8x8 glyph scaled by `scale` (`>= 1`).
    pub fn draw_char_scaled(&mut self, x: i32, y: i32, ch: char, rgb: u32, scale: usize) {
        let scale_i = scale.max(1) as i32;
        let bits = glyph(ch);
        for (row, &row_bits) in bits.iter().enumerate() {
            if row_bits == 0 {
                continue;
            }
            for col in 0..GLYPH_W {
                if (row_bits & (1 << (7 - col))) != 0 {
                    self.fill_rect(
                        x + (col as i32) * scale_i,
                        y + (row as i32) * scale_i,
                        scale_i,
                        scale_i,
                        rgb,
                    );
                }
            }
        }
    }

    /// Draws single-line ASCII text at `(x, y)` in `rgb`.
    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, rgb: u32) {
        self.draw_text_scaled(x, y, text, rgb, 1);
    }

    /// Draws single-line ASCII text scaled by `scale`.
    pub fn draw_text_scaled(&mut self, x: i32, y: i32, text: &str, rgb: u32, scale: usize) {
        let step = (GLYPH_W * scale.max(1)) as i32;
        let mut cx = x;
        for ch in text.chars() {
            if ch != ' ' {
                self.draw_char_scaled(cx, y, ch, rgb, scale);
            }
            cx = cx.saturating_add(step);
        }
    }

    /// Draws a crisp 12x16 arrow cursor with dark border and white fill at `(x, y)`.
    pub fn draw_cursor(&mut self, x: i32, y: i32) {
        const CURSOR: [&[u8; 12]; 16] = [
            b"X...........",
            b"XX..........",
            b"XWX.........",
            b"XWWX........",
            b"XWWWX.......",
            b"XWWWWX......",
            b"XWWWWWX.....",
            b"XWWWWWWX....",
            b"XWWWWWWWX...",
            b"XWWWWWWWWX..",
            b"XWWWWWXXXXX.",
            b"XWWXWWX.....",
            b"XWX.XWWX....",
            b"XX..XWWX....",
            b"X....XWWX...",
            b".....XXXX...",
        ];
        for (dy, row) in CURSOR.iter().enumerate() {
            let py = y + dy as i32;
            if py < 0 || py >= self.height as i32 {
                continue;
            }
            for (dx, &cell) in row.iter().enumerate() {
                let px = x + dx as i32;
                if px < 0 || px >= self.width as i32 {
                    continue;
                }
                let color = match cell {
                    b'X' => 0x0B0F1A,
                    b'W' => 0xF8FAFC,
                    _ => continue,
                };
                self.pixels[py as usize * self.width + px as usize] = color;
            }
        }
    }

    /// Copies the software backbuffer to the hardware GOP linear framebuffer via HHDM.
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    pub fn present_to_framebuffer(&self, fb: &FramebufferInfo, hhdm_offset: u64) {
        if !fb.is_valid() {
            return;
        }
        let Some(virt) = hhdm_offset.checked_add(fb.addr) else {
            return;
        };
        let copy_w = self.width.min(fb.width as usize);
        let copy_h = self.height.min(fb.height as usize);
        let stride = fb.stride as usize;
        let dst_base = virt as *mut u32;

        for row in 0..copy_h {
            let src_row = &self.pixels[row * self.width..row * self.width + copy_w];
            // SAFETY: `fb.is_valid()` verifies `stride * height * 4 <= fb.size`, and paging
            // maps `[hhdm_offset + fb.addr, hhdm_offset + fb.addr + fb.size)`.
            let dst_row =
                unsafe { core::slice::from_raw_parts_mut(dst_base.add(row * stride), copy_w) };
            match fb.format {
                PixelFormat::Bgr => {
                    // 0x00RRGGBB in little-endian memory is [BB, GG, RR, 00], matching GOP BGR.
                    dst_row.copy_from_slice(src_row);
                }
                PixelFormat::Rgb | PixelFormat::Bitmask => {
                    for (dst, &rgb) in dst_row.iter_mut().zip(src_row.iter()) {
                        *dst = encode_pixel(rgb, fb.format, fb.bitmask);
                    }
                }
            }
        }
    }
}

/// Converts canonical `0x00RRGGBB` into the target [`PixelFormat`].
#[must_use]
pub const fn encode_pixel(rgb: u32, format: PixelFormat, mask: PixelBitmask) -> u32 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    match format {
        PixelFormat::Bgr => rgb,
        PixelFormat::Rgb => r | (g << 8) | (b << 16),
        PixelFormat::Bitmask => {
            scale_channel(r, mask.red) | scale_channel(g, mask.green) | scale_channel(b, mask.blue)
        }
    }
}

const fn scale_channel(value: u32, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    if bits == 0 {
        return 0;
    }
    let max_val = (1u32 << bits) - 1;
    let scaled = (value * max_val) / 255;
    (scaled << shift) & mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_draws_rects_text_and_clips_safely() {
        let mut canvas = Canvas::new(32, 24);
        canvas.fill_rect(-4, -4, 12, 10, 0x112233);
        assert_eq!(canvas.pixels()[0], 0x112233);
        assert_eq!(canvas.pixels()[7], 0x112233);
        assert_eq!(canvas.pixels()[8], 0);

        canvas.draw_text(8, 8, "Z", 0xFFFFFF);
        assert!(canvas.pixels().iter().any(|&p| p == 0xFFFFFF));

        assert_eq!(
            encode_pixel(0x112233, PixelFormat::Rgb, PixelBitmask::default()),
            0x0033_2211
        );
        assert_eq!(
            encode_pixel(0x112233, PixelFormat::Bgr, PixelBitmask::default()),
            0x0011_2233
        );
    }
}
