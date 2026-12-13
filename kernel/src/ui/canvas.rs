//! Double-buffered 32-bit compositor canvas with alpha blending, anti-aliased
//! rounded geometry, aurora wallpaper generation, and dirty-rect GOP presentation.

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use zeld_abi::FramebufferInfo;
use zeld_abi::{PixelBitmask, PixelFormat};

use super::font::{GLYPH_W, glyph};

/// Screen-space rectangle used for dirty-region tracking and clipped blitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    #[must_use]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// Returns the bounding rectangle containing both `self` and `other`.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self
            .x
            .saturating_add(self.w)
            .max(other.x.saturating_add(other.w));
        let y1 = self
            .y
            .saturating_add(self.h)
            .max(other.y.saturating_add(other.h));
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0),
            h: (y1 - y0).max(0),
        }
    }

    /// Returns `true` if `self` and `other` share at least one pixel.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        self.x < other.x.saturating_add(other.w)
            && self.x.saturating_add(self.w) > other.x
            && self.y < other.y.saturating_add(other.h)
            && self.y.saturating_add(self.h) > other.y
    }

    /// Clamps this rectangle to `[0..max_w, 0..max_h]`.
    #[must_use]
    pub fn clamp(self, max_w: usize, max_h: usize) -> Option<Self> {
        let x0 = self.x.max(0);
        let y0 = self.y.max(0);
        let x1 = self.x.saturating_add(self.w).min(max_w as i32);
        let y1 = self.y.saturating_add(self.h).min(max_h as i32);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Self {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    }
}

/// Software backbuffer storing `0x00RRGGBB` pixels before dirty-rect flushing to GOP VRAM.
pub struct Canvas {
    width: usize,
    height: usize,
    clip: Rect,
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
            clip: Rect::new(0, 0, width as i32, height as i32),
            pixels: vec![0; len],
        }
    }

    /// Restricts all subsequent drawing operations to `rect` (or full canvas if `None`).
    pub fn set_clip(&mut self, rect: Option<Rect>) {
        let full = Rect::new(0, 0, self.width as i32, self.height as i32);
        self.clip = match rect.and_then(|r| r.clamp(self.width, self.height)) {
            Some(c) => c,
            None => full,
        };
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

    /// Restores a rectangular region from the pre-rendered wallpaper.
    pub fn restore_wallpaper_rect(&mut self, wallpaper: &[u32], rect: Rect) {
        self.blit_wallpaper_rect(wallpaper, rect);
    }

    /// Copies only `rect` from a matching `width x height` pre-rendered wallpaper buffer.
    pub fn blit_wallpaper_rect(&mut self, wallpaper: &[u32], rect: Rect) {
        let Some(clamped) = rect.clamp(self.width, self.height) else {
            return;
        };
        if wallpaper.len() < self.pixels.len() {
            return;
        }
        let x0 = clamped.x as usize;
        let x1 = (clamped.x + clamped.w) as usize;
        let y0 = clamped.y as usize;
        let y1 = (clamped.y + clamped.h) as usize;
        for row in y0..y1 {
            let start = row * self.width + x0;
            let end = row * self.width + x1;
            self.pixels[start..end].copy_from_slice(&wallpaper[start..end]);
        }
    }

    /// Fills a clipped rectangle with `rgb` (`0x00RRGGBB`).
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32) {
        self.fill_rect_alpha(x, y, w, h, rgb, 255);
    }

    /// Fills a clipped rectangle blending `rgb` with `alpha` (`0..=255`).
    pub fn fill_rect_alpha(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32, alpha: u8) {
        if alpha == 0 {
            return;
        }
        let Some(clamped) = Rect::new(x, y, w, h).clamp(self.width, self.height) else {
            return;
        };
        let x0 = clamped.x.max(self.clip.x) as usize;
        let y0 = clamped.y.max(self.clip.y) as usize;
        let x1 = (clamped.x + clamped.w).min(self.clip.x + self.clip.w) as usize;
        let y1 = (clamped.y + clamped.h).min(self.clip.y + self.clip.h) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        if alpha == 255 {
            for row in y0..y1 {
                let start = row * self.width + x0;
                let end = row * self.width + x1;
                self.pixels[start..end].fill(rgb);
            }
            return;
        }

        for row in y0..y1 {
            let start = row * self.width + x0;
            let end = row * self.width + x1;
            for px in &mut self.pixels[start..end] {
                *px = blend_pixel(*px, rgb, alpha);
            }
        }
    }

    /// Fills an anti-aliased rounded rectangle with `alpha` transparency.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        rgb: u32,
        alpha: u8,
    ) {
        if w <= 0 || h <= 0 || alpha == 0 || !Rect::new(x, y, w, h).intersects(self.clip) {
            return;
        }
        let r = radius.min(w / 2).min(h / 2).max(0);
        if r == 0 {
            self.fill_rect_alpha(x, y, w, h, rgb, alpha);
            return;
        }

        // Solid middle band + inner top/bottom strips between corners.
        self.fill_rect_alpha(x + r, y, w - 2 * r, r, rgb, alpha);
        self.fill_rect_alpha(x, y + r, w, h - 2 * r, rgb, alpha);
        self.fill_rect_alpha(x + r, y + h - r, w - 2 * r, r, rgb, alpha);

        // Four anti-aliased corner quadrants using integer distance coverage.
        let r_f = r as i64;
        let r_sq = r_f * r_f;
        let outer_sq = (r_f + 1) * (r_f + 1);

        for dy in 0..r {
            for dx in 0..r {
                let cx = r_f - 1 - dx as i64;
                let cy = r_f - 1 - dy as i64;
                let dist_sq = cx * cx + cy * cy;
                if dist_sq >= outer_sq {
                    continue;
                }
                let cov = if dist_sq <= r_sq {
                    alpha
                } else {
                    let span = (outer_sq - r_sq).max(1);
                    let rem = (outer_sq - dist_sq).clamp(0, span);
                    ((u32::from(alpha) * rem as u32) / span as u32) as u8
                };
                if cov == 0 {
                    continue;
                }
                self.blend_at(x + dx, y + dy, rgb, cov);
                self.blend_at(x + w - 1 - dx, y + dy, rgb, cov);
                self.blend_at(x + dx, y + h - 1 - dy, rgb, cov);
                self.blend_at(x + w - 1 - dx, y + h - 1 - dy, rgb, cov);
            }
        }
    }

    /// Draws a 1-pixel rounded border outline around `(x, y, w, h)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_rounded_outline(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        rgb: u32,
        alpha: u8,
    ) {
        if w <= 2 || h <= 2 || alpha == 0 {
            return;
        }
        let r = radius.min(w / 2).min(h / 2).max(0);
        self.fill_rect_alpha(x + r, y, w - 2 * r, 1, rgb, alpha);
        self.fill_rect_alpha(x + r, y + h - 1, w - 2 * r, 1, rgb, alpha);
        self.fill_rect_alpha(x, y + r, 1, h - 2 * r, rgb, alpha);
        self.fill_rect_alpha(x + w - 1, y + r, 1, h - 2 * r, rgb, alpha);

        if r == 0 {
            return;
        }
        let r_f = r as i64;
        let inner_sq = (r_f - 1).max(0) * (r_f - 1).max(0);
        let outer_sq = r_f * r_f;
        for dy in 0..r {
            for dx in 0..r {
                let cx = r_f - 1 - dx as i64;
                let cy = r_f - 1 - dy as i64;
                let dist_sq = cx * cx + cy * cy;
                if dist_sq >= inner_sq && dist_sq <= outer_sq {
                    self.blend_at(x + dx, y + dy, rgb, alpha);
                    self.blend_at(x + w - 1 - dx, y + dy, rgb, alpha);
                    self.blend_at(x + dx, y + h - 1 - dy, rgb, alpha);
                    self.blend_at(x + w - 1 - dx, y + h - 1 - dy, rgb, alpha);
                }
            }
        }
    }

    /// Draws a lightweight soft shadow behind a rounded panel or window.
    pub fn draw_soft_shadow(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, spread: i32) {
        let layers = spread.clamp(1, 3);
        for step in (1..=layers).rev() {
            let alpha = ((layers + 1 - step) * 20).min(70) as u8;
            self.fill_rounded_rect(
                x - step + 1,
                y + step + 1,
                w + step * 2 - 2,
                h + step * 2 - 2,
                radius + step / 2,
                0x0F172A,
                alpha,
            );
        }
    }

    /// Draws a smooth anti-aliased line segment between `(x0, y0)` and `(x1, y1)` with radius `r`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_line_aa(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        r: i32,
        rgb: u32,
        alpha: u8,
    ) {
        if alpha == 0 {
            return;
        }
        let pad = r + 2;
        let bx0 = x0.min(x1) - pad;
        let by0 = y0.min(y1) - pad;
        let bx1 = x0.max(x1) + pad;
        let by1 = y0.max(y1) + pad;
        let Some(bounds) =
            Rect::new(bx0, by0, bx1 - bx0 + 1, by1 - by0 + 1).clamp(self.width, self.height)
        else {
            return;
        };
        if !bounds.intersects(self.clip) {
            return;
        }

        let vx = (x1 - x0) as i64;
        let vy = (y1 - y0) as i64;
        let len_sq = vx * vx + vy * vy;
        let inner = (r.max(1) as i64) * 16;
        let outer = inner + 20;

        let py0 = bounds.y.max(self.clip.y);
        let py1 = (bounds.y + bounds.h).min(self.clip.y + self.clip.h);
        let px0 = bounds.x.max(self.clip.x);
        let px1 = (bounds.x + bounds.w).min(self.clip.x + self.clip.w);

        for py in py0..py1 {
            for px in px0..px1 {
                let wx = (px - x0) as i64;
                let wy = (py - y0) as i64;
                let (cx, cy) = if len_sq == 0 {
                    (x0 as i64 * 16, y0 as i64 * 16)
                } else {
                    let t = ((wx * vx + wy * vy) * 16).clamp(0, len_sq * 16) / len_sq;
                    (x0 as i64 * 16 + (vx * t), y0 as i64 * 16 + (vy * t))
                };
                let dx = px as i64 * 16 - cx;
                let dy = py as i64 * 16 - cy;
                let dist = isqrt64((dx * dx + dy * dy) as u64) as i64;
                if dist >= outer {
                    continue;
                }
                let cov = if dist <= inner {
                    alpha
                } else {
                    let rem = (outer - dist).clamp(0, 20);
                    ((u32::from(alpha) * rem as u32) / 20) as u8
                };
                self.blend_at(px, py, rgb, cov);
            }
        }
    }

    /// Draws a filled anti-aliased circle centered at `(cx, cy)`.
    pub fn fill_circle_aa(&mut self, cx: i32, cy: i32, radius: i32, rgb: u32, alpha: u8) {
        if radius <= 0 || alpha == 0 {
            return;
        }
        let r_sq = (radius as i64) * (radius as i64);
        let outer_sq = ((radius + 1) as i64) * ((radius + 1) as i64);
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let dist_sq = (dx as i64) * (dx as i64) + (dy as i64) * (dy as i64);
                if dist_sq >= outer_sq {
                    continue;
                }
                let cov = if dist_sq <= r_sq {
                    alpha
                } else {
                    let span = (outer_sq - r_sq).max(1);
                    let rem = (outer_sq - dist_sq).clamp(0, span);
                    ((u32::from(alpha) * rem as u32) / span as u32) as u8
                };
                self.blend_at(cx + dx, cy + dy, rgb, cov);
            }
        }
    }

    /// Draws an anti-aliased circular outline ring centered at `(cx, cy)`.
    pub fn draw_circle_outline_aa(
        &mut self,
        cx: i32,
        cy: i32,
        radius: i32,
        thickness: i32,
        rgb: u32,
        alpha: u8,
    ) {
        if radius <= 0 || thickness <= 0 || alpha == 0 {
            return;
        }
        let outer = radius + thickness;
        let inner_sq = (radius as i64) * (radius as i64);
        let outer_sq = (outer as i64) * (outer as i64);
        for dy in -outer..=outer {
            for dx in -outer..=outer {
                let dist_sq = (dx as i64) * (dx as i64) + (dy as i64) * (dy as i64);
                if dist_sq < inner_sq || dist_sq >= outer_sq {
                    continue;
                }
                let span = (outer_sq - inner_sq).max(1);
                let rem = (outer_sq - dist_sq).clamp(0, span);
                let cov = ((u32::from(alpha) * rem as u32) / span as u32) as u8;
                self.blend_at(cx + dx, cy + dy, rgb, cov);
            }
        }
    }

    #[inline]
    fn blend_at(&mut self, x: i32, y: i32, rgb: u32, alpha: u8) {
        if alpha == 0
            || x < self.clip.x
            || y < self.clip.y
            || x >= self.clip.x + self.clip.w
            || y >= self.clip.y + self.clip.h
        {
            return;
        }
        let idx = y as usize * self.width + x as usize;
        self.pixels[idx] = if alpha == 255 {
            rgb
        } else {
            blend_pixel(self.pixels[idx], rgb, alpha)
        };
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
                    b'X' => 0x090D18,
                    b'W' => 0xF8FAFC,
                    _ => continue,
                };
                self.pixels[py as usize * self.width + px as usize] = color;
            }
        }
    }

    /// Flushes only `rect` from the software backbuffer to the GOP linear framebuffer.
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    pub fn present_rect_to_framebuffer(&self, fb: &FramebufferInfo, hhdm_offset: u64, rect: Rect) {
        if !fb.is_valid() {
            return;
        }
        let Some(virt) = hhdm_offset.checked_add(fb.addr) else {
            return;
        };
        let max_w = self.width.min(fb.width as usize);
        let max_h = self.height.min(fb.height as usize);
        let Some(clamped) = rect.clamp(max_w, max_h) else {
            return;
        };

        let x0 = clamped.x as usize;
        let copy_w = clamped.w as usize;
        let y0 = clamped.y as usize;
        let y1 = (clamped.y + clamped.h) as usize;
        let stride = fb.stride as usize;
        let dst_base = virt as *mut u32;

        for row in y0..y1 {
            let src_start = row * self.width + x0;
            let src_row = &self.pixels[src_start..src_start + copy_w];
            // SAFETY: `fb.is_valid()` verifies `stride * height * 4 <= fb.size`, and paging
            // maps `[hhdm_offset + fb.addr, hhdm_offset + fb.addr + fb.size)`.
            let dst_row =
                unsafe { core::slice::from_raw_parts_mut(dst_base.add(row * stride + x0), copy_w) };
            match fb.format {
                PixelFormat::Bgr => dst_row.copy_from_slice(src_row),
                PixelFormat::Rgb | PixelFormat::Bitmask => {
                    for (dst, &rgb) in dst_row.iter_mut().zip(src_row.iter()) {
                        *dst = encode_pixel(rgb, fb.format, fb.bitmask);
                    }
                }
            }
        }
    }

    /// Flushes the entire software backbuffer to the GOP linear framebuffer.
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    pub fn present_to_framebuffer(&self, fb: &FramebufferInfo, hhdm_offset: u64) {
        self.present_rect_to_framebuffer(
            fb,
            hhdm_offset,
            Rect::new(0, 0, self.width as i32, self.height as i32),
        );
    }
}

/// Precomputes an original deep-cobalt Win11-inspired Zeld Bloom wallpaper (`0x00RRGGBB`) once at boot.
#[must_use]
pub fn generate_aurora_wallpaper(width: usize, height: usize) -> Vec<u32> {
    let w = width.max(1);
    let h = height.max(1);
    let mut buf = vec![0u32; w.saturating_mul(h)];

    // Rich deep slate-navy base gradient (#0E1A33 -> #192E54) for crisp taskbar & glass contrast.
    for y in 0..h {
        let r = 14 + ((y * 12) / h) as u32;
        let g = 26 + ((y * 22) / h) as u32;
        let b = 51 + ((y * 36) / h) as u32;
        let row_col = (r << 16) | (g << 8) | b;
        let start = y * w;
        buf[start..start + w].fill(row_col);
    }

    // Layered Zeld Bloom petals centered slightly above taskbar.
    let cx = (w as i64) / 2;
    let cy = (h as i64 * 46) / 100;
    let unit = w.min(h) as i64;

    let lobes: [(i64, i64, i64, i64, u32, u32); 5] = [
        (
            cx - unit / 9,
            cy + unit / 12,
            (unit * 36) / 100,
            (unit * 27) / 100,
            0x1D4ED8,
            0x3B82F6,
        ),
        (
            cx + unit / 8,
            cy + unit / 14,
            (unit * 34) / 100,
            (unit * 26) / 100,
            0x2563EB,
            0x0EA5E9,
        ),
        (
            cx - unit / 14,
            cy - unit / 9,
            (unit * 28) / 100,
            (unit * 28) / 100,
            0x0284C7,
            0x38BDF8,
        ),
        (
            cx + unit / 14,
            cy - unit / 11,
            (unit * 24) / 100,
            (unit * 24) / 100,
            0x0369A1,
            0x7DD3FC,
        ),
        (
            cx,
            cy,
            (unit * 17) / 100,
            (unit * 17) / 100,
            0x1E3A8A,
            0x60A5FA,
        ),
    ];

    for (lx, ly, rx, ry, inner_rgb, outer_rgb) in lobes {
        let rx_sq = (rx * rx).max(1);
        let ry_sq = (ry * ry).max(1);
        let x0 = (lx - rx).max(0) as usize;
        let x1 = (lx + rx).min(w as i64 - 1) as usize;
        let y0 = (ly - ry).max(0) as usize;
        let y1 = (ly + ry).min(h as i64 - 1) as usize;

        for y in y0..=y1 {
            let dy = y as i64 - ly;
            let dy_n = (dy * dy * 1024) / ry_sq;
            for x in x0..=x1 {
                let dx = x as i64 - lx;
                let dist = (dx * dx * 1024) / rx_sq + dy_n;
                if dist >= 1024 {
                    continue;
                }
                let t = 1024 - dist;
                let grad = ((x as i64 - (lx - rx)) * 255 / (2 * rx).max(1)).clamp(0, 255) as u8;
                let petal_rgb = blend_pixel(inner_rgb, outer_rgb, grad);
                let alpha = ((t * 200) / 1024).clamp(0, 210) as u8;
                let idx = y * w + x;
                buf[idx] = blend_pixel(buf[idx], petal_rgb, alpha);
            }
        }
    }

    buf
}

fn isqrt64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Blends `src` over `dst` using integer alpha (`0..=255`).
#[inline]
#[must_use]
pub const fn blend_pixel(dst: u32, src: u32, alpha: u8) -> u32 {
    let a = alpha as u32;
    let inv = 255 - a;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let sr = (src >> 16) & 0xFF;
    let sg = (src >> 8) & 0xFF;
    let sb = src & 0xFF;
    let r = (sr * a + dr * inv + 127) / 255;
    let g = (sg * a + dg * inv + 127) / 255;
    let b = (sb * a + db * inv + 127) / 255;
    (r << 16) | (g << 8) | b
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
    fn canvas_draws_rounded_alpha_and_dirty_rects() {
        let mut canvas = Canvas::new(40, 30);
        let wp = generate_aurora_wallpaper(40, 30);
        assert_eq!(wp.len(), 1200);
        canvas.blit_wallpaper_rect(&wp, Rect::new(0, 0, 40, 30));

        canvas.fill_rounded_rect(4, 4, 24, 18, 6, 0x38BDF8, 180);
        // Outside rounded corner at (4, 4) should remain near wallpaper color, not full solid.
        assert_ne!(canvas.pixels()[4 * 40 + 4], 0x38BDF8);
        assert_ne!(canvas.pixels()[10 * 40 + 14], wp[10 * 40 + 14]);

        let u = Rect::new(10, 10, 8, 8).union(Rect::new(14, 12, 10, 10));
        assert_eq!(u, Rect::new(10, 10, 14, 12));
        assert_eq!(blend_pixel(0x000000, 0xFFFFFF, 255), 0xFFFFFF);
    }
}
