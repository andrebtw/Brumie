// SPDX-License-Identifier: GPL-3.0-or-later
//! Camera maths and tile selection. Pure functions of the camera state; no
//! platform dependencies.

use crate::geo::{TileId, WorldPoint};
use alloc::vec::Vec;

mod follow;
mod motion;
pub use follow::{
    FOLLOW_BEARING_TAU_S, FOLLOW_ENTER_TAU_S, FOLLOW_PITCH_DEG, FOLLOW_ZOOM_TAU_S, FollowCamera,
    FollowInput, PUCK_SCREEN_Y, follow_zoom,
};
pub use motion::{
    FLING_MIN_SPEED_PX_S, FLING_TIME_CONSTANT_S, MAX_STEP_S, Motion, ZOOM_ANIMATION_S,
};

/// Default duration of an eased camera move ([`Motion::ease_to`]).
pub const EASE_S: f64 = 0.35;

/// Highest camera zoom.
pub const MAX_CAMERA_ZOOM: f64 = 20.0;
/// Hard bound on the number of tiles [`Camera::visible_tiles`] returns.
pub const MAX_VISIBLE_TILES: usize = 256;

/// Smallest accepted [`Camera::pixel_ratio`].
pub const MIN_PIXEL_RATIO: f64 = 0.5;
/// Largest accepted [`Camera::pixel_ratio`].
pub const MAX_PIXEL_RATIO: f64 = 4.0;

/// Largest camera pitch (degrees from looking straight down).
pub const MAX_PITCH_DEG: f64 = 60.0;
/// Eye distance from the screen plane, in screen heights. With this and
/// [`MAX_PITCH_DEG`] the horizon is never on screen.
pub const CAMERA_DISTANCE_SCREENS: f64 = 1.5;
/// Smallest depth ([`Camera::depth`]) a point may have to be projected;
/// nearer points are behind the camera.
pub const MIN_DEPTH: f64 = 0.05;
/// Most zoom levels a far tile of [`Camera::visible_tiles`] drops below the
/// base zoom.
pub const LOD_LEVELS: u8 = 3;

/// A map camera looking down at the ground, turned by `bearing_deg` and tilted
/// by `pitch_deg`. Zoom 0 shows the whole world in 256 logical px, that is
/// `256 * pixel_ratio` screen pixels (at the screen center when tilted).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub center: WorldPoint,
    pub zoom: f64,
    pub width: u32,
    pub height: u32,
    /// Screen pixels per logical pixel (display density). Use
    /// [`Camera::effective_pixel_ratio`] to read it: bad values count as 1.
    pub pixel_ratio: f64,
    /// Compass direction at the top of the screen (0 = north up, 90 = east
    /// up). Use [`Camera::effective_bearing`] to read it.
    pub bearing_deg: f64,
    /// 0 = looking straight down, up to [`MAX_PITCH_DEG`]. Use
    /// [`Camera::effective_pitch`] to read it.
    pub pitch_deg: f64,
}

/// The four numbers that place a camera: where it looks, how close, which way
/// is up and how far it is tilted. Size and pixel ratio are not part of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraPose {
    pub center: WorldPoint,
    pub zoom: f64,
    pub bearing_deg: f64,
    pub pitch_deg: f64,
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

fn wrap_bearing(b: f64) -> f64 {
    if !b.is_finite() {
        return 0.0;
    }
    let b = b % 360.0;
    let b = if b < 0.0 { b + 360.0 } else { b };
    // A tiny negative input wraps to exactly 360.0; -0.0 becomes 0.0.
    if b >= 360.0 { 0.0 } else { b + 0.0 }
}

fn clamp_pitch(p: f64) -> f64 {
    if p.is_nan() {
        0.0
    } else {
        p.clamp(0.0, MAX_PITCH_DEG)
    }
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

    /// The sanitized pose: center inside the world, zoom and pitch clamped,
    /// bearing wrapped to `[0, 360)`.
    pub fn pose(&self) -> CameraPose {
        CameraPose {
            center: self.center_clamped(),
            zoom: clamp_zoom(self.zoom),
            bearing_deg: self.effective_bearing(),
            pitch_deg: self.effective_pitch(),
        }
    }

    /// Sets the pose, sanitizing every field as [`Camera::pose`] does.
    pub fn set_pose(&mut self, p: CameraPose) {
        self.center = WorldPoint {
            x: clamp_unit(p.center.x),
            y: clamp_unit(p.center.y),
        };
        self.zoom = clamp_zoom(p.zoom);
        self.bearing_deg = wrap_bearing(p.bearing_deg);
        self.pitch_deg = clamp_pitch(p.pitch_deg);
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

    /// The bearing used in every computation: 0 if not finite, otherwise
    /// wrapped to `[0, 360)`.
    pub fn effective_bearing(&self) -> f64 {
        wrap_bearing(self.bearing_deg)
    }

    /// The pitch used in every computation: 0 if NaN, otherwise clamped to
    /// `0..=MAX_PITCH_DEG`.
    pub fn effective_pitch(&self) -> f64 {
        clamp_pitch(self.pitch_deg)
    }

    /// Eye distance in screen px (at least 1.5 px, so a zero-height camera
    /// stays finite).
    fn eye_distance(&self) -> f64 {
        CAMERA_DISTANCE_SCREENS * f64::from(self.height.max(1))
    }

    /// `(cos, sin)` of the bearing and of the pitch.
    fn trig(&self) -> ((f64, f64), (f64, f64)) {
        let b = self.effective_bearing().to_radians();
        let t = self.effective_pitch().to_radians();
        ((libm::cos(b), libm::sin(b)), (libm::cos(t), libm::sin(t)))
    }

    /// Local px (`(p - center) * scale`, not rotated) turned so the bearing
    /// points to screen up: `(x, y)`, y toward the screen bottom.
    fn rotated(&self, p: WorldPoint) -> (f64, f64) {
        let c = self.center_clamped();
        let s = self.scale();
        let (lx, ly) = ((p.x - c.x) * s, (p.y - c.y) * s);
        let ((cb, sb), _) = self.trig();
        (lx * cb + ly * sb, -lx * sb + ly * cb)
    }

    /// How far (degrees, positive = clockwise on the ground) from the bearing
    /// a ground direction must point to run straight up the screen at screen
    /// column `x_px`. Parallel lines of a tilted map meet above the screen
    /// center, so beside it this is not 0; it is at pitch 0.
    pub fn upright_offset_deg(&self, x_px: f64) -> f64 {
        let (hx, _) = self.half();
        let (_, (_, st)) = self.trig();
        libm::atan((x_px - hx) * st / self.eye_distance()).to_degrees()
    }

    /// Projective depth `W = (D - y sin(pitch)) / D` of a ground point:
    /// above 1 beyond the screen center (top), below 1 nearer (bottom),
    /// 1.0 everywhere at pitch 0.
    pub fn depth(&self, p: WorldPoint) -> f64 {
        let (_, y) = self.rotated(p);
        let (_, (_, st)) = self.trig();
        1.0 - y * st / self.eye_distance()
    }

    /// Screen position of a ground point; `None` when its depth is at most
    /// [`MIN_DEPTH`] (behind the camera).
    pub fn world_to_screen(&self, p: WorldPoint) -> Option<[f32; 2]> {
        let (x, y) = self.rotated(p);
        let (_, (ct, st)) = self.trig();
        let w = 1.0 - y * st / self.eye_distance();
        if !(w.is_finite() && w > MIN_DEPTH) {
            return None;
        }
        let (hx, hy) = self.half();
        Some([(hx + x / w) as f32, (hy + y * ct / w) as f32])
    }

    /// Local px of a ground point: `(p - center) * scale`, not rotated, with
    /// the center clamped to the world. This is what
    /// [`Camera::local_to_clip`] takes.
    pub fn world_to_local(&self, p: WorldPoint) -> [f64; 2] {
        let c = self.center_clamped();
        let s = self.scale();
        [(p.x - c.x) * s, (p.y - c.y) * s]
    }

    /// Local px offset (`(p - center) * scale`, not rotated) of the ground
    /// under screen offset `(u, v)` from the screen center; `None` above the
    /// horizon.
    fn local_at(&self, u: f64, v: f64) -> Option<(f64, f64)> {
        let ((cb, sb), (ct, st)) = self.trig();
        let d = self.eye_distance();
        let denom = d * ct + v * st;
        if !(denom.is_finite() && denom > 0.0) {
            return None;
        }
        // `v * (d / denom)` keeps y == v exactly at pitch 0.
        let y = v * (d / denom);
        let x = u * (1.0 - y * st / d);
        let (lx, ly) = (x * cb - y * sb, x * sb + y * cb);
        (lx.is_finite() && ly.is_finite()).then_some((lx, ly))
    }

    fn ground_at(&self, s: [f64; 2]) -> Option<WorldPoint> {
        let (hx, hy) = self.half();
        let (lx, ly) = self.local_at(s[0] - hx, s[1] - hy)?;
        let c = self.center_clamped();
        let sc = self.scale();
        Some(WorldPoint {
            x: c.x + lx / sc,
            y: c.y + ly / sc,
        })
    }

    /// The ground point under screen position `s`; `None` above the horizon.
    pub fn screen_to_world(&self, s: [f32; 2]) -> Option<WorldPoint> {
        self.ground_at([f64::from(s[0]), f64::from(s[1])])
    }

    fn center_for_f64(&self, anchor: WorldPoint, screen: [f64; 2]) -> WorldPoint {
        let (hx, hy) = self.half();
        let Some((lx, ly)) = self.local_at(screen[0] - hx, screen[1] - hy) else {
            return self.center_clamped();
        };
        let s = self.scale();
        WorldPoint {
            x: clamp_unit(anchor.x - lx / s),
            y: clamp_unit(anchor.y - ly / s),
        }
    }

    /// The center that puts ground point `anchor` at screen position `screen`
    /// with this zoom, bearing and pitch (clamped to the world; the current
    /// center when `screen` is above the horizon).
    pub fn center_for(&self, anchor: WorldPoint, screen: [f32; 2]) -> WorldPoint {
        self.center_for_f64(anchor, [f64::from(screen[0]), f64::from(screen[1])])
    }

    fn drag_f64(&mut self, from: [f64; 2], to: [f64; 2]) {
        if let Some(g) = self.ground_at(from) {
            self.center = self.center_for_f64(g, to);
        }
        self.zoom = clamp_zoom(self.zoom);
    }

    /// Moves the camera so the ground point under `from` ends under `to`.
    /// Nothing moves when either is above the horizon.
    pub fn drag(&mut self, from: [f32; 2], to: [f32; 2]) {
        self.drag_f64(
            [f64::from(from[0]), f64::from(from[1])],
            [f64::from(to[0]), f64::from(to[1])],
        );
    }

    /// Drags the map by `(dx, dy)` screen pixels (content follows the finger).
    pub fn pan_pixels(&mut self, dx: f32, dy: f32) {
        let (hx, hy) = self.half();
        let (dx, dy) = (f64::from(dx), f64::from(dy));
        self.drag_f64([hx - dx, hy - dy], [hx, hy]);
    }

    /// Multiplies the scale by `factor`, keeping the ground point under
    /// `screen` fixed. Non-positive or non-finite factors are ignored.
    pub fn zoom_at(&mut self, factor: f64, screen: [f32; 2]) {
        if !(factor.is_finite() && factor > 0.0) {
            return;
        }
        let anchor = self.screen_to_world(screen);
        self.zoom = clamp_zoom(clamp_zoom(self.zoom) + libm::log2(factor));
        if let Some(anchor) = anchor {
            self.center = self.center_for(anchor, screen);
        }
    }

    /// Adds `delta_deg` to the bearing (wrapped), keeping the ground point
    /// under `anchor` fixed. Positive turns the view clockwise, like a right
    /// turn: the map content turns counterclockwise on screen. A non-finite
    /// delta is ignored.
    pub fn rotate_about(&mut self, delta_deg: f64, anchor: [f32; 2]) {
        if !delta_deg.is_finite() {
            return;
        }
        let ground = self.screen_to_world(anchor);
        self.bearing_deg = wrap_bearing(self.effective_bearing() + delta_deg);
        if let Some(g) = ground {
            self.center = self.center_for(g, anchor);
        }
    }

    /// Adds `delta_deg` to the pitch (clamped), about the screen center. A
    /// non-finite delta is ignored.
    pub fn tilt_by(&mut self, delta_deg: f64) {
        if delta_deg.is_finite() {
            self.pitch_deg = clamp_pitch(self.effective_pitch() + delta_deg);
        }
    }

    /// The pose, north up and flat, that shows the box from `min` to `max`
    /// inside `free` (screen px `[x0, y0, x1, y1]`) less `padding_px`
    /// logical px on each side, the box's center at the center of `free`.
    /// The zoom is at most `max_zoom`, which a single point gets. An empty
    /// or non-finite `free` counts as the whole screen.
    pub fn pose_to_fit(
        &self,
        min: WorldPoint,
        max: WorldPoint,
        free: [f32; 4],
        padding_px: f64,
        max_zoom: f64,
    ) -> CameraPose {
        let usable = free.iter().all(|v| v.is_finite()) && free[2] > free[0] && free[3] > free[1];
        let [x0, y0, x1, y1] = if usable {
            free.map(f64::from)
        } else {
            [0.0, 0.0, f64::from(self.width), f64::from(self.height)]
        };
        let pad = if padding_px.is_finite() {
            padding_px.max(0.0) * self.effective_pixel_ratio()
        } else {
            0.0
        };
        let (ax, ay) = (clamp_unit(min.x), clamp_unit(min.y));
        let (bx, by) = (clamp_unit(max.x), clamp_unit(max.y));
        // World units to screen px at zoom 0, per axis: the tighter one
        // sets the zoom. A zero-width box gives no limit (infinity).
        let room = |free: f64, world: f64| (free - 2.0 * pad).max(1.0) / world;
        let fit = room(x1 - x0, (bx - ax).abs()).min(room(y1 - y0, (by - ay).abs()));
        let zoom = libm::log2(fit / (256.0 * self.effective_pixel_ratio()));
        let center = WorldPoint {
            x: (ax + bx) / 2.0,
            y: (ay + by) / 2.0,
        };
        let mut c = *self;
        c.set_pose(CameraPose {
            center,
            zoom: zoom.min(max_zoom),
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        });
        c.center = c.center_for_f64(center, [(x0 + x1) / 2.0, (y0 + y1) / 2.0]);
        c.pose()
    }

    /// Column-major matrix taking local px `(x, y, 1)`, with local px =
    /// `(p - center) * scale` (not rotated), to clip space `(x, y, w)`:
    /// clip x and y over w give normalized device coordinates (y up).
    pub fn local_to_clip(&self) -> [[f64; 3]; 3] {
        let ((cb, sb), (ct, st)) = self.trig();
        let (hx, hy) = self.half();
        let (hx, hy) = (hx.max(0.5), hy.max(0.5));
        let d = self.eye_distance();
        [
            [cb / hx, sb * ct / hy, sb * st / d],
            [sb / hx, -cb * ct / hy, -cb * st / d],
            [0.0, 0.0, 1.0],
        ]
    }

    /// Column-major matrix taking `tile`'s mesh units (`0..extent` across the
    /// tile) to clip space `(x, y, w)`; computed in f64, rounded at the end.
    pub fn tile_clip_matrix(&self, tile: TileId, extent: f64) -> [[f32; 3]; 3] {
        let n = libm::exp2(f64::from(tile.z.min(31)));
        let c = self.center_clamped();
        let s = self.scale();
        let k = s / (extent * n);
        let ox = (f64::from(tile.x) / n - c.x) * s;
        let oy = (f64::from(tile.y) / n - c.y) * s;
        let m = self.local_to_clip();
        // m * [[k, 0, 0], [0, k, 0], [ox, oy, 1]], column-major.
        let mut out = [[0.0f32; 3]; 3];
        for r in 0..3 {
            out[0][r] = (m[0][r] * k) as f32;
            out[1][r] = (m[1][r] * k) as f32;
            out[2][r] = (m[0][r] * ox + m[1][r] * oy + m[2][r]) as f32;
        }
        out
    }

    /// The ground under the screen corners: top-left, top-right,
    /// bottom-right, bottom-left.
    pub fn footprint(&self) -> [WorldPoint; 4] {
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        let at = |s: [f64; 2]| self.ground_at(s).unwrap_or_else(|| self.center_clamped());
        [at([0.0, 0.0]), at([w, 0.0]), at([w, h]), at([0.0, h])]
    }

    /// Tiles covering [`Camera::footprint`], disjoint and of mixed zooms,
    /// nearest first (smallest corner depth, then distance to the center);
    /// at most [`MAX_VISIBLE_TILES`], never empty.
    ///
    /// The base zoom `z0` is `floor(zoom)` clamped to `[min_zoom, max_zoom]`.
    /// A tile whose corners' smallest depth is `w` gets zoom
    /// `z0 - floor(log2(w))`, at most [`LOD_LEVELS`] below `z0` (never below
    /// `min_zoom`). While the count is too big `z0` is lowered; at `min_zoom`
    /// a 16x16 window around the center tile is the last resort.
    pub fn visible_tiles(&self, min_zoom: u8, max_zoom: u8) -> Vec<TileRequest> {
        let hi = max_zoom.min(31);
        let lo = min_zoom.min(hi);
        let quad = self.footprint();
        let c = self.center_clamped();
        let mut z0 = (libm::floor(clamp_zoom(self.zoom)) as u8).clamp(lo, hi);
        let mut out = loop {
            if let Some(out) = self.cover(&quad, z0, lo) {
                break out;
            }
            if z0 > lo {
                z0 -= 1;
            } else {
                break center_window(&quad, c, z0);
            }
        };
        if out.is_empty() {
            let t = crate::geo::tile_containing(c, z0);
            out.push(TileRequest { draw: t, source: t });
        }
        let dist = |t: TileId| {
            let n = (1u64 << t.z) as f64;
            let dx = (t.x as f64 + 0.5) / n - c.x;
            let dy = (t.y as f64 + 0.5) / n - c.y;
            dx * dx + dy * dy
        };
        out.sort_by(|a, b| {
            let (a, b) = (a.draw, b.draw);
            self.min_corner_depth(a)
                .total_cmp(&self.min_corner_depth(b))
                .then(dist(a).total_cmp(&dist(b)))
                .then((a.z, a.y, a.x).cmp(&(b.z, b.y, b.x)))
        });
        out
    }

    /// Tiles from `z0 - LOD_LEVELS` (not below `lo`) to `z0` covering `quad`;
    /// `None` when more than [`MAX_VISIBLE_TILES`] would be needed.
    fn cover(&self, quad: &[WorldPoint; 4], z0: u8, lo: u8) -> Option<Vec<TileRequest>> {
        let zmin = z0.saturating_sub(LOD_LEVELS).max(lo);
        let (x0, x1, y0, y1) = tile_range(quad, zmin);
        // In u64: on 32-bit targets a usize product can wrap below the cap.
        let count = u64::from(x1 - x0 + 1) * u64::from(y1 - y0 + 1);
        if count > MAX_VISIBLE_TILES as u64 {
            return None;
        }
        let count = count as usize;
        // Depth first: each split replaces one tile by four, at most
        // `z0 - zmin <= LOD_LEVELS` levels deep, so the stack stays below
        // `count + 3 * LOD_LEVELS`.
        let mut stack = Vec::with_capacity(count + 3 * usize::from(LOD_LEVELS));
        for y in y0..=y1 {
            for x in x0..=x1 {
                stack.push(TileId { z: zmin, x, y });
            }
        }
        let mut out = Vec::new();
        while let Some(t) = stack.pop() {
            if !intersects(quad, t) {
                continue;
            }
            if t.z < self.wanted_zoom(t, z0, zmin) {
                let (x, y, z) = (t.x * 2, t.y * 2, t.z + 1);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    stack.push(TileId {
                        z,
                        x: x + dx,
                        y: y + dy,
                    });
                }
            } else if out.len() == MAX_VISIBLE_TILES {
                return None;
            } else {
                out.push(TileRequest { draw: t, source: t });
            }
        }
        Some(out)
    }

    /// Smallest [`Camera::depth`] of the tile's corners.
    fn min_corner_depth(&self, t: TileId) -> f64 {
        tile_corners(t)
            .into_iter()
            .map(|p| self.depth(p))
            .fold(f64::INFINITY, f64::min)
    }

    /// `z0 - floor(log2(w))` for the smallest depth `w` (at least 1) of the
    /// tile's corners, not below `zmin`.
    fn wanted_zoom(&self, t: TileId, z0: u8, zmin: u8) -> u8 {
        let w = self.min_corner_depth(t);
        let w = if w > 1.0 { w } else { 1.0 };
        let drop = libm::floor(libm::log2(w)).min(f64::from(z0));
        let drop = if drop.is_finite() { drop as u8 } else { z0 };
        (z0 - drop).max(zmin)
    }
}

/// Corners of `t` in world units: top-left, top-right, bottom-right,
/// bottom-left.
fn tile_corners(t: TileId) -> [WorldPoint; 4] {
    let n = (1u64 << t.z) as f64;
    let (x0, y0) = (f64::from(t.x) / n, f64::from(t.y) / n);
    let (x1, y1) = ((f64::from(t.x) + 1.0) / n, (f64::from(t.y) + 1.0) / n);
    [
        WorldPoint { x: x0, y: y0 },
        WorldPoint { x: x1, y: y0 },
        WorldPoint { x: x1, y: y1 },
        WorldPoint { x: x0, y: y1 },
    ]
}

/// Inclusive tile ranges `(x0, x1, y0, y1)` at zoom `z` overlapping the
/// bounding box of `quad`, clamped to the world (at least one tile).
fn tile_range(quad: &[WorldPoint; 4], z: u8) -> (u32, u32, u32, u32) {
    let n = (1u64 << z) as f64;
    let range = |v: [f64; 4]| {
        let a = v.iter().copied().fold(f64::INFINITY, f64::min);
        let b = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let top = n - 1.0;
        let a0 = libm::floor(a * n).clamp(0.0, top);
        let b0 = (libm::ceil(b * n) - 1.0).clamp(a0, top);
        (a0 as u32, b0 as u32)
    };
    let (x0, x1) = range(quad.map(|p| p.x));
    let (y0, y1) = range(quad.map(|p| p.y));
    (x0, x1, y0, y1)
}

/// Last resort: the tiles of a 16x16 window around the center tile that
/// overlap `quad`.
fn center_window(quad: &[WorldPoint; 4], c: WorldPoint, z: u8) -> Vec<TileRequest> {
    let (x0, x1, y0, y1) = tile_range(quad, z);
    let ct = crate::geo::tile_containing(c, z);
    let x0 = x0.max(ct.x.saturating_sub(7));
    let x1 = x1.min(ct.x.saturating_add(8)).max(x0);
    let y0 = y0.max(ct.y.saturating_sub(7));
    let y1 = y1.min(ct.y.saturating_add(8)).max(y0);
    let mut out = Vec::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            let t = TileId { z, x, y };
            if intersects(quad, t) {
                out.push(TileRequest { draw: t, source: t });
            }
        }
    }
    out
}

/// Whether tile `t` and the convex `quad` overlap with a positive area
/// (separating-axis test: touching edges do not count).
fn intersects(quad: &[WorldPoint; 4], t: TileId) -> bool {
    let corners = tile_corners(t);
    let apart = |ax: f64, ay: f64| {
        let span = |pts: &[WorldPoint; 4]| {
            pts.iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
                    let d = p.x * ax + p.y * ay;
                    (lo.min(d), hi.max(d))
                })
        };
        let (a0, a1) = span(&corners);
        let (b0, b1) = span(quad);
        a1 <= b0 || b1 <= a0
    };
    if apart(1.0, 0.0) || apart(0.0, 1.0) {
        return false;
    }
    (0..4).all(|i| {
        let (p, q) = (quad[i], quad[(i + 1) % 4]);
        let (ex, ey) = (q.x - p.x, q.y - p.y);
        // A zero-length edge gives no axis.
        (ex == 0.0 && ey == 0.0) || !apart(-ey, ex)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn cam(zoom: f64, w: u32, h: u32) -> Camera {
        Camera {
            center: WorldPoint { x: 0.5, y: 0.5 },
            zoom,
            width: w,
            height: h,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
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
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        };
        assert_eq!(c.world_to_screen(c.center).unwrap(), [400.0, 300.0]);
    }

    #[test]
    fn screen_world_round_trip() {
        let c = cam(12.3, 800, 600);
        let w = c.screen_to_world([123.0, 456.0]).unwrap();
        let s = c.world_to_screen(w).unwrap();
        assert!((s[0] - 123.0).abs() < 1e-2 && (s[1] - 456.0).abs() < 1e-2);
    }

    fn phone() -> Camera {
        Camera {
            pixel_ratio: 2.75,
            ..cam(12.0, 1080, 2340)
        }
    }

    /// `phone` moved to the pose fitting `min`..`max` into `free`.
    fn fitted(min: WorldPoint, max: WorldPoint, free: [f32; 4]) -> Camera {
        let mut c = phone();
        c.bearing_deg = 70.0;
        c.pitch_deg = 45.0;
        let pose = c.pose_to_fit(min, max, free, 24.0, 17.0);
        c.set_pose(pose);
        c
    }

    fn mid(a: WorldPoint, b: WorldPoint) -> WorldPoint {
        WorldPoint {
            x: (a.x + b.x) / 2.0,
            y: (a.y + b.y) / 2.0,
        }
    }

    #[test]
    fn fit_puts_both_corners_inside_the_free_part() {
        let free = [0.0, 600.0, 1080.0, 1500.0];
        let pad = 24.0 * 2.75;
        // A wide box and a tall one.
        for (dx, dy) in [(0.004, 0.001), (0.001, 0.004)] {
            let min = WorldPoint { x: 0.508, y: 0.353 };
            let max = WorldPoint {
                x: min.x + dx,
                y: min.y + dy,
            };
            let c = fitted(min, max, free);
            assert_eq!((c.bearing_deg, c.pitch_deg), (0.0, 0.0));
            let a = c.world_to_screen(min).unwrap();
            let b = c.world_to_screen(max).unwrap();
            assert!(a[0] >= pad - 0.5 && a[1] >= 600.0 + pad - 0.5, "{a:?}");
            assert!(b[0] <= 1080.0 - pad + 0.5 && b[1] <= 1500.0 - pad + 0.5);
            // As close as it fits: one side touches the padding.
            assert!((a[0] - pad).abs() < 1.0 || (a[1] - 600.0 - pad).abs() < 1.0);
            let m = c.world_to_screen(mid(min, max)).unwrap();
            assert!(
                (m[0] - 540.0).abs() < 1.0 && (m[1] - 1050.0).abs() < 1.0,
                "{m:?}"
            );
            // The corners in any order.
            assert_eq!(fitted(max, min, free), c);
        }
    }

    #[test]
    fn fit_of_a_point_uses_the_zoom_cap() {
        let p = WorldPoint { x: 0.508, y: 0.353 };
        let c = fitted(p, p, [0.0, 600.0, 1080.0, 1500.0]);
        assert_eq!(c.zoom, 17.0);
        let s = c.world_to_screen(p).unwrap();
        assert!((s[0] - 540.0).abs() < 1.0 && (s[1] - 1050.0).abs() < 1.0);
    }

    #[test]
    fn fit_without_a_free_part_uses_the_screen() {
        let min = WorldPoint { x: 0.508, y: 0.353 };
        let max = WorldPoint { x: 0.512, y: 0.354 };
        let whole = fitted(min, max, [0.0, 0.0, 1080.0, 2340.0]);
        for free in [
            [0.0; 4],
            [0.0, 900.0, 1080.0, 900.0],
            [500.0, 0.0, 100.0, 2340.0],
            [0.0, f32::NAN, 1080.0, 1500.0],
            [0.0, 0.0, f32::INFINITY, 1500.0],
        ] {
            assert_eq!(fitted(min, max, free), whole, "{free:?}");
        }
        // Padding wider than the free part still gives a usable zoom.
        let c = fitted(min, max, [500.0, 1000.0, 520.0, 1020.0]);
        assert!(c.zoom >= 0.0 && c.zoom < whole.zoom);
    }

    #[test]
    fn zoom_at_keeps_point_under_cursor() {
        let mut c = cam(10.0, 800, 600);
        let before = c.screen_to_world([100.0, 50.0]).unwrap();
        c.zoom_at(2.0, [100.0, 50.0]);
        let after = c.screen_to_world([100.0, 50.0]).unwrap();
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
            bearing_deg: 0.0,
            pitch_deg: 0.0,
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
        let (a, b) = (
            c1.world_to_screen(w).unwrap(),
            c2.world_to_screen(w).unwrap(),
        );
        assert!(((b[0] - 400.0) - 2.0 * (a[0] - 400.0)).abs() < 1e-3);
        assert!(((b[1] - 300.0) - 2.0 * (a[1] - 300.0)).abs() < 1e-3);
        let back = c2.screen_to_world(b).unwrap();
        assert!((back.x - w.x).abs() < 1e-9 && (back.y - w.y).abs() < 1e-9);
        // A 100 px drag moves the center half as far at ratio 2.
        let (mut p1, mut p2) = (c1, c2);
        p1.pan_pixels(100.0, 0.0);
        p2.pan_pixels(100.0, 0.0);
        assert!(((0.5 - p2.center.x) * 2.0 - (0.5 - p1.center.x)).abs() < 1e-12);
        // zoom_at keeps the anchor fixed at ratio 2 too.
        let mut z = c2;
        let before = z.screen_to_world([100.0, 50.0]).unwrap();
        z.zoom_at(2.0, [100.0, 50.0]);
        let after = z.screen_to_world([100.0, 50.0]).unwrap();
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

    fn tilted(bearing: f64, pitch: f64) -> Camera {
        Camera {
            center: WorldPoint { x: 0.52, y: 0.36 },
            zoom: 15.3,
            width: 1080,
            height: 2340,
            pixel_ratio: 2.75,
            bearing_deg: bearing,
            pitch_deg: pitch,
        }
    }

    fn dist_px(a: [f32; 2], b: [f32; 2]) -> f32 {
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
    }

    fn dist_world(a: WorldPoint, b: WorldPoint) -> f64 {
        libm::sqrt((a.x - b.x) * (a.x - b.x) + (a.y - b.y) * (a.y - b.y))
    }

    #[test]
    fn local_px_through_local_to_clip_match_world_to_screen() {
        for (bearing, pitch) in [(0.0, 0.0), (37.0, 55.0), (200.0, 60.0)] {
            let c = tilted(bearing, pitch);
            let m = c.local_to_clip();
            for (dx, dy) in [(0.0, 0.0), (0.0003, -0.0004), (-0.0002, -0.0001)] {
                let p = WorldPoint {
                    x: c.center.x + dx,
                    y: c.center.y + dy,
                };
                let [x, y] = c.world_to_local(p);
                let clip = |r: usize| m[0][r] * x + m[1][r] * y + m[2][r];
                let w = clip(2);
                let Some(s) = c.world_to_screen(p) else {
                    continue;
                };
                let sx = (clip(0) / w + 1.0) / 2.0 * f64::from(c.width);
                let sy = (1.0 - clip(1) / w) / 2.0 * f64::from(c.height);
                assert!(
                    (sx - f64::from(s[0])).abs() < 0.05 && (sy - f64::from(s[1])).abs() < 0.05,
                    "bearing {bearing} pitch {pitch}: {sx},{sy} vs {s:?}"
                );
            }
        }
    }

    #[test]
    fn world_to_local_clamps_the_center() {
        let mut c = tilted(0.0, 0.0);
        c.center = WorldPoint {
            x: f64::NAN,
            y: 2.0,
        };
        let [x, y] = c.world_to_local(WorldPoint { x: 0.5, y: 1.0 });
        assert!(x == 0.0 && y == 0.0);
    }

    #[test]
    fn flat_camera_is_unchanged() {
        let c = tilted(0.0, 0.0);
        let s = 256.0 * 2.75 * libm::exp2(15.3);
        let (hx, hy) = (540.0, 1170.0);
        for i in 0..20 {
            let f = i as f64;
            let p = WorldPoint {
                x: 0.52 + (f - 10.0) * 3e-5,
                y: 0.36 + (7.0 - f) * 2e-5,
            };
            let old = [
                ((p.x - 0.52) * s + hx) as f32,
                ((p.y - 0.36) * s + hy) as f32,
            ];
            let d = dist_px(c.world_to_screen(p).unwrap(), old);
            assert!(d < 1e-3, "point {i}: {d} px");
            let px = [(f * 53.0) as f32, (2300.0 - f * 97.0) as f32];
            let back = c.screen_to_world(px).unwrap();
            let old = WorldPoint {
                x: 0.52 + (px[0] as f64 - hx) / s,
                y: 0.36 + (px[1] as f64 - hy) / s,
            };
            let d = dist_world(back, old) * s;
            assert!(d < 1e-3, "pixel {i}: {d} px");
            assert_eq!(c.depth(p), 1.0);
        }
    }

    #[test]
    fn bearing_points_heading_up() {
        let c = tilted(90.0, 0.0);
        let east = WorldPoint {
            x: 0.52 + 1e-5,
            y: 0.36,
        };
        let mid = c.world_to_screen(c.center).unwrap();
        let s = c.world_to_screen(east).unwrap();
        assert!(
            (s[0] - mid[0]).abs() < 1e-3,
            "{} px sideways",
            s[0] - mid[0]
        );
        assert!(s[1] < mid[1] - 1.0, "{} px", mid[1] - s[1]);
    }

    #[test]
    fn tilted_round_trip() {
        let c = tilted(37.0, 55.0);
        for i in 0..9 {
            for j in 0..9 {
                let px = [i as f32 * 1080.0 / 8.0, j as f32 * 2340.0 / 8.0];
                let w = c.screen_to_world(px).unwrap();
                let back = c.world_to_screen(w).unwrap();
                let d = dist_px(back, px);
                assert!(d < 1e-2, "grid {i},{j}: {d} px");
            }
        }
    }

    #[test]
    fn tilt_shrinks_the_far_side() {
        let c = tilted(0.0, 50.0);
        let top = c.depth(c.screen_to_world([540.0, 0.0]).unwrap());
        let bottom = c.depth(c.screen_to_world([540.0, 2340.0]).unwrap());
        assert!(top > 1.0 && 1.0 > bottom, "top {top}, bottom {bottom}");
    }

    #[test]
    fn footprint_is_a_trapezoid_when_tilted() {
        let c = tilted(0.0, 60.0);
        let [tl, tr, br, bl] = c.footprint();
        let s = c.scale();
        let top = tr.x - tl.x;
        let bottom = br.x - bl.x;
        assert!(
            top > bottom && bottom > 0.0,
            "{} vs {} px",
            top * s,
            bottom * s
        );
        assert!((tl.y - tr.y).abs() * s < 1e-6, "{} px", (tl.y - tr.y) * s);
        assert!((bl.y - br.y).abs() * s < 1e-6, "{} px", (bl.y - br.y) * s);
        assert!(tl.y < bl.y);
    }

    #[test]
    fn matrix_matches_world_to_screen() {
        let c = tilted(37.0, 55.0);
        let (hx, hy) = (540.0f64, 1170.0f64);
        let extent = 4096.0;
        let tiles: Vec<TileId> = c
            .visible_tiles(0, 16)
            .into_iter()
            .take(3)
            .map(|r| r.draw)
            .collect();
        assert_eq!(tiles.len(), 3);
        for t in tiles {
            let m = c.tile_clip_matrix(t, extent);
            let n = (1u64 << t.z) as f64;
            for (mx, my) in [(0.0, 0.0), (extent, 0.0), (extent, extent), (0.0, extent)] {
                let p = WorldPoint {
                    x: (t.x as f64 + mx / extent) / n,
                    y: (t.y as f64 + my / extent) / n,
                };
                let s = c.world_to_screen(p).unwrap();
                let want = [(s[0] as f64 - hx) / hx, -(s[1] as f64 - hy) / hy];
                let (mx, my) = (mx as f32, my as f32);
                let clip = [
                    m[0][0] * mx + m[1][0] * my + m[2][0],
                    m[0][1] * mx + m[1][1] * my + m[2][1],
                    m[0][2] * mx + m[1][2] * my + m[2][2],
                ];
                let got = [(clip[0] / clip[2]) as f64, (clip[1] / clip[2]) as f64];
                let d = libm::fmax((got[0] - want[0]).abs(), (got[1] - want[1]).abs());
                assert!(d < 1e-4, "tile corner off by {d} clip units");
            }
        }
    }

    #[test]
    fn drag_keeps_ground_under_finger() {
        let mut c = tilted(20.0, 45.0);
        let (a, b) = ([300.0, 1500.0], [420.0, 900.0]);
        let ground = c.screen_to_world(a).unwrap();
        c.drag(a, b);
        let d = dist_world(c.screen_to_world(b).unwrap(), ground);
        assert!(d < 1e-9, "{} px", d * c.scale());
    }

    #[test]
    fn rotate_about_keeps_anchor() {
        let mut c = tilted(345.0, 40.0);
        let a = [200.0, 1800.0];
        let ground = c.screen_to_world(a).unwrap();
        c.rotate_about(30.0, a);
        let d = dist_world(c.screen_to_world(a).unwrap(), ground);
        assert!(d < 1e-9, "{} px", d * c.scale());
        assert!(
            (c.effective_bearing() - 15.0).abs() < 1e-9,
            "{}",
            c.effective_bearing()
        );
    }

    #[test]
    fn center_for_places_anchor() {
        let mut c = tilted(123.0, 35.0);
        let anchor = WorldPoint {
            x: 0.52 + 4e-5,
            y: 0.36 - 1e-5,
        };
        let screen = [700.0, 1900.0];
        c.center = c.center_for(anchor, screen);
        let d = dist_px(c.world_to_screen(anchor).unwrap(), screen);
        assert!(d < 1e-3, "{d} px");
    }

    #[test]
    fn bad_bearing_and_pitch_are_sanitized() {
        let bearings = [
            (f64::NAN, 0.0),
            (f64::INFINITY, 0.0),
            (f64::NEG_INFINITY, 0.0),
            (720.0, 0.0),
            (-90.0, 270.0),
            (350.0 + 20.0, 10.0),
        ];
        let pitches = [
            (f64::NAN, 0.0),
            (89.0, 60.0),
            (-5.0, 0.0),
            (f64::INFINITY, 60.0),
        ];
        for (b, want_b) in bearings {
            for (p, want_p) in pitches {
                let mut c = tilted(b, p);
                let eb = c.effective_bearing();
                let ep = c.effective_pitch();
                assert!((eb - want_b).abs() < 1e-9, "bearing {b}: {eb}");
                assert!((0.0..360.0).contains(&eb), "bearing {b}: {eb}");
                assert_eq!(ep, want_p, "pitch {p}");
                // Nothing panics, and the screen stays on the ground.
                for px in [[0.0, 0.0], [1080.0, 2340.0], [540.0, 1170.0]] {
                    let w = c.screen_to_world(px).unwrap();
                    assert!(c.world_to_screen(w).is_some());
                    assert!(c.depth(w).is_finite());
                }
                let _ = c.footprint();
                let _ = c.local_to_clip();
                let _ = c.tile_clip_matrix(TileId { z: 3, x: 4, y: 2 }, 4096.0);
                let _ = c.center_for(c.center, [10.0, 10.0]);
                let _ = c.visible_tiles(0, 14);
                c.drag([0.0, 0.0], [5.0, 5.0]);
                c.rotate_about(f64::NAN, [3.0, 3.0]);
                c.rotate_about(10.0, [3.0, 3.0]);
                c.tilt_by(f64::NAN);
                c.tilt_by(100.0);
                assert_eq!(c.effective_pitch(), 60.0);
                c.zoom_at(2.0, [1.0, 1.0]);
                c.pan_pixels(4.0, -4.0);
            }
        }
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
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        };
        assert!(!c.visible_tiles(5, 2).is_empty());
        let mut c = c;
        c.zoom_at(f64::NAN, [0.0, 0.0]);
        c.pan_pixels(1e9, -1e9);
    }

    /// The tile selection before tilted views (Task 4), kept to check that a
    /// flat, north-up camera still gets exactly the same tiles.
    fn old_visible_tiles(cam: &Camera, min_zoom: u8, max_zoom: u8) -> Vec<TileRequest> {
        let hi = max_zoom.min(31);
        let lo = min_zoom.min(hi);
        let c = cam.center_clamped();
        let s = cam.scale();
        let (hx, hy) = cam.half();
        let (rx, ry) = (hx / s, hy / s);
        let (minx, maxx) = (c.x - rx, c.x + rx);
        let (miny, maxy) = (c.y - ry, c.y + ry);

        let mut z = (libm::floor(clamp_zoom(cam.zoom)) as u8).clamp(lo, hi);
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

    #[test]
    fn flat_view_keeps_todays_tiles() {
        let mut cams: Vec<(Camera, u8, u8)> = vec![
            (cam(1.0, 512, 512), 0, 14),
            (cam(17.5, 800, 600), 0, 14),
            (off_center(), 0, 14),
            (off_center(), 10, 14),
            (cam(12.0, 1024, 720), 0, 14),
            (with_ratio(cam(12.0, 2048, 1440), 2.0), 0, 14),
            (cam(11.3, 800, 600), 0, 14),
            (tilted(0.0, 0.0), 0, 16),
            (tilted(0.0, 0.0), 0, 14),
        ];
        for z in [0.0, 3.0, 8.0, 10.0, 14.0, 20.0] {
            cams.push((cam(z, 4000, 4000), 0, 14));
        }
        let extreme = Camera {
            center: WorldPoint {
                x: f64::NAN,
                y: 9.0,
            },
            zoom: f64::INFINITY,
            width: 0,
            height: 0,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        };
        cams.push((extreme, 5, 2));
        for (i, (c, lo, hi)) in cams.iter().enumerate() {
            let new = c.visible_tiles(*lo, *hi);
            let old = old_visible_tiles(c, *lo, *hi);
            assert_eq!(new, old, "camera {i}: {} vs {} tiles", new.len(), old.len());
        }
    }

    /// Phone in portrait, tilted to the maximum and turned.
    fn driving() -> Camera {
        let mut c = tilted(30.0, 60.0);
        c.zoom = 16.4;
        c
    }

    fn tile_holds(t: TileId, p: WorldPoint) -> bool {
        let n = (1u64 << t.z) as f64;
        let (fx, fy) = (p.x * n, p.y * n);
        libm::floor(fx) == f64::from(t.x) && libm::floor(fy) == f64::from(t.y)
    }

    fn tile_under(tiles: &[TileRequest], p: WorldPoint) -> Vec<TileId> {
        tiles
            .iter()
            .map(|r| r.draw)
            .filter(|t| tile_holds(*t, p))
            .collect()
    }

    #[test]
    fn tilted_view_covers_the_footprint() {
        let c = driving();
        let tiles = c.visible_tiles(0, 16);
        for i in 0..20 {
            for j in 0..40 {
                let px = [
                    (i as f32 + 0.5) * 1080.0 / 20.0,
                    (j as f32 + 0.5) * 2340.0 / 40.0,
                ];
                let g = c.screen_to_world(px).unwrap();
                let n = tile_under(&tiles, g).len();
                assert_eq!(n, 1, "grid {i},{j}: under {n} tiles");
            }
        }
    }

    #[test]
    fn far_tiles_use_lower_zoom() {
        let c = driving();
        let tiles = c.visible_tiles(0, 16);
        let bottom = tile_under(&tiles, c.screen_to_world([540.0, 2339.0]).unwrap());
        let top = tile_under(&tiles, c.screen_to_world([540.0, 1.0]).unwrap());
        assert_eq!(bottom.len(), 1);
        assert_eq!(top.len(), 1);
        assert_eq!(bottom[0].z, 16, "bottom tile z{}", bottom[0].z);
        assert!(top[0].z <= 15, "top tile z{}", top[0].z);
        let low = tiles.iter().map(|r| r.draw.z).min().unwrap();
        assert!(low >= 13, "lowest tile z{low}");
        assert!(tiles.iter().all(|r| r.draw == r.source));
    }

    fn is_ancestor(a: TileId, b: TileId) -> bool {
        a.z < b.z && (b.x >> (b.z - a.z)) == a.x && (b.y >> (b.z - a.z)) == a.y
    }

    #[test]
    fn tiles_are_disjoint() {
        let tiles = driving().visible_tiles(0, 16);
        for a in &tiles {
            for b in &tiles {
                assert!(
                    !is_ancestor(a.draw, b.draw),
                    "z{} tile holds a returned z{} tile",
                    a.draw.z,
                    b.draw.z
                );
            }
            let same = tiles.iter().filter(|b| b.draw == a.draw).count();
            assert_eq!(same, 1, "z{} tile returned {same} times", a.draw.z);
        }
    }

    #[test]
    fn tilted_count_is_small() {
        let n = driving().visible_tiles(0, 16).len();
        assert!(n <= 64, "{n} tiles");
        let mut c = driving();
        c.center = crate::geo::project(crate::geo::LonLat {
            lon: 3.08,
            lat: 45.78,
        });
        c.zoom = 10.0;
        let t = c.visible_tiles(0, 14);
        assert!(
            !t.is_empty() && t.len() <= MAX_VISIBLE_TILES,
            "{} tiles",
            t.len()
        );
    }

    /// Area of `poly` clipped to the screen rectangle (Sutherland-Hodgman).
    fn on_screen_area(poly: Vec<[f64; 2]>, w: f64, h: f64) -> f64 {
        let mut poly = poly;
        // Inside test and edge crossing for each screen side.
        let sides: [(usize, f64, bool); 4] =
            [(0, 0.0, true), (0, w, false), (1, 0.0, true), (1, h, false)];
        for (axis, at, keep_above) in sides {
            let inside = |p: [f64; 2]| {
                if keep_above {
                    p[axis] >= at
                } else {
                    p[axis] <= at
                }
            };
            let mut next = Vec::new();
            for k in 0..poly.len() {
                let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
                if inside(a) {
                    next.push(a);
                }
                if inside(a) != inside(b) {
                    let t = (at - a[axis]) / (b[axis] - a[axis]);
                    next.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
                }
            }
            poly = next;
            if poly.is_empty() {
                return 0.0;
            }
        }
        let mut area = 0.0;
        for k in 0..poly.len() {
            let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
            area += a[0] * b[1] - b[0] * a[1];
        }
        area.abs() / 2.0
    }

    #[test]
    fn rotated_flat_view_skips_corner_tiles() {
        let c = tilted(45.0, 0.0);
        let tiles = c.visible_tiles(0, 16);
        let z = tiles[0].draw.z;
        assert!(tiles.iter().all(|r| r.draw.z == z && r.draw == r.source));
        let n = (1u64 << z) as f64;
        let fp = c.footprint();
        let span = |v: [f64; 4]| {
            let lo = libm::floor(v.iter().copied().fold(f64::INFINITY, f64::min) * n);
            let hi = libm::ceil(v.iter().copied().fold(f64::NEG_INFINITY, f64::max) * n);
            (hi - lo) as usize
        };
        let boxed = span(fp.map(|p| p.x)) * span(fp.map(|p| p.y));
        assert!(
            tiles.len() < boxed,
            "{} tiles, box holds {boxed}",
            tiles.len()
        );
        for i in 0..=10 {
            for j in 0..=20 {
                let px = [i as f32 * 1079.0 / 10.0, j as f32 * 2339.0 / 20.0];
                let n = tile_under(&tiles, c.screen_to_world(px).unwrap()).len();
                assert_eq!(n, 1, "grid {i},{j}: under {n} tiles");
            }
        }
        for r in &tiles {
            let t = r.draw;
            let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
            let poly = corners
                .iter()
                .map(|(dx, dy)| {
                    let p = WorldPoint {
                        x: (f64::from(t.x) + dx) / n,
                        y: (f64::from(t.y) + dy) / n,
                    };
                    let s = c.world_to_screen(p).unwrap();
                    [f64::from(s[0]), f64::from(s[1])]
                })
                .collect();
            let area = on_screen_area(poly, 1080.0, 2340.0);
            assert!(area > 0.0, "z{z} tile off screen: {area} px2");
        }
    }

    /// 2^34 start tiles: the count must not wrap on 32-bit targets.
    #[test]
    fn huge_viewport_stays_bounded() {
        let mut c = cam(20.0, u32::MAX, u32::MAX);
        c.pixel_ratio = 0.5;
        let t = c.visible_tiles(0, 22);
        assert!(
            !t.is_empty() && t.len() <= MAX_VISIBLE_TILES,
            "{} tiles",
            t.len()
        );
    }
}
