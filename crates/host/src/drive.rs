// SPDX-License-Identifier: GPL-3.0-or-later
//! One trip as the map shows it: the [`NavDriver`], the puck's smoothing and
//! the route overlay, shared by the desktop viewer and the phone.
//!
//! The overlay holds only the route points near the camera's view (see
//! [`clip_runs`]), so a long route costs the same per frame as a short one.
//! Nothing here prints a position (project rule 1): [`DriveView`]'s `Debug`
//! hides everything.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use brumie_core::geo::{LonLat, WorldPoint, project};
use brumie_core::nav::{
    Fix, GLIDE_CORRECT_TAU_S, GLIDE_EXTRAPOLATE_MAX_S, Glide, NavState, PuckPose, Trip,
};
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
const CLIP_MARGIN: f64 = 0.25;
/// After the last fix that could move the puck, the glide extrapolates for
/// `GLIDE_EXTRAPOLATE_MAX_S`, then its along-route error decays with
/// `GLIDE_CORRECT_TAU_S` (the slowest constant; the blend one is shorter).
/// This many taus leave under 0.3 % of the error (5 cm of a 20 m one).
const SETTLE_TAUS: f64 = 6.0;
/// A fix at less than this speed (m/s) does not move the glide.
const STILL_SPEED_MPS: f32 = 0.1;
/// A match this much (m) from the previous one counts as movement.
const STILL_ALONG_M: f64 = 0.1;
/// An off-route fix this much (degrees, about 0.1 m) from the previous one
/// counts as movement.
const STILL_DEG: f64 = 1e-6;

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
    /// The clock time of the last fix that could move the puck.
    moved_at_ms: Option<u64>,
    /// The route changed and no frame has been drawn since: the next frame
    /// starts a blend, so it counts as settling.
    blend_pending: bool,
    /// The previous fix's match (along the route) and position, to tell a
    /// car standing still from one that moves.
    last_input: Option<(Option<f64>, LonLat)>,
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
            moved_at_ms: None,
            blend_pending: false,
            last_input: None,
        }
    }

    /// Matches `fix` and moves the puck's smoothing to it.
    pub fn on_fix(&mut self, fix: &Fix, workers: &RoutingWorkers) -> NavState {
        self.last_fix = Some(*fix);
        self.state = self.driver.update(fix, workers);
        self.sync_glide();
        self.glide.on_fix(&self.state, fix);
        let along = self.state.matched.map(|m| m.along_m);
        let moved = fix.speed_mps > STILL_SPEED_MPS
            || match (self.last_input, along) {
                (None, _) => true,
                (Some((Some(a), _)), Some(b)) => (a - b).abs() > STILL_ALONG_M,
                (Some((None, p)), None) => {
                    (p.lon - fix.pos.lon).abs() > STILL_DEG
                        || (p.lat - fix.pos.lat).abs() > STILL_DEG
                }
                _ => true,
            };
        self.last_input = Some((along, fix.pos));
        if moved {
            self.touch(fix.time_ms);
        }
        self.state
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

    /// True while the glide can still move the puck at `now_ms`: within the
    /// bound after the last fix that could move it (a car standing still
    /// gives fixes that do not renew it), or on the first frame after a route
    /// switch. False before the first fix. The next moving fix makes it true
    /// again.
    pub fn settling(&self, now_ms: u64) -> bool {
        let bound_ms =
            ((GLIDE_EXTRAPOLATE_MAX_S + SETTLE_TAUS * GLIDE_CORRECT_TAU_S) * 1000.0) as u64;
        self.blend_pending || self.moved_at_ms.is_some_and(|t| now_ms < t + bound_ms)
    }

    fn touch(&mut self, ms: u64) {
        self.moved_at_ms = Some(self.moved_at_ms.map_or(ms, |t| t.max(ms)));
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
        self.blend_pending = true;
        if let Some(fix) = self.last_fix {
            self.glide.on_fix(&self.state, &fix);
        }
    }

    /// Where the puck is drawn at `now_ms` (the clock of the fixes); `None`
    /// before the first fix.
    pub fn pose(&mut self, now_ms: u64) -> Option<PuckPose> {
        let pose = self.glide.at(now_ms);
        if std::mem::take(&mut self.blend_pending) {
            self.touch(now_ms);
        }
        self.shown = pose.map(|p| (p, now_ms));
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
            distance_to_maneuver_m: if self.state.maneuver.is_some() {
                self.state.distance_to_maneuver_m
            } else {
                f64::INFINITY
            },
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
fn bounds(quad: &[WorldPoint; 4]) -> (WorldPoint, WorldPoint) {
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

/// True when the segment `a`-`b` meets the box (slab test). A NaN point
/// never touches.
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
    !(t0.is_nan() || t1.is_nan())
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

    #[test]
    fn settling_follows_the_fixes() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        assert!(!view.settling(0), "nothing moves before the first fix");
        assert!(view.last_speed_mps().is_none());
        view.on_fix(&fix_at(f.route.shape[0], 5000), &f.workers);
        assert!(view.settling(5000));
        assert!(view.settling(6000), "extrapolating");
        assert!(!view.settling(60_000), "settled long after the last fix");
        assert_eq!(view.last_speed_mps(), Some(10.0));
        assert_eq!(view.route().shape.len(), f.route.shape.len());
        assert!(view.trip().options == f.trip.options);
        view.stop(&f.workers);
    }

    /// Fixes of a car standing still do not keep the map drawing.
    #[test]
    fn a_still_car_stops_settling_and_a_moving_fix_restarts_it() {
        let f = fixture();
        let mut view = DriveView::start(f.route.clone(), f.trip, &f.workers);
        let here = f.route.shape[10];
        let still = |t| Fix {
            speed_mps: 0.0,
            ..fix_at(here, t)
        };
        view.on_fix(&still(0), &f.workers);
        // One fix per second for two minutes, never moving.
        for t in 1..=120u64 {
            view.on_fix(&still(t * 1000), &f.workers);
        }
        assert!(!view.settling(120_000), "still fixes keep it settling");
        assert!(!view.settling(130_000));
        // It moves again.
        let next = f.route.shape[14];
        view.on_fix(&fix_at(next, 121_000), &f.workers);
        assert!(view.settling(121_000));
        assert!(view.settling(122_000));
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
        view.pose(1000);
        assert!(!view.settling(1_000_000));
        view.state.generation += 1;
        view.sync_glide();
        assert!(view.settling(1_000_000), "the blend has not been drawn yet");
        view.pose(1_000_000);
        assert!(view.settling(1_000_000));
        assert!(!view.settling(1_100_000));
        view.stop(&f.workers);
    }
}
