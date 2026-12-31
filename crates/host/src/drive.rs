// SPDX-License-Identifier: GPL-3.0-or-later
//! One trip as the map shows it: the [`NavDriver`], the puck's smoothing and
//! the route overlay, shared by the desktop viewer and the phone.
//!
//! The overlay holds only the route points near the camera's view (see
//! [`clip_runs`]), so what is drawn stays small on a long route. Finding
//! those points still scans the whole route on every frame.
//! Nothing here prints a position (project rule 1): [`DriveView`]'s `Debug`
//! hides everything.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use brumie_core::geo::{LonLat, WorldPoint, project};
use brumie_core::nav::{Fix, GLIDE_EXTRAPOLATE_MAX_S, Glide, NavState, NavStatus, PuckPose, Trip};
use brumie_core::routing::Route;
use brumie_core::style::OverlayColors;
use brumie_core::view::{Camera, FollowInput};
use brumie_render_wgpu::{Casing, MapOverlay, OverlayLine, Puck};

use crate::{JobResult, NavDriver, RerouteTiming, RoutingWorkers};

/// Route fill and casing widths, and the driven trail's, from the mockup.
pub const ROUTE_WIDTH_PX: f32 = 12.0;
pub const ROUTE_CASING_PX: f32 = 17.0;
pub const TRAIL_WIDTH_PX: f32 = 14.0;

/// The route is kept this far (a fraction of the view's larger side) around
/// the view, on each side.
pub(crate) const CLIP_MARGIN: f64 = 0.25;
/// A fix at or below this speed (m/s) is a standstill: GPS jitter must not
/// move the puck by metres.
const STANDSTILL_MPS: f32 = 0.5;
/// A standstill fix whose match (or position, off the route) is further than
/// this (m) from the last one given to the glide is fed to it anyway (a car
/// creeping in a queue).
const STANDSTILL_HOLD_M: f64 = 10.0;
/// The puck counts as moving while its drawn speed is above this (m/s;
/// 2 cm/s is far below a pixel per frame) or it turns faster than
/// [`TURNING_DEG_S`] degrees per second.
const DRAWN_STILL_MPS: f64 = 0.02;
const TURNING_DEG_S: f64 = 1.0;
const M_PER_DEG: f64 = 111_195.0;

/// Driver, puck smoothing and overlay of one trip (one per trip, any clock
/// in ms: the one of the fixes).
pub struct DriveView {
    driver: NavDriver,
    state: NavState,
    /// The latest fix (its Debug hides the position): the puck's smoothing
    /// restarts from it on a new route. Only the latest: no trace is kept.
    last_fix: Option<Fix>,
    /// Smooths the puck along the current route.
    glide: Glide,
    /// The pose last drawn and its time, for the next route's glide.
    shown: Option<(PuckPose, u64)>,
    /// The generation whose route `glide` and `projected` were built for.
    glide_generation: u32,
    /// The route's shape in world coordinates, projected once per generation.
    projected: Arc<[WorldPoint]>,
    /// A fix or a route switch came and no frame has been drawn since: the
    /// next frame is drawn whatever it shows.
    pending: bool,
    /// The last fix given to the glide: its match, position, status and (for
    /// the extrapolation) speed and time.
    fed: Option<Fed>,
    /// The distance to the maneuver at that fix, for the follow camera
    /// (`INFINITY` without one). Held with the puck: a jittering distance
    /// would move the zoom.
    maneuver_m: f64,
    /// The last frame's pose and clock, and whether the puck was still
    /// moving between the last two frames (true until two frames are known).
    drawn: Option<(PuckPose, u64)>,
    drawn_moving: bool,
}

#[derive(Clone, Copy)]
struct Fed {
    along: Option<f64>,
    pos: LonLat,
    status: NavStatus,
    speed_mps: f32,
    time_ms: u64,
}

impl fmt::Debug for DriveView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DriveView")
            .field("state", &self.state.status)
            .field("route", &format_args!("<hidden>"))
            .finish()
    }
}

fn project_shape(route: &Route) -> Arc<[WorldPoint]> {
    route.shape.iter().map(|&p| project(p)).collect()
}

impl DriveView {
    /// Starts following `route`; submits the driver's first jobs.
    pub fn start(route: Route, trip: Trip, workers: &RoutingWorkers) -> DriveView {
        let driver = NavDriver::start(route, trip, workers);
        let state = driver.state();
        DriveView {
            glide: Glide::new(driver.route()),
            projected: project_shape(driver.route()),
            glide_generation: state.generation,
            state,
            driver,
            last_fix: None,
            shown: None,
            pending: false,
            fed: None,
            maneuver_m: f64::INFINITY,
            drawn: None,
            drawn_moving: false,
        }
    }

    /// Matches `fix` (the driver gets every one) and moves the puck's
    /// smoothing to it, except for a standstill fix close to the last one
    /// the glide got: GPS jitter at a light leaves the puck, and the
    /// distance the follow camera zooms by, where they are.
    pub fn on_fix(&mut self, fix: &Fix, workers: &RoutingWorkers) -> NavState {
        self.last_fix = Some(*fix);
        self.state = self.driver.update(fix, workers);
        self.sync_glide();
        let along = self.state.matched.map(|m| m.along_m);
        let hold = fix.speed_mps <= STANDSTILL_MPS
            && self.fed.is_some_and(|f| {
                // The last fed fix must itself be a standstill: its anchor
                // speed is 0, so the glide does not extrapolate.
                f.speed_mps <= STANDSTILL_MPS
                    && f.status == self.state.status
                    && match (f.along, along) {
                        (Some(a), Some(b)) => (a - b).abs() <= STANDSTILL_HOLD_M,
                        (None, None) => {
                            let k = f.pos.lat.to_radians().cos();
                            ((f.pos.lon - fix.pos.lon) * k).hypot(f.pos.lat - fix.pos.lat)
                                * M_PER_DEG
                                <= STANDSTILL_HOLD_M
                        }
                        _ => false,
                    }
            });
        if !hold {
            self.feed(fix);
        }
        self.pending = true;
        self.state
    }

    fn feed(&mut self, fix: &Fix) {
        self.glide.on_fix(&self.state, fix);
        self.maneuver_m = if self.state.maneuver.is_some() {
            self.state.distance_to_maneuver_m
        } else {
            f64::INFINITY
        };
        self.fed = Some(Fed {
            along: self.state.matched.map(|m| m.along_m),
            pos: fix.pos,
            status: self.state.status,
            speed_mps: fix.speed_mps,
            time_ms: fix.time_ms,
        });
    }

    /// Hands a routing result to the driver. A result that is not the
    /// driver's (route choices) comes back.
    pub fn accept(&mut self, result: JobResult, workers: &RoutingWorkers) -> Option<JobResult> {
        let back = self.driver.accept(result, workers);
        self.state = self.driver.state();
        self.sync_glide();
        back
    }

    /// Flips the toll toggle. True when the switch to the other route was
    /// instant.
    pub fn toggle_tolls(&mut self, workers: &RoutingWorkers) -> bool {
        let switched = self.driver.toggle_tolls(workers);
        self.state = self.driver.state();
        self.sync_glide();
        switched
    }

    pub fn state(&self) -> NavState {
        self.state
    }

    pub fn route(&self) -> &Route {
        self.driver.route()
    }

    /// The trip with its current options (the toll toggle included).
    pub fn trip(&self) -> Trip {
        self.driver.trip()
    }

    pub fn last_reroute(&self) -> Option<RerouteTiming> {
        self.driver.last_reroute()
    }

    /// Speed of the latest fix, when it had one.
    pub fn last_speed_mps(&self) -> Option<f32> {
        self.last_fix.map(|f| f.speed_mps).filter(|v| v.is_finite())
    }

    /// Ends the trip: its queued routing jobs never start (see
    /// [`NavDriver::stop`]).
    pub fn stop(self, workers: &RoutingWorkers) {
        self.driver.stop(workers);
    }

    /// True while a frame can still change the puck at `now_ms`: a fix or
    /// route switch has not been drawn yet, the glide extrapolates a moving
    /// fix, or the last two frames showed the puck (or its heading) still
    /// moving. A car standing still settles within a few frames; the next
    /// fix makes it true again. False before the first fix.
    pub fn settling(&self, now_ms: u64) -> bool {
        let extrapolating = self.fed.is_some_and(|f| {
            f.speed_mps.is_finite()
                && f.speed_mps > 0.0
                && now_ms < f.time_ms + (GLIDE_EXTRAPOLATE_MAX_S * 1000.0) as u64
        });
        self.pending || extrapolating || self.drawn_moving
    }

    /// Rebuilds the glide and the projected shape when the route changed (a
    /// new generation), fed with the latest fix so the puck does not vanish
    /// until the next.
    fn sync_glide(&mut self) {
        if self.glide_generation == self.state.generation {
            return;
        }
        // Continue from where the puck was drawn, so it blends into the
        // new route instead of snapping.
        self.glide = match self.shown {
            Some((pose, now_ms)) => Glide::continue_from(self.driver.route(), &pose, now_ms),
            None => Glide::new(self.driver.route()),
        };
        self.projected = project_shape(self.driver.route());
        self.glide_generation = self.state.generation;
        self.pending = true;
        if let Some(fix) = self.last_fix {
            self.feed(&fix);
        }
    }

    /// Where the puck is drawn at `now_ms` (the clock of the fixes); `None`
    /// before the first fix.
    pub fn pose(&mut self, now_ms: u64) -> Option<PuckPose> {
        let pose = self.glide.at(now_ms);
        self.pending = false;
        self.shown = pose.map(|p| (p, now_ms));
        match (pose, self.drawn) {
            (Some(p), Some((q, t))) if now_ms > t => {
                let dt = (now_ms - t) as f64 / 1000.0;
                let k = p.pos.lat.to_radians().cos();
                let m = ((p.pos.lon - q.pos.lon) * k).hypot(p.pos.lat - q.pos.lat) * M_PER_DEG;
                let turn = {
                    let d = (f64::from(p.heading_deg) - f64::from(q.heading_deg)).rem_euclid(360.0);
                    d.min(360.0 - d)
                };
                self.drawn_moving = m / dt > DRAWN_STILL_MPS || turn / dt > TURNING_DEG_S;
                self.drawn = Some((p, now_ms));
            }
            // The same clock again: nothing to learn.
            (Some(_), Some((_, t))) if now_ms == t => {}
            (Some(p), _) => {
                self.drawn_moving = true;
                self.drawn = Some((p, now_ms));
            }
            (None, _) => {}
        }
        pose
    }

    /// What the map shows at `now_ms`: the driven part of the route in the
    /// trail color, the rest in navigation violet with its casing (both only
    /// where they come near the camera's view), the pin at the destination
    /// and the puck, plus the follow camera's input (none before the first
    /// fix). `moving` false gives the follow camera speed 0.
    pub fn frame(
        &mut self,
        now_ms: u64,
        camera: &Camera,
        night: bool,
        moving: bool,
    ) -> (MapOverlay, Option<FollowInput>) {
        let pose = self.pose(now_ms);
        let overlay = self.overlay(night, camera, pose.as_ref());
        let input = pose.map(|p| FollowInput {
            puck: project(p.pos),
            heading_deg: p.heading_deg,
            speed_mps: if moving {
                self.last_fix.map_or(0.0, |f| f.speed_mps)
            } else {
                0.0
            },
            distance_to_maneuver_m: self.maneuver_m,
        });
        (overlay, input)
    }

    fn overlay(&self, night: bool, camera: &Camera, pose: Option<&PuckPose>) -> MapOverlay {
        let colors = if night {
            OverlayColors::NIGHT
        } else {
            OverlayColors::DAY
        };
        let (min, max) = bounds(&camera.footprint());
        let margin = CLIP_MARGIN * (max.x - min.x).max(max.y - min.y);
        let shape = &*self.projected;
        let puck = pose.map(|p| Puck {
            pos: project(p.pos),
            heading_deg: p.heading_deg,
        });
        let mut lines = Vec::new();
        let mut add = |seq: &Seq, color, casing: bool| {
            for run in clip_by(seq.len(), |i| seq.at(i), min, max, margin) {
                lines.push(OverlayLine {
                    points: run.map(|i| seq.at(i)).collect(),
                    color,
                    width_px: if casing {
                        ROUTE_WIDTH_PX
                    } else {
                        TRAIL_WIDTH_PX
                    },
                    casing: casing.then_some(Casing {
                        color: colors.route_casing,
                        width_px: ROUTE_CASING_PX,
                    }),
                    // The route ahead keeps labels clear; the driven trail
                    // does not.
                    avoid_labels: casing,
                });
            }
        };
        match (pose.filter(|p| p.on_route), puck) {
            (Some(p), Some(puck)) => {
                let cut = usize::try_from(p.segment)
                    .unwrap_or(usize::MAX)
                    .saturating_add(1)
                    .min(shape.len());
                add(
                    &Seq {
                        head: &shape[..cut],
                        mid: Some(puck.pos),
                        tail: &[],
                    },
                    colors.trail,
                    false,
                );
                add(
                    &Seq {
                        head: &[],
                        mid: Some(puck.pos),
                        tail: &shape[cut..],
                    },
                    colors.route,
                    true,
                );
            }
            _ => add(
                &Seq {
                    head: shape,
                    mid: None,
                    tail: &[],
                },
                colors.route,
                true,
            ),
        }
        MapOverlay {
            lines,
            puck,
            pin: shape.last().copied(),
            nav_color: colors.route,
            ..MapOverlay::default()
        }
    }
}

/// A line made of two slices with an optional point between them, read by
/// index (so the route's halves and the puck join without a copy).
struct Seq<'a> {
    head: &'a [WorldPoint],
    mid: Option<WorldPoint>,
    tail: &'a [WorldPoint],
}

impl Seq<'_> {
    fn len(&self) -> usize {
        self.head.len() + usize::from(self.mid.is_some()) + self.tail.len()
    }

    fn at(&self, i: usize) -> WorldPoint {
        if let Some(&p) = self.head.get(i) {
            return p;
        }
        let i = i - self.head.len();
        match self.mid {
            Some(m) if i == 0 => m,
            Some(_) => self.tail[i - 1],
            None => self.tail[i],
        }
    }
}

/// The box around four points (min, max).
pub(crate) fn bounds(quad: &[WorldPoint; 4]) -> (WorldPoint, WorldPoint) {
    let mut min = quad[0];
    let mut max = quad[0];
    for p in &quad[1..] {
        min = WorldPoint {
            x: min.x.min(p.x),
            y: min.y.min(p.y),
        };
        max = WorldPoint {
            x: max.x.max(p.x),
            y: max.y.max(p.y),
        };
    }
    (min, max)
}

/// Index ranges of `points` whose segments touch the box (min, max) grown
/// by `margin` on each side. A range `a..b` holds the consecutive points
/// `a` to `b - 1`; a segment crossing the box with both ends outside gives
/// a range of its two points.
pub fn clip_runs(
    points: &[WorldPoint],
    min: WorldPoint,
    max: WorldPoint,
    margin: f64,
) -> Vec<Range<usize>> {
    clip_by(points.len(), |i| points[i], min, max, margin)
}

fn clip_by(
    len: usize,
    at: impl Fn(usize) -> WorldPoint,
    min: WorldPoint,
    max: WorldPoint,
    margin: f64,
) -> Vec<Range<usize>> {
    let lo = WorldPoint {
        x: min.x - margin,
        y: min.y - margin,
    };
    let hi = WorldPoint {
        x: max.x + margin,
        y: max.y + margin,
    };
    let mut runs: Vec<Range<usize>> = Vec::new();
    for i in 0..len.saturating_sub(1) {
        if !segment_touches(at(i), at(i + 1), lo, hi) {
            continue;
        }
        match runs.last_mut() {
            Some(r) if r.end == i + 1 => r.end = i + 2,
            _ => runs.push(i..i + 2),
        }
    }
    runs
}

/// True when the segment `a`-`b` meets the box (slab test). A coordinate
/// that is NaN at one end rules nothing out: the other one decides alone.
fn segment_touches(a: WorldPoint, b: WorldPoint, lo: WorldPoint, hi: WorldPoint) -> bool {
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (p, d, l, h) in [(a.x, b.x - a.x, lo.x, hi.x), (a.y, b.y - a.y, lo.y, hi.y)] {
        if d == 0.0 {
            if !(l..=h).contains(&p) {
                return false;
            }
        } else {
            let (mut u, mut v) = ((l - p) / d, (h - p) / d);
            if u > v {
                std::mem::swap(&mut u, &mut v);
            }
            t0 = t0.max(u);
            t1 = t1.min(v);
            if t0 > t1 {
                return false;
            }
        }
    }
    // Neither is ever NaN: `max` and `min` pass over one.
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::geo::LonLat;
    use brumie_core::routing::{RouteOptions, RouteType, SearchScratch, route_choices};
    use brumie_core::style::{NAV_VIOLET_NIGHT, OverlayColors};
    use std::path::Path;

    fn wp(x: f64, y: f64) -> WorldPoint {
        WorldPoint { x, y }
    }

    /// 1 m in world units at the equator, roughly.
    const M: f64 = 1.0 / 40_075_000.0;

    #[test]
    fn clip_keeps_only_points_near_the_view() {
        // 20 000 points, 10 m apart: a 200 km line along x.
        let step = 10.0 * M;
        let points: Vec<_> = (0..20_000)
            .map(|i| wp(0.4 + i as f64 * step, 0.5))
            .collect();
        let mid = points[10_000].x;
        let (min, max) = (
            wp(mid - 500.0 * M, 0.5 - 500.0 * M),
            wp(mid + 500.0 * M, 0.5 + 500.0 * M),
        );
        let margin = 100.0 * M;
        let runs = clip_runs(&points, min, max, margin);
        let kept: usize = runs.iter().map(|r| r.len()).sum();
        assert!(kept > 100 && kept < 300, "kept {kept}");
        for r in &runs {
            for p in &points[r.clone()] {
                assert!(
                    p.x >= min.x - margin - step - 1e-12 && p.x <= max.x + margin + step + 1e-12,
                    "a kept point is far from the view"
                );
            }
        }
    }

    #[test]
    fn clip_keeps_a_segment_crossing_the_view() {
        let points = [wp(0.0, 0.5), wp(1.0, 0.5)];
        let runs = clip_runs(&points, wp(0.4, 0.4), wp(0.6, 0.6), 0.01);
        assert_eq!(runs, vec![0..2]);
        // Missing it entirely keeps nothing.
        let above = [wp(0.0, 0.0), wp(1.0, 0.0)];
        assert!(clip_runs(&above, wp(0.4, 0.4), wp(0.6, 0.6), 0.01).is_empty());
    }

    #[test]
    fn clip_splits_runs_that_leave_and_return() {
        // Enters the box, leaves far to the left, comes back.
        let points = [
            wp(0.5, 0.5),
            wp(0.55, 0.5),
            wp(0.9, 0.5),
            wp(0.9, 0.9),
            wp(0.5, 0.9),
            wp(0.5, 0.52),
            wp(0.5, 0.5),
        ];
        let runs = clip_runs(&points, wp(0.45, 0.45), wp(0.6, 0.6), 0.0);
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert_eq!(runs[0], 0..3);
        assert_eq!(runs[1], 4..7);
    }

    #[test]
    fn clip_of_almost_nothing() {
        let (min, max) = (wp(0.4, 0.4), wp(0.6, 0.6));
        for margin in [0.0, 0.1] {
            assert!(clip_runs(&[], min, max, margin).is_empty());
            assert!(clip_runs(&[wp(0.5, 0.5)], min, max, margin).is_empty());
        }
        // Without a margin the edge itself still counts, and nothing past it.
        let edge = [wp(0.6, 0.1), wp(0.6, 0.9)];
        assert_eq!(clip_runs(&edge, min, max, 0.0), vec![0..2]);
        let beside = [wp(0.601, 0.1), wp(0.601, 0.9)];
        assert!(clip_runs(&beside, min, max, 0.0).is_empty());
        assert_eq!(clip_runs(&beside, min, max, 0.01), vec![0..2]);
    }

    /// See [`segment_touches`]: kept rather than cut, unless the other
    /// coordinate is outside.
    #[test]
    fn nan_points_do_not_cut_a_route() {
        let (min, max) = (wp(0.4, 0.4), wp(0.6, 0.6));
        let nan = wp(f64::NAN, 0.5);
        assert_eq!(
            clip_runs(&[wp(0.5, 0.5), nan, wp(0.5, 0.5)], min, max, 0.0),
            vec![0..3]
        );
        assert!(clip_runs(&[wp(0.5, 0.9), wp(f64::NAN, 0.9)], min, max, 0.0).is_empty());
    }

    struct Fixture {
        pack: Arc<crate::LoadedPack>,
        workers: RoutingWorkers,
        route: Route,
        trip: Trip,
    }

    fn fixture() -> Fixture {
        const JAUDE: LonLat = LonLat {
            lon: 3.0822,
            lat: 45.7772,
        };
        const STATION: LonLat = LonLat {
            lon: 3.1003,
            lat: 45.7787,
        };
        let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let key = (
            0,
            crate::read_public_key(&testdata.join("dev.pub")).unwrap(),
        );
        let pack = Arc::new(
            crate::load_pack(&testdata.join("clermont.brumiepack"), &[key]).expect("loads"),
        );
        let workers = RoutingWorkers::spawn(pack.clone(), Arc::new(|| {}));
        let options = RouteOptions::ALLOW_ALL;
        let cards = {
            let src = pack.routing().expect("routing");
            route_choices(&src, JAUDE, STATION, options, &mut SearchScratch::new())
                .expect("choices")
        };
        Fixture {
            pack,
            workers,
            route: cards[0].route.clone(),
            trip: Trip {
                destination: STATION,
                route_type: RouteType::Fastest,
                options,
            },
        }
    }

    fn fix_at(pos: LonLat, time_ms: u64) -> Fix {
        Fix {
            pos,
            speed_mps: 10.0,
            bearing_deg: 90.0,
            accuracy_m: 5.0,
            time_ms,
        }
    }

    /// A follow-style camera: 400 x 600 px, zoom 18, on `center`.
    fn camera_on(center: WorldPoint) -> Camera {
        Camera {
            center,
            zoom: 18.0,
            width: 400,
            height: 600,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        }
    }

    #[test]
    fn frame_matches_the_unclipped_overlay_on_screen() {
        let f = fixture();
        let _ = &f.pack;
        let shape: Vec<WorldPoint> = f.route.shape.iter().map(|&p| project(p)).collect();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        let start = f.route.shape[f.route.shape.len() / 2];
        let fix = fix_at(start, 1000);
        view.on_fix(&fix, &f.workers);
        let camera = camera_on(project(start));
        let (overlay, input) = view.frame(1000, &camera, false, true);
        let puck = overlay.puck.expect("a puck").pos;
        assert!(input.is_some());
        let mut kept = 0;
        for line in &overlay.lines {
            for p in &line.points {
                kept += 1;
                assert!(
                    *p == puck || shape.contains(p),
                    "an overlay point is not a route point"
                );
            }
        }
        assert!(
            kept < shape.len(),
            "the route is clipped: {kept} of {} points",
            shape.len()
        );
        // Every route segment that touches the view itself is drawn.
        let (min, max) = bounds(&camera.footprint());
        let pose_segment = view.pose(1000).expect("pose").segment as usize;
        let drawn = |a: WorldPoint, b: WorldPoint| {
            overlay
                .lines
                .iter()
                .any(|l| l.points.windows(2).any(|w| w[0] == a && w[1] == b))
        };
        let mut touching = 0;
        for (i, w) in shape.windows(2).enumerate() {
            if i == pose_segment || !segment_touches(w[0], w[1], min, max) {
                continue;
            }
            touching += 1;
            assert!(
                drawn(w[0], w[1]),
                "segment {i} touches the view but is missing"
            );
        }
        assert!(touching > 0, "the view shows route");
        // The puck's own segment is split at the puck.
        let a = shape[pose_segment];
        let b = shape[pose_segment + 1];
        assert!(drawn(a, puck) && drawn(puck, b));
        // Colors: trail without casing, route ahead with it; the pin at the end.
        let trail = &overlay.lines[0];
        assert!(trail.color == OverlayColors::DAY.trail && trail.casing.is_none());
        assert_eq!(trail.width_px, TRAIL_WIDTH_PX);
        assert!(!trail.avoid_labels);
        let ahead = overlay.lines.last().unwrap();
        assert!(ahead.color == OverlayColors::DAY.route && ahead.avoid_labels);
        assert_eq!(ahead.width_px, ROUTE_WIDTH_PX);
        assert_eq!(ahead.casing.map(|c| c.width_px), Some(ROUTE_CASING_PX));
        assert_eq!(overlay.pin, shape.last().copied());
        // Night: violet fill of the puck and the route.
        let (night, _) = view.frame(1000, &camera, true, true);
        assert!(night.nav_color == NAV_VIOLET_NIGHT);
        assert!(night.lines.last().unwrap().color == OverlayColors::NIGHT.route);
        assert_eq!(
            night.lines.last().unwrap().casing.map(|c| c.color),
            Some(OverlayColors::NIGHT.route_casing)
        );
        assert!(overlay.nav_color == OverlayColors::DAY.route);
        // A stopped car gives the follow camera speed 0.
        let (_, moving) = view.frame(1000, &camera, false, true);
        let (_, stopped) = view.frame(1000, &camera, false, false);
        assert_eq!(moving.unwrap().speed_mps, 10.0);
        assert_eq!(stopped.unwrap().speed_mps, 0.0);
        view.stop(&f.workers);
    }

    #[test]
    fn frame_debug_hides_positions() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        let at = f.route.shape[3];
        view.on_fix(&fix_at(at, 1000), &f.workers);
        let camera = camera_on(project(at));
        let (overlay, input) = view.frame(1000, &camera, false, true);
        let text = format!("{overlay:?}{view:?}{input:?}");
        let mut checked = 0;
        for p in &f.route.shape {
            let w = project(*p);
            for n in [p.lon, p.lat, w.x, w.y] {
                let digits = format!("{n}");
                assert!(!text.contains(&digits), "a coordinate is printed");
                checked += 1;
            }
        }
        let puck = overlay.puck.unwrap().pos;
        for n in [puck.x, puck.y] {
            assert!(!text.contains(&format!("{n}")));
        }
        assert!(checked > 20 && !overlay.lines.is_empty());
        view.stop(&f.workers);
    }

    /// Draws frames every 16 ms from `from` until `settling` is false (at
    /// most `max_ms`); returns the clock of that frame, or `None`.
    fn frames_until_settled(view: &mut DriveView, from: u64, max_ms: u64) -> Option<u64> {
        let mut t = from;
        loop {
            view.pose(t);
            if !view.settling(t) {
                return Some(t);
            }
            if t >= from + max_ms {
                return None;
            }
            t += 16;
        }
    }

    #[test]
    fn settling_follows_the_fixes() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        assert!(!view.settling(0), "nothing moves before the first fix");
        assert!(view.last_speed_mps().is_none());
        view.on_fix(&fix_at(f.route.shape[0], 5000), &f.workers);
        assert!(view.settling(5000));
        view.pose(5000);
        assert!(view.settling(6000), "extrapolating");
        assert!(frames_until_settled(&mut view, 5016, 60_000).is_some());
        assert_eq!(view.last_speed_mps(), Some(10.0));
        assert_eq!(view.route().shape.len(), f.route.shape.len());
        assert!(view.trip().options == f.trip.options);
        view.stop(&f.workers);
    }

    /// A lone fix at speed 0 settles at once; the next fix is drawn.
    #[test]
    fn one_still_fix_settles_within_three_seconds() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        let here = f.route.shape[10];
        let still = |t| Fix {
            speed_mps: 0.0,
            ..fix_at(here, t)
        };
        view.on_fix(&still(1000), &f.workers);
        assert!(view.settling(1000), "a new fix is drawn at least once");
        let done = frames_until_settled(&mut view, 1000, 3000).expect("settles in 3 s");
        assert!(done < 4000);
        // A new fix after that, even at the same spot, is drawn again.
        view.on_fix(&still(30_000), &f.workers);
        assert!(view.settling(30_000));
        assert!(frames_until_settled(&mut view, 30_000, 3000).is_some());
        view.stop(&f.workers);
    }

    /// A car at a light with a jittering GPS: the puck holds still and the
    /// map does not keep drawing.
    #[test]
    fn jittering_standstill_fixes_do_not_keep_settling() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        let here = f.route.shape[10];
        let k = here.lat.to_radians().cos();
        let mut seed = 12345u64;
        let mut jitter = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as f64 / (1u64 << 31) as f64 * 2.0 - 1.0) * 3.0
        };
        let mut first = None;
        let mut last = None;
        for sec in 0..60u64 {
            let t = 1000 + sec * 1000;
            let pos = LonLat {
                lon: here.lon + jitter() / (111_195.0 * k),
                lat: here.lat + jitter() / 111_195.0,
            };
            let fix = Fix {
                speed_mps: 0.0,
                ..fix_at(pos, t)
            };
            view.on_fix(&fix, &f.workers);
            assert!(view.settling(t));
            let done = frames_until_settled(&mut view, t, 3000);
            assert!(done.is_some(), "still drawing 3 s after the fix at {sec} s");
            let p = view.pose(t + 3000).expect("pose").pos;
            first.get_or_insert(p);
            last = Some(p);
        }
        let (a, b) = (first.unwrap(), last.unwrap());
        let moved = ((a.lon - b.lon) * k).hypot(a.lat - b.lat) * 111_195.0;
        assert!(moved < 0.5, "the puck moved {moved:.2} m while standing");
        view.stop(&f.workers);
    }

    /// `d` metres along `shape`.
    fn along(shape: &[LonLat], d: f64) -> LonLat {
        let mut left = d;
        for w in shape.windows(2) {
            let k = w[0].lat.to_radians().cos();
            let (dx, dy) = ((w[1].lon - w[0].lon) * k, w[1].lat - w[0].lat);
            let len = dx.hypot(dy) * 111_195.0;
            if left <= len && len > 0.0 {
                let t = left / len;
                return LonLat {
                    lon: w[0].lon + (w[1].lon - w[0].lon) * t,
                    lat: w[0].lat + (w[1].lat - w[0].lat) * t,
                };
            }
            left -= len;
        }
        panic!("past the route's end");
    }

    /// Where the route has a turn after at least 80 m without one, in metres
    /// from its start.
    fn turn_after_a_straight(route: &Route) -> f64 {
        let mut at = 0.0;
        for m in &route.maneuvers {
            if m.distance_to_next_m >= 80.0 {
                return at + m.distance_to_next_m;
            }
            at += m.distance_to_next_m;
        }
        panic!("no such turn");
    }

    #[test]
    fn jitter_at_a_light_leaves_the_zoom_alone() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        let light = turn_after_a_straight(&f.route) - 55.0;
        let camera = camera_on(project(along(&f.route.shape, light)));
        let mut seed = 12345u64;
        let mut first = None;
        for sec in 0..60u64 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let jitter = ((seed >> 33) as f64 / (1u64 << 31) as f64 * 2.0 - 1.0) * 5.0;
            let t = 1000 + sec * 1000;
            let fix = Fix {
                speed_mps: 0.0,
                ..fix_at(along(&f.route.shape, light + jitter), t)
            };
            view.on_fix(&fix, &f.workers);
            let (_, input) = view.frame(t, &camera, false, true);
            let turn_m = input.expect("a puck").distance_to_maneuver_m;
            assert!((turn_m - 55.0).abs() < 7.0, "{turn_m:.1} m to the turn");
            let first = *first.get_or_insert(turn_m);
            assert_eq!(turn_m, first, "the zoom moves at {sec} s");
            let done = frames_until_settled(&mut view, t + 16, 984);
            assert!(done.is_some(), "still drawing 1 s after the fix at {sec} s");
        }
        view.stop(&f.workers);
    }

    #[test]
    fn creeping_car_still_updates_the_distance() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        let start = turn_after_a_straight(&f.route) - 55.0;
        let camera = camera_on(project(along(&f.route.shape, start)));
        let mut distance = |s: u64| {
            let t = 1000 + s * 1000;
            let fix = Fix {
                speed_mps: 0.4,
                ..fix_at(along(&f.route.shape, start + 0.4 * s as f64), t)
            };
            view.on_fix(&fix, &f.workers);
            let (_, input) = view.frame(t, &camera, false, true);
            input.expect("a puck").distance_to_maneuver_m
        };
        let first = distance(0);
        // 12 m in 30 s.
        let last = (1..=30).map(&mut distance).last().unwrap();
        let crept = first - last;
        assert!((10.0..=12.5).contains(&crept), "{crept:.1} m closer");
        view.stop(&f.workers);
    }

    /// The first standstill fix after a moving one is fed to the glide, so
    /// the puck stops at the stop instead of at the extrapolated position.
    #[test]
    fn a_stop_after_a_moving_fix_leaves_the_puck_at_the_stop() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        let stop = f.route.shape[10];
        view.on_fix(&fix_at(stop, 1000), &f.workers);
        view.pose(1000);
        // The car braked and stood still where the last fix said; the glide
        // would otherwise carry the puck 15 m on.
        let still = Fix {
            speed_mps: 0.0,
            ..fix_at(stop, 1100)
        };
        view.on_fix(&still, &f.workers);
        let done = frames_until_settled(&mut view, 1100, 60_000).expect("settles");
        let pose = view.pose(done + 10_000).expect("pose");
        let k = stop.lat.to_radians().cos();
        let off = ((pose.pos.lon - stop.lon) * k).hypot(pose.pos.lat - stop.lat) * 111_195.0;
        assert!(off < 1.0, "the puck rests {off:.1} m from the stop");
        view.stop(&f.workers);
    }

    /// Once `settling` is false the glide has nothing left to move.
    #[test]
    fn the_puck_does_not_move_once_settled() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        // Uneven steps along the route, one fix per second, so the glide
        // carries a position error at the end.
        let mut t = 0;
        for k in (2..40).step_by(5) {
            t += 1000;
            view.on_fix(&fix_at(f.route.shape[k], t), &f.workers);
            view.pose(t);
        }
        let mut end = t;
        while view.settling(end) {
            end += 50;
            view.pose(end);
            assert!(end < t + 60_000, "never settles");
        }
        let a = view.pose(end).expect("pose").along_m;
        let b = view.pose(end + 30_000).expect("pose").along_m;
        assert!((b - a).abs() < 0.1, "moved {:.3} m after settling", b - a);
        assert!(a > 5.0, "the puck went somewhere");
        view.stop(&f.workers);
    }

    /// A new route keeps the next frame settling.
    #[test]
    fn a_route_switch_keeps_the_next_frame_settling() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        view.on_fix(&fix_at(f.route.shape[3], 1000), &f.workers);
        assert!(frames_until_settled(&mut view, 1000, 60_000).is_some());
        let later = 1_000_000;
        view.pose(later);
        view.pose(later + 16);
        assert!(!view.settling(later + 16));
        view.state.generation += 1;
        view.sync_glide();
        assert!(
            view.settling(later + 16),
            "the blend has not been drawn yet"
        );
        view.pose(later + 32);
        assert!(frames_until_settled(&mut view, later + 48, 60_000).is_some());
        view.stop(&f.workers);
    }
}
