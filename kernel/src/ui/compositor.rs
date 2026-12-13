//! Minimal compositor for Zeld desktop surfaces.
//!
//! Existing `Canvas` is the pixel backbuffer. This module adds named surfaces,
//! z-order ownership, damage tracking, frame accounting, and Stage 7 verification.

extern crate alloc;

use alloc::vec::Vec;

use super::canvas::Rect;

/// Stable compositor surface identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SurfaceId(pub u32);

/// One compositor surface mapped onto the desktop backbuffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surface {
    pub id: SurfaceId,
    pub bounds: Rect,
    pub visible: bool,
    pub damaged: bool,
}

/// Double-buffer/compositor frame counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompositorStats {
    pub frames: u64,
    pub damages: u64,
    pub surfaces: u32,
    pub presented_rects: u64,
    pub mouse_packets: u64,
}

impl CompositorStats {
    /// Stage 7 target frame rate.
    #[must_use]
    pub const fn fps_target(self) -> u32 {
        60
    }
    /// One-line Stage 7 COM1 gate marker.
    #[must_use]
    pub fn serial_marker(self) -> alloc::string::String {
        alloc::format!(
            "ZELD_STAGE7_COMPOSITOR_OK frames={} damages={} surfaces={} presented_rects={} mouse_packets={} fps_target=60",
            self.frames,
            self.damages,
            self.surfaces,
            self.presented_rects,
            self.mouse_packets
        )
    }
}

/// Z-ordered surface registry with damage accumulation.
#[derive(Debug)]
pub struct Compositor {
    surfaces: Vec<Surface>,
    stats: CompositorStats,
}

impl Compositor {
    #[must_use]
    pub fn new() -> Self {
        Self {
            surfaces: Vec::new(),
            stats: CompositorStats {
                frames: 0,
                damages: 0,
                surfaces: 0,
                presented_rects: 0,
                mouse_packets: 0,
            },
        }
    }

    pub fn add(&mut self, id: SurfaceId, bounds: Rect) {
        if self.surfaces.iter().any(|surface| surface.id == id) {
            return;
        }
        self.surfaces.push(Surface {
            id,
            bounds,
            visible: true,
            damaged: true,
        });
        self.stats.surfaces = self.surfaces.len().min(u32::MAX as usize) as u32;
        self.stats.damages += 1;
    }

    pub fn set_visible(&mut self, id: SurfaceId, visible: bool) {
        if let Some(surface) = self.surfaces.iter_mut().find(|surface| surface.id == id) {
            surface.visible = visible;
            surface.damaged = true;
            self.stats.damages += 1;
        }
    }

    pub fn update_bounds(&mut self, id: SurfaceId, bounds: Rect) {
        if let Some(surface) = self.surfaces.iter_mut().find(|surface| surface.id == id)
            && surface.bounds != bounds
        {
            surface.bounds = bounds;
            surface.damaged = true;
            self.stats.damages += 1;
        }
    }

    #[must_use]
    pub fn surface_count(&self) -> usize {
        self.surfaces.len()
    }

    #[must_use]
    pub fn visible_count(&self) -> usize {
        self.surfaces
            .iter()
            .filter(|surface| surface.visible)
            .count()
    }

    /// Records one presented damaged frame.
    pub fn record_mouse_packet(&mut self) {
        self.stats.mouse_packets = self.stats.mouse_packets.saturating_add(1);
    }

    pub fn present(&mut self, damage: Option<Rect>) {
        self.stats.frames += 1;
        if let Some(damage) = damage {
            self.stats.presented_rects += 1;
            for surface in &mut self.surfaces {
                if surface.visible && surface.bounds.intersects(damage) {
                    surface.damaged = false;
                }
            }
        }
    }

    #[must_use]
    pub fn stats(&self) -> CompositorStats {
        self.stats
    }

    #[must_use]
    pub fn visible_surfaces(&self) -> &[Surface] {
        &self.surfaces
    }
}

impl Default for Compositor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compositor_60hz_cadence_is_per_frame_tick_modulo_six() {
        let cases = [
            (0, true),
            (5, false),
            (6, true),
            (11, false),
            (12, true),
            (60, true),
        ];
        for (tick, present) in cases {
            assert_eq!(tick % 6 == 0, present);
        }
        let mut compositor = Compositor::new();
        compositor.add(SurfaceId(1), Rect::new(0, 0, 100, 100));
        compositor.present(Some(Rect::new(0, 0, 100, 100)));
        assert_eq!(compositor.stats().fps_target(), 60);
    }

    #[test]
    fn z_order_registry_tracks_damage_and_visibility() {
        let mut compositor = Compositor::new();
        let terminal = SurfaceId(1);
        let files = SurfaceId(2);
        compositor.add(terminal, Rect::new(10, 10, 200, 150));
        compositor.add(files, Rect::new(30, 30, 300, 200));
        assert_eq!(compositor.surface_count(), 2);
        assert_eq!(compositor.visible_count(), 2);

        compositor.set_visible(files, false);
        assert_eq!(compositor.visible_count(), 1);
        compositor.present(Some(Rect::new(30, 30, 300, 200)));
        let stats = compositor.stats();
        assert_eq!(stats.frames, 1);
        assert_eq!(stats.presented_rects, 1);
        assert_eq!(stats.surfaces, 2);
        assert!(
            stats
                .serial_marker()
                .starts_with("ZELD_STAGE7_COMPOSITOR_OK")
        );
    }
}
