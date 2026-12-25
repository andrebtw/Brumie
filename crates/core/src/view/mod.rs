// SPDX-License-Identifier: GPL-3.0-or-later
//! Camera maths and tile selection. Pure functions of the camera state; no
//! platform dependencies.

use crate::geo::{TileId, WorldPoint};
use alloc::vec::Vec;

mod motion;
pub use motion::{
    FLING_MIN_SPEED_PX_S, FLING_TIME_CONSTANT_S, MAX_STEP_S, Motion, ZOOM_ANIMATION_S,
};

/// Highest camera zoom.
pub const MAX_CAMERA_ZOOM: f64 = 20.0;
/// Hard bound on the number of tiles [`Camera::visible_tiles`] returns.
pub const MAX_VISIBLE_TILES: usize = 256;

/// Smallest accepted [`Camera::pixel_ratio`].
pub const MIN_PIXEL_RATIO: f64 = 0.5;
/// Largest accepted [`Camera::pixel_ratio`].
pub const MAX_PIXEL_RATIO: f64 = 4.0;

/// A 2D map camera. Zoom 0 shows the whole world in 256 logical px, that is
/// `256 * pixel_ratio` screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub center: WorldPoint,
    pub zoom: f64,
    pub width: u32,
    pub height: u32,
    /// Screen pixels per logical pixel (display density). Use
    /// [`Camera::effective_pixel_ratio`] to read it: bad values count as 1.
    pub pixel_ratio: f64,
}

/// A tile to draw and the tile to fetch for it.
///
/// In Plan 1 `source == draw`: when overzooming past `max_zoom`, the
/// `max_zoom` tile is drawn scaled up by the camera transform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRequest {
    pub draw: TileId,
    pub source: TileId,
}

fn clamp_zoom(z: f64) -> f64 {
    if z.is_nan() {
        0.0
    } else {
        z.clamp(0.0, MAX_CAMERA_ZOOM)
    }
}

fn clamp_unit(v: f64) -> f64 {
    if v.is_nan() { 0.5 } else { v.clamp(0.0, 1.0) }
}

impl Camera {
    /// The pixel ratio used in every computation: 1.0 if not finite or not
    /// positive, otherwise clamped to `0.5..=4.0`.
    pub fn effective_pixel_ratio(&self) -> f64 {
        let r = self.pixel_ratio;
        if r.is_finite() && r > 0.0 {
            r.clamp(MIN_PIXEL_RATIO, MAX_PIXEL_RATIO)
        } else {
            1.0
        }
    }

    /// Screen pixels per world unit.
    fn scale(&self) -> f64 {
        256.0 * self.effective_pixel_ratio() * libm::exp2(clamp_zoom(self.zoom))
    }

    fn center_clamped(&self) -> WorldPoint {
        WorldPoint {
            x: clamp_unit(self.center.x),
            y: clamp_unit(self.center.y),
        }
    }

    fn half(&self) -> (f64, f64) {
        (self.width as f64 / 2.0, self.height as f64 / 2.0)
    }

    pub fn world_to_screen(&self, p: WorldPoint) -> [f32; 2] {
        let c = self.center_clamped();
        let s = self.scale();
        let (hx, hy) = self.half();
        [((p.x - c.x) * s + hx) as f32, ((p.y - c.y) * s + hy) as f32]
    }

    pub fn screen_to_world(&self, s: [f32; 2]) -> WorldPoint {
        let c = self.center_clamped();
        let sc = self.scale();
        let (hx, hy) = self.half();
        WorldPoint {
            x: c.x + (s[0] as f64 - hx) / sc,
            y: c.y + (s[1] as f64 - hy) / sc,
        }
    }

    /// Drags the map by `(dx, dy)` screen pixels (content follows the finger).
    pub fn pan_pixels(&mut self, dx: f32, dy: f32) {
        let c = self.center_clamped();
        let s = self.scale();
        self.center = WorldPoint {
            x: clamp_unit(c.x - dx as f64 / s),
            y: clamp_unit(c.y - dy as f64 / s),
        };
        self.zoom = clamp_zoom(self.zoom);
    }

    /// Multiplies the scale by `factor`, keeping the world point under
    /// `screen` fixed. Non-positive or non-finite factors are ignored.
    pub fn zoom_at(&mut self, factor: f64, screen: [f32; 2]) {
        if !(factor.is_finite() && factor > 0.0) {
            return;
        }
        let anchor = self.screen_to_world(screen);
        self.zoom = clamp_zoom(clamp_zoom(self.zoom) + libm::log2(factor));
        let s = self.scale();
        let (hx, hy) = self.half();
        self.center = WorldPoint {
            x: clamp_unit(anchor.x - (screen[0] as f64 - hx) / s),
            y: clamp_unit(anchor.y - (screen[1] as f64 - hy) / s),
        };
    }

    /// Tiles covering the viewport, nearest the center first; at most
    /// [`MAX_VISIBLE_TILES`], never empty. The tile zoom is `floor(zoom)`
    /// clamped to `[min_zoom, max_zoom]`, lowered while the count is too big.
    pub fn visible_tiles(&self, min_zoom: u8, max_zoom: u8) -> Vec<TileRequest> {
        let hi = max_zoom.min(31);
        let lo = min_zoom.min(hi);
        let c = self.center_clamped();
        let s = self.scale();
        let (hx, hy) = self.half();
        let (rx, ry) = (hx / s, hy / s);
        let (minx, maxx) = (c.x - rx, c.x + rx);
        let (miny, maxy) = (c.y - ry, c.y + ry);

        let mut z = (libm::floor(clamp_zoom(self.zoom)) as u8).clamp(lo, hi);
        loop {
            let n = (1u64 << z) as f64;
            let range = |a: f64, b: f64| {
                let top = n - 1.0;
                let a0 = libm::floor(a * n).clamp(0.0, top);
                let b0 = (libm::ceil(b * n) - 1.0).clamp(a0, top);
                (a0 as u32, b0 as u32)
            };
            let (x0, mut x1) = range(minx, maxx);
            let (y0, mut y1) = range(miny, maxy);
            let count = (x1 - x0 + 1) as u64 * (y1 - y0 + 1) as u64;
            let (mut x0, mut y0) = (x0, y0);
            if count > MAX_VISIBLE_TILES as u64 {
                if z > lo {
                    z -= 1;
                    continue;
                }
                // Last resort: a 16x16 window around the center tile.
                let cx = libm::floor(c.x * n).clamp(0.0, n - 1.0) as u32;
                let cy = libm::floor(c.y * n).clamp(0.0, n - 1.0) as u32;
                x0 = x0.max(cx.saturating_sub(7));
                x1 = x1.min(cx.saturating_add(8)).max(x0);
                y0 = y0.max(cy.saturating_sub(7));
                y1 = y1.min(cy.saturating_add(8)).max(y0);
            }
            let mut out = Vec::new();
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let t = TileId { z, x, y };
                    out.push(TileRequest { draw: t, source: t });
                }
            }
            let dist = |r: &TileRequest| {
                let dx = (r.draw.x as f64 + 0.5) / n - c.x;
                let dy = (r.draw.y as f64 + 0.5) / n - c.y;
                dx * dx + dy * dy
            };
            out.sort_by(|a, b| dist(a).total_cmp(&dist(b)));
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(zoom: f64, w: u32, h: u32) -> Camera {
        Camera {
            center: WorldPoint { x: 0.5, y: 0.5 },
            zoom,
            width: w,
            height: h,
            pixel_ratio: 1.0,
        }
    }

    #[test]
    fn center_maps_to_viewport_middle() {
        let c = Camera {
            center: WorldPoint { x: 0.3, y: 0.4 },
            zoom: 7.0,
            width: 800,
            height: 600,
            pixel_ratio: 1.0,
        };
        assert_eq!(c.world_to_screen(c.center), [400.0, 300.0]);
    }

    #[test]
    fn screen_world_round_trip() {
        let c = cam(12.3, 800, 600);
        let w = c.screen_to_world([123.0, 456.0]);
        let s = c.world_to_screen(w);
        assert!((s[0] - 123.0).abs() < 1e-2 && (s[1] - 456.0).abs() < 1e-2);
    }

    #[test]
    fn zoom_at_keeps_point_under_cursor() {
        let mut c = cam(10.0, 800, 600);
        let before = c.screen_to_world([100.0, 50.0]);
        c.zoom_at(2.0, [100.0, 50.0]);
        let after = c.screen_to_world([100.0, 50.0]);
        assert!((before.x - after.x).abs() < 1e-9 && (before.y - after.y).abs() < 1e-9);
        assert!((c.zoom - 11.0).abs() < 1e-9);
    }

    #[test]
    fn visible_tiles_at_z0() {
        let t = cam(1.0, 512, 512).visible_tiles(0, 14);
        assert_eq!(t.len(), 4);
        assert!(t.iter().all(|r| r.draw.z == 1 && r.draw == r.source));
    }

    #[test]
    fn overzoom_uses_max_zoom_source() {
        let t = cam(17.5, 800, 600).visible_tiles(0, 14);
        assert!(!t.is_empty());
        assert!(t.iter().all(|r| r.draw.z == 14 && r.source.z == 14));
    }

    #[test]
    fn visible_tiles_bounded() {
        for z in [0.0, 3.0, 8.0, 10.0, 14.0, 20.0] {
            let t = cam(z, 4000, 4000).visible_tiles(0, 14);
            assert!(!t.is_empty() && t.len() <= 256, "zoom {z}: {}", t.len());
        }
    }

    fn off_center() -> Camera {
        Camera {
            center: WorldPoint {
                x: 0.5003,
                y: 0.5003,
            },
            zoom: 10.0,
            width: 4000,
            height: 4000,
            pixel_ratio: 1.0,
        }
    }

    #[test]
    fn too_many_tiles_drops_zoom() {
        // At z10 the span is 17x17 = 289 tiles, so the zoom drops to z9.
        let t = off_center().visible_tiles(0, 14);
        assert!(!t.is_empty() && t.len() <= 256);
        assert!(t.iter().all(|r| r.draw.z == 9));
    }

    #[test]
    fn min_zoom_forces_center_window() {
        // Cannot drop below z10: keep a 16x16 window around the center tile.
        let t = off_center().visible_tiles(10, 14);
        assert_eq!(t.len(), 256);
        assert!(t.iter().all(|r| r.draw.z == 10));
        let c = TileId {
            z: 10,
            x: 512,
            y: 512,
        };
        assert!(t.iter().any(|r| r.draw == c));
    }

    fn with_ratio(mut c: Camera, r: f64) -> Camera {
        c.pixel_ratio = r;
        c
    }

    #[test]
    fn pixel_ratio_scales_screen_distances() {
        let c1 = cam(10.0, 800, 600);
        let c2 = with_ratio(c1, 2.0);
        let w = WorldPoint {
            x: 0.5 + 0.001,
            y: 0.5 - 0.0005,
        };
        let (a, b) = (c1.world_to_screen(w), c2.world_to_screen(w));
        assert!(((b[0] - 400.0) - 2.0 * (a[0] - 400.0)).abs() < 1e-3);
        assert!(((b[1] - 300.0) - 2.0 * (a[1] - 300.0)).abs() < 1e-3);
        let back = c2.screen_to_world(b);
        assert!((back.x - w.x).abs() < 1e-9 && (back.y - w.y).abs() < 1e-9);
        // A 100 px drag moves the center half as far at ratio 2.
        let (mut p1, mut p2) = (c1, c2);
        p1.pan_pixels(100.0, 0.0);
        p2.pan_pixels(100.0, 0.0);
        assert!(((0.5 - p2.center.x) * 2.0 - (0.5 - p1.center.x)).abs() < 1e-12);
        // zoom_at keeps the anchor fixed at ratio 2 too.
        let mut z = c2;
        let before = z.screen_to_world([100.0, 50.0]);
        z.zoom_at(2.0, [100.0, 50.0]);
        let after = z.screen_to_world([100.0, 50.0]);
        assert!((before.x - after.x).abs() < 1e-9 && (before.y - after.y).abs() < 1e-9);
    }

    #[test]
    fn pixel_ratio_keeps_tile_count() {
        let a = cam(12.0, 1024, 720).visible_tiles(0, 14);
        let b = with_ratio(cam(12.0, 2048, 1440), 2.0).visible_tiles(0, 14);
        assert_eq!(a, b);
    }

    #[test]
    fn bad_pixel_ratio_is_one() {
        let base = cam(11.3, 800, 600);
        let p = [123.0, 45.0];
        for r in [f64::NAN, 0.0, -1.0, f64::INFINITY, f64::NEG_INFINITY] {
            let c = with_ratio(base, r);
            assert_eq!(c.effective_pixel_ratio(), 1.0);
            assert_eq!(c.screen_to_world(p), base.screen_to_world(p));
            assert_eq!(c.visible_tiles(0, 14), base.visible_tiles(0, 14));
        }
    }

    #[test]
    fn pixel_ratio_is_clamped() {
        let base = cam(11.0, 800, 600);
        assert_eq!(with_ratio(base, 0.1).effective_pixel_ratio(), 0.5);
        assert_eq!(with_ratio(base, 9.0).effective_pixel_ratio(), 4.0);
        assert_eq!(with_ratio(base, 2.8).effective_pixel_ratio(), 2.8);
    }

    #[test]
    fn extreme_state_does_not_panic() {
        let c = Camera {
            center: WorldPoint {
                x: f64::NAN,
                y: 9.0,
            },
            zoom: f64::INFINITY,
            width: 0,
            height: 0,
            pixel_ratio: 1.0,
        };
        assert!(!c.visible_tiles(5, 2).is_empty());
        let mut c = c;
        c.zoom_at(f64::NAN, [0.0, 0.0]);
        c.pan_pixels(1e9, -1e9);
    }
}
