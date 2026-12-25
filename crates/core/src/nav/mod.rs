// SPDX-License-Identifier: GPL-3.0-or-later
//! Drive following: matches GPS fixes to a route and reports progress.
//!
//! A [`NavSession`] is single-threaded and keeps only the last match and a
//! few counters, never a list of fixes.
//!
//! # Matching
//!
//! Only the part of the route from 30 m behind the last match to
//! `300 m + 2 × speed × seconds since the last match` ahead of it (at most
//! 5 km ahead; an unknown speed counts as 30 m/s) is searched. The first fix
//! searches the first 5 km of the route. Within it, the match is the nearest point, a
//! segment pointing more than 90 degrees away from a known heading (speed at
//! least [`HEADING_MIN_SPEED_MPS`]) counting 30 m farther.
//!
//! A fix is **held** (state unchanged) when its position is not finite or
//! out of range, its accuracy is not finite, its accuracy is negative or over [`HOLD_ACCURACY_M`], or its time
//! is earlier than the last fix's.
//!
//! # Arrival
//!
//! Arrival is terminal: within [`ARRIVE_M`] of the end with the fix within
//! `max(`[`OFF_ROUTE_MIN_M`]`, accuracy)` of the route, or matched at the
//! very end with the fix within [`ARRIVE_PAST_M`] of the end point.
use core::fmt;

use crate::geo::LonLat;
use crate::routing::{Route, RouteOptions, RouteType};

mod line;

use line::RouteLine;

/// Fixes with a worse reported accuracy (metres) are held.
pub const HOLD_ACCURACY_M: f32 = 50.0;
/// Below this speed (10 km/h) a fix's bearing is not trusted.
pub const HEADING_MIN_SPEED_MPS: f32 = 2.78;
/// Arrived when this close (metres along the route) to the end.
pub const ARRIVE_M: f64 = 30.0;
/// Arrived when matched at the end and this close to the end point.
pub const ARRIVE_PAST_M: f64 = 100.0;
/// A fix farther than this (or than its accuracy, when larger) from the
/// route is away from it.
pub const OFF_ROUTE_MIN_M: f64 = 40.0;

/// How far behind the last match the window starts.
const WINDOW_BACK_M: f64 = 30.0;
/// How far ahead of the last match the window reaches, before the speed
/// term.
const WINDOW_AHEAD_M: f64 = 300.0;
/// Upper bound of the window ahead of the last match.
const WINDOW_MAX_AHEAD_M: f64 = 5000.0;
/// Speed assumed for the window when the fix gives none.
const UNKNOWN_SPEED_MPS: f64 = 30.0;

/// A GPS fix. A speed or bearing that is NaN is unknown. `time_ms` is
/// monotonic (not wall-clock time).
#[derive(Clone, Copy, PartialEq)]
pub struct Fix {
    pub pos: LonLat,
    pub speed_mps: f32,
    /// Degrees clockwise from north.
    pub bearing_deg: f32,
    pub accuracy_m: f32,
    pub time_ms: u64,
}

impl fmt::Debug for Fix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fix")
            .field("pos", &format_args!("<hidden>"))
            .field("speed_mps", &self.speed_mps)
            .field("bearing_deg", &self.bearing_deg)
            .field("accuracy_m", &self.accuracy_m)
            .field("time_ms", &self.time_ms)
            .finish()
    }
}

/// What the route was asked for, to route again from elsewhere.
#[derive(Clone, Copy, PartialEq)]
pub struct Trip {
    pub destination: LonLat,
    pub route_type: RouteType,
    pub options: RouteOptions,
}

impl fmt::Debug for Trip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Trip")
            .field("destination", &format_args!("<hidden>"))
            .field("route_type", &self.route_type)
            .field("options", &self.options)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavStatus {
    OnRoute,
    OffRoute,
    Rerouting,
    Arrived,
}

/// The car's position matched on the route.
#[derive(Clone, Copy, PartialEq)]
pub struct MatchedPos {
    pub pos: LonLat,
    /// Index of the matched segment's first point in the route's shape.
    pub shape_index: u32,
    /// Metres from the route's start.
    pub along_m: f64,
}

impl fmt::Debug for MatchedPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MatchedPos")
            .field("pos", &format_args!("<hidden>"))
            .field("shape_index", &self.shape_index)
            .field("along_m", &self.along_m)
            .finish()
    }
}

/// What the driver is shown. No field is ever NaN.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavState {
    pub status: NavStatus,
    /// The last good match; `None` before the first.
    pub matched: Option<MatchedPos>,
    /// Index in [`NavSession::route`]'s maneuvers of the next maneuver.
    pub maneuver: Option<u32>,
    pub distance_to_maneuver_m: f64,
    /// 0 = unknown.
    pub speed_limit_kmh: u8,
    pub remaining_m: f64,
    /// The route's duration scaled by the share of its length left.
    pub remaining_s: f64,
    /// +1 on every route switch.
    pub generation: u32,
    pub ready_routes: u8,
}

/// Follows one drive along a route.
pub struct NavSession {
    route: Route,
    trip: Trip,
    line: RouteLine,
    generation: u32,
    state: NavState,
    /// Time of the last fix that was not held.
    last_fix_ms: Option<u64>,
    /// Time of the last match.
    last_match_ms: u64,
}

impl NavSession {
    pub fn new(route: Route, trip: Trip) -> Self {
        let line = RouteLine::new(&route.shape);
        let mut s = Self {
            route,
            trip,
            line,
            generation: 0,
            state: NavState {
                status: NavStatus::OnRoute,
                matched: None,
                maneuver: None,
                distance_to_maneuver_m: 0.0,
                speed_limit_kmh: 0,
                remaining_m: 0.0,
                remaining_s: 0.0,
                generation: 0,
                ready_routes: 0,
            },
            last_fix_ms: None,
            last_match_ms: 0,
        };
        s.set_progress(0.0, 0);
        s
    }

    /// Matches `fix` and returns the new state. Allocates nothing.
    pub fn update(&mut self, fix: &Fix) -> NavState {
        if self.state.status == NavStatus::Arrived || held(fix, self.last_fix_ms) {
            return self.state;
        }
        self.last_fix_ms = Some(fix.time_ms);
        let speed = if fix.speed_mps.is_finite() {
            f64::from(fix.speed_mps.max(0.0))
        } else {
            UNKNOWN_SPEED_MPS
        };
        let heading = (fix.speed_mps >= HEADING_MIN_SPEED_MPS && fix.bearing_deg.is_finite())
            .then_some(fix.bearing_deg);
        let (from_m, to_m) = match self.state.matched {
            None => (0.0, WINDOW_MAX_AHEAD_M),
            Some(m) => {
                let dt_s = fix.time_ms.saturating_sub(self.last_match_ms) as f64 / 1000.0;
                let ahead = (WINDOW_AHEAD_M + 2.0 * speed * dt_s).min(WINDOW_MAX_AHEAD_M);
                (m.along_m - WINDOW_BACK_M, m.along_m + ahead)
            }
        };
        let Some(p) = self.line.project(fix.pos, from_m, to_m, heading) else {
            return self.state;
        };
        self.last_match_ms = fix.time_ms;
        self.state.matched = Some(MatchedPos {
            pos: p.point,
            shape_index: p.segment,
            along_m: p.along_m,
        });
        self.set_progress(p.along_m, p.segment);
        let at_end = p.along_m >= self.line.length_m();
        let near = p.distance_m <= OFF_ROUTE_MIN_M.max(f64::from(fix.accuracy_m));
        if (near && self.state.remaining_m <= ARRIVE_M) || (at_end && p.distance_m <= ARRIVE_PAST_M)
        {
            self.state.status = NavStatus::Arrived;
        }
        self.state
    }

    pub fn state(&self) -> NavState {
        self.state
    }

    pub fn route(&self) -> &Route {
        &self.route
    }

    pub fn trip(&self) -> &Trip {
        &self.trip
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Next maneuver, speed limit and what is left, from a match `along_m`
    /// metres along the line on the segment starting at `shape_index`.
    fn set_progress(&mut self, along_m: f64, shape_index: u32) {
        let line = &self.line;
        let ms = &self.route.maneuvers;
        // Maneuvers are in route order, so their alongs never decrease.
        let next = ms.partition_point(|m| line.along_of_index(m.shape_index) <= along_m);
        let next = if next < ms.len() {
            Some(next)
        } else {
            ms.len().checked_sub(1)
        };
        let st = &mut self.state;
        st.maneuver = next.map(|i| u32::try_from(i).unwrap_or(u32::MAX));
        st.distance_to_maneuver_m = next.map_or(0.0, |i| {
            (line.along_of_index(ms[i].shape_index) - along_m).max(0.0)
        });
        let spans = &self.route.speed_limits;
        let span = spans.partition_point(|s| s.from_shape_index <= shape_index);
        st.speed_limit_kmh = span.checked_sub(1).map_or(0, |i| spans[i].limit_kmh);
        let length = line.length_m();
        st.remaining_m = (length - along_m).max(0.0);
        let duration = self.route.duration_s;
        st.remaining_s = if length > 0.0 && duration.is_finite() && duration > 0.0 {
            duration * st.remaining_m / length
        } else {
            0.0
        };
        st.generation = self.generation;
    }
}

/// Whether `fix` is held: a position or accuracy that is not usable, or a
/// time before the last fix's.
fn held(fix: &Fix, last_fix_ms: Option<u64>) -> bool {
    let a = fix.accuracy_m;
    // `abs` of NaN is NaN, which fails both comparisons.
    !(fix.pos.lon.abs() <= 180.0 && fix.pos.lat.abs() <= 90.0)
        || !a.is_finite()
        || a < 0.0
        || a > HOLD_ACCURACY_M
        || last_fix_ms.is_some_and(|t| fix.time_ms < t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::LonLat;
    use crate::routing::testgraph::{TestGraph, offset};
    use crate::routing::{
        Graph, ManeuverKind, Route, RouteOptions, RouteRequest, RouteType, RoutingSection,
        SearchScratch, route, route_from_edge,
    };
    use alloc::vec::Vec;

    fn at(east_m: f64, north_m: f64) -> LonLat {
        offset(
            LonLat {
                lon: 2.1,
                lat: 48.1,
            },
            east_m,
            north_m,
        )
    }

    fn trip(destination: LonLat) -> Trip {
        Trip {
            destination,
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        }
    }

    /// An L: 1 km east (limit 50), a right turn, 500 m south (limit 30). A
    /// 100 m stub carries on east at the turn, so the turn is a maneuver.
    fn l_route() -> Route {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(1000.0, 0.0));
        let c = t.node_at(at(1000.0, -500.0));
        let d = t.node_at(at(1100.0, 0.0));
        let ab = t.way(a, b);
        t.edge_mut(ab).speed_limit_kmh = [50, 50];
        let bc = t.way(b, c);
        t.edge_mut(bc).speed_limit_kmh = [30, 30];
        t.way(b, d);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let req = RouteRequest {
            origin: at(0.0, 3.0),
            destination: at(1003.0, -500.0),
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        };
        let r = route(&sec, &req, &mut SearchScratch::new()).expect("a route");
        let kinds: Vec<ManeuverKind> = r.maneuvers.iter().map(|m| m.kind).collect();
        assert_eq!(
            kinds,
            [
                ManeuverKind::Depart,
                ManeuverKind::Right,
                ManeuverKind::Arrive
            ]
        );
        r
    }

    fn l_session() -> NavSession {
        NavSession::new(l_route(), trip(at(1000.0, -500.0)))
    }

    /// The point `along_m` metres along the route's shape and the bearing of
    /// the segment there; past the end, carries on along the last segment.
    fn along_route(r: &Route, along_m: f64) -> (LonLat, f32) {
        const M_PER_DEG: f64 = 111_194.93;
        let mut left = along_m;
        let n = r.shape.len();
        for i in 0..n - 1 {
            let (a, b) = (r.shape[i], r.shape[i + 1]);
            let k = libm::cos(((a.lat + b.lat) / 2.0).to_radians());
            let (dx, dy) = ((b.lon - a.lon) * k * M_PER_DEG, (b.lat - a.lat) * M_PER_DEG);
            let len = libm::hypot(dx, dy);
            if left <= len || i == n - 2 {
                let f = if len > 0.0 { left / len } else { 0.0 };
                let bearing = libm::atan2(dx, dy).to_degrees() as f32;
                return (offset(a, dx * f, dy * f), bearing);
            }
            left -= len;
        }
        unreachable!("a route has two points at least")
    }

    /// A fix `along_m` along the route, `side_offset_m` to the right of it,
    /// at `speed` m/s, heading `heading` (the route's own bearing there when
    /// `None`), at `t` seconds. Accuracy 5 m.
    fn fix_on(
        r: &Route,
        along_m: f64,
        side_offset_m: f64,
        speed: f32,
        heading: Option<f32>,
        t: f64,
    ) -> Fix {
        let (p, bearing) = along_route(r, along_m);
        let right = f64::from(bearing + 90.0).to_radians();
        let pos = offset(
            p,
            libm::sin(right) * side_offset_m,
            libm::cos(right) * side_offset_m,
        );
        Fix {
            pos,
            speed_mps: speed,
            bearing_deg: heading.unwrap_or(bearing),
            accuracy_m: 5.0,
            time_ms: (t * 1000.0) as u64,
        }
    }

    /// Drives `alongs` at `speed`, the time following the distance.
    fn drive(s: &mut NavSession, alongs: &[f64], speed: f32) -> NavState {
        let mut last = s.state();
        for &a in alongs {
            let f = fix_on(s.route(), a, 3.0, speed, None, a / f64::from(speed));
            last = s.update(&f);
        }
        last
    }

    fn along_of(st: &NavState) -> f64 {
        st.matched.expect("a match").along_m
    }

    fn no_nan(st: &NavState) -> bool {
        let m = st
            .matched
            .map_or(0.0, |m| m.along_m + m.pos.lon + m.pos.lat);
        !(st.distance_to_maneuver_m.is_nan()
            || st.remaining_m.is_nan()
            || st.remaining_s.is_nan()
            || m.is_nan())
    }

    #[test]
    fn follows_progress() {
        let mut s = l_session();
        let mut prev_remaining = f64::INFINITY;
        for i in 0..10 {
            let along = 100.0 * f64::from(i);
            let f = fix_on(s.route(), along, 3.0, 14.0, None, along / 14.0);
            let st = s.update(&f);
            assert_eq!(st.status, NavStatus::OnRoute, "at {along} m");
            let got = along_of(&st);
            assert!((got - along).abs() < 5.0, "at {along} m: along {got}");
            assert_eq!(st.maneuver, Some(1), "at {along} m");
            assert!(
                (st.distance_to_maneuver_m - (1000.0 - along)).abs() < 5.0,
                "at {along} m: {} to the turn",
                st.distance_to_maneuver_m
            );
            assert!(
                st.remaining_m < prev_remaining,
                "at {along} m: remaining {}",
                st.remaining_m
            );
            assert!(st.remaining_s > 0.0 && st.remaining_s.is_finite());
            prev_remaining = st.remaining_m;
        }
        assert_eq!(s.generation(), 0);
        assert_eq!(s.state().ready_routes, 0);
    }

    #[test]
    fn next_maneuver_advances_after_turn() {
        let mut s = l_session();
        let st = drive(
            &mut s,
            &[0.0, 200.0, 400.0, 600.0, 800.0, 950.0, 1050.0],
            14.0,
        );
        assert_eq!(st.status, NavStatus::OnRoute);
        assert!((along_of(&st) - 1050.0).abs() < 5.0, "{}", along_of(&st));
        let m = st.maneuver.expect("a next maneuver") as usize;
        assert_eq!(s.route().maneuvers[m].kind, ManeuverKind::Arrive);
        assert!(
            (st.distance_to_maneuver_m - 450.0).abs() < 5.0,
            "{} to arrive",
            st.distance_to_maneuver_m
        );
    }

    #[test]
    fn speed_limit_follows_spans() {
        let mut s = l_session();
        let st = drive(&mut s, &[0.0, 300.0, 600.0, 900.0], 14.0);
        assert_eq!(st.speed_limit_kmh, 50);
        let st = drive(&mut s, &[1100.0], 14.0);
        assert_eq!(st.speed_limit_kmh, 30);
    }

    #[test]
    fn arrives_near_destination() {
        let mut s = l_session();
        let st = drive(&mut s, &[0.0, 300.0, 600.0, 900.0, 1200.0, 1400.0], 14.0);
        assert_eq!(st.status, NavStatus::OnRoute, "100 m before the end");
        let st = drive(&mut s, &[1480.0], 14.0);
        assert_eq!(st.status, NavStatus::Arrived);
        // A later fix 300 m away keeps Arrived.
        let f = fix_on(s.route(), 1480.0, 300.0, 14.0, None, 200.0);
        assert_eq!(s.update(&f).status, NavStatus::Arrived);
        assert_eq!(s.state().status, NavStatus::Arrived);
    }

    #[test]
    fn far_fixes_near_the_end_do_not_arrive() {
        let mut s = l_session();
        drive(&mut s, &[0.0, 300.0, 600.0, 900.0, 1200.0, 1400.0], 14.0);
        // 300 m to the side of the last 30 m, then of the end itself.
        for (i, along) in [1480.0, 1490.0, 1500.0].into_iter().enumerate() {
            let t = 1400.0 / 14.0 + 10.0 * (i as f64 + 1.0);
            let f = fix_on(s.route(), along, 300.0, 14.0, None, t);
            let st = s.update(&f);
            assert_eq!(st.status, NavStatus::OnRoute, "300 m off at {along} m");
        }
        // Back on the route at the end: arrives.
        let f = fix_on(s.route(), 1490.0, 3.0, 14.0, None, 200.0);
        assert_eq!(s.update(&f).status, NavStatus::Arrived);
    }

    #[test]
    fn arrives_when_driving_past() {
        let mut s = l_session();
        let alongs = [0.0, 300.0, 600.0, 900.0, 1200.0, 1455.0];
        let st = drive(&mut s, &alongs, 20.0);
        assert_eq!(st.status, NavStatus::OnRoute, "45 m before the end");
        let f = fix_on(s.route(), 1525.0, 0.0, 20.0, None, 1525.0 / 20.0);
        assert_eq!(s.update(&f).status, NavStatus::Arrived, "25 m past it");
    }

    #[test]
    fn resumes_after_gap() {
        let mut s = l_session();
        let st = drive(&mut s, &[0.0, 100.0, 200.0, 300.0], 25.0);
        assert!((along_of(&st) - 300.0).abs() < 5.0);
        // Nothing for 10 s, then 250 m further on.
        let f = fix_on(s.route(), 550.0, 3.0, 25.0, None, 300.0 / 25.0 + 10.0);
        let st = s.update(&f);
        assert_eq!(st.status, NavStatus::OnRoute);
        assert!((along_of(&st) - 550.0).abs() < 5.0, "{}", along_of(&st));
    }

    #[test]
    fn window_grows_with_speed_and_gap() {
        // 600 m further on after a 24 s gap at 25 m/s: beyond the plain 300 m
        // look-ahead, inside the speed term.
        let mut s = l_session();
        drive(&mut s, &[0.0, 100.0, 200.0, 300.0], 25.0);
        let f = fix_on(s.route(), 900.0, 3.0, 25.0, None, 300.0 / 25.0 + 24.0);
        let st = s.update(&f);
        assert!((along_of(&st) - 900.0).abs() < 5.0, "{}", along_of(&st));
    }

    /// A street along y = 0 from x = -1000 to x = `end` (whole hundreds of
    /// metres), ending in a square block loop E (end, 0), (end, 100),
    /// (end + 100, 100), (end + 100, 0).
    fn out_and_back(end: i32) -> Route {
        let mut t = TestGraph::new();
        let s: Vec<usize> = (-10..=end / 100)
            .map(|i| t.node_at(at(100.0 * f64::from(i), 0.0)))
            .collect();
        for w in s.windows(2) {
            t.way(w[0], w[1]);
        }
        let e = *s.last().unwrap();
        let x = f64::from(end);
        let l1 = t.node_at(at(x, 100.0));
        let l2 = t.node_at(at(x + 100.0, 100.0));
        let l3 = t.node_at(at(x + 100.0, 0.0));
        t.way(e, l1);
        t.way(l1, l2);
        t.way(l2, l3);
        t.way(l3, e);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        // The eastbound edge (0, 0) -> (100, 0).
        let edge = crate::routing::snap(&mut g, at(50.0, 3.0))
            .unwrap()
            .candidates
            .into_iter()
            .find(|c| {
                let info = g.edge_info(c.edge).unwrap();
                let mut pts = info.shape();
                let (a, b) = (pts.next().unwrap(), pts.next().unwrap());
                b.lon > a.lon
            })
            .unwrap()
            .edge;
        route_from_edge(
            &sec,
            edge,
            at(-800.0, 3.0),
            RouteType::Fastest,
            RouteOptions::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("a route")
    }

    #[test]
    fn out_and_back_keeps_progress() {
        let r = out_and_back(500);
        // 500 m east, 400 m round the block, 1300 m west.
        assert!((r.length_m - 2200.0).abs() < 5.0, "length {}", r.length_m);
        // With headings, and without (the window alone keeps progress).
        for known_heading in [true, false] {
            let mut s = NavSession::new(r.clone(), trip(at(-800.0, 0.0)));
            let mut prev = -1.0;
            let mut t = 0.0;
            // Every 50 m at 14 m/s, out, round the block and back. The way
            // back passes x = 400 .. -500 at along 1000 .. 1900: the same
            // points as the fixes at along 400 .. 0.
            for i in 0..=40 {
                let along = 50.0 * f64::from(i);
                let mut f = fix_on(s.route(), along, 3.0, 14.0, None, t);
                if !known_heading {
                    f.bearing_deg = f32::NAN;
                }
                t += 50.0 / 14.0;
                let st = s.update(&f);
                let got = along_of(&st);
                assert!(got >= prev, "at {along} m: along {got} after {prev}");
                assert!((got - along).abs() < 5.0, "at {along} m: along {got}");
                assert_eq!(st.status, NavStatus::OnRoute, "at {along} m");
                prev = got;
            }
            assert!(prev > 1900.0, "{prev}");
        }
    }

    #[test]
    fn first_fix_matches_near_the_start() {
        // 3 km east, round the block, back west past the start: the way back
        // passes the start at along 6400.
        let r = out_and_back(3000);
        assert!((r.length_m - 7200.0).abs() < 5.0, "length {}", r.length_m);
        let mut s = NavSession::new(r, trip(at(-800.0, 0.0)));
        // Standing 5 m behind the start, on the road: the later pass is
        // nearer (0 m against 5 m) but 6.4 km along.
        let mut f = fix_on(s.route(), 0.0, 0.0, 0.0, None, 0.0);
        f.pos = at(-5.0, 0.0);
        f.bearing_deg = f32::NAN;
        let st = s.update(&f);
        assert!(along_of(&st) < 5.0, "along {}", along_of(&st));
        assert_eq!(st.status, NavStatus::OnRoute);
    }

    #[test]
    fn bad_fixes_are_ignored() {
        let mut s = l_session();
        let s0 = drive(&mut s, &[0.0, 100.0, 200.0], 14.0);
        let good = fix_on(s.route(), 300.0, 3.0, 14.0, None, 300.0 / 14.0);
        let mut bad: Vec<Fix> = Vec::new();
        let mut f = good;
        f.pos.lon = f64::NAN;
        bad.push(f);
        let mut f = good;
        f.pos.lat = f64::INFINITY;
        bad.push(f);
        let mut f = good;
        f.accuracy_m = f32::NAN;
        bad.push(f);
        let mut f = good;
        f.accuracy_m = f32::INFINITY;
        bad.push(f);
        let mut f = good;
        f.accuracy_m = -1.0;
        bad.push(f);
        let mut f = good;
        f.accuracy_m = 60.0;
        bad.push(f);
        let mut f = good;
        f.time_ms = 1000; // before the fix at 200 m (14.3 s)
        bad.push(f);
        // Finite but out of range.
        let mut f = good;
        f.pos.lat = 1e304;
        bad.push(f);
        let mut f = good;
        f.pos.lon = 1e304;
        bad.push(f);
        let mut f = good;
        f.pos.lat = 90.5;
        bad.push(f);
        let mut f = good;
        f.pos.lon = -180.5;
        bad.push(f);
        for (i, f) in bad.iter().enumerate() {
            let st = s.update(f);
            assert!(st == s0, "bad fix {i} changed the state");
            assert!(s.state() == s0, "bad fix {i} changed the stored state");
            assert_eq!(st.status, s0.status, "bad fix {i}");
            assert_eq!(st.maneuver, s0.maneuver, "bad fix {i}");
            assert_eq!(st.remaining_m, s0.remaining_m, "bad fix {i}");
            assert_eq!(st.remaining_s, s0.remaining_s, "bad fix {i}");
            assert_eq!(st.distance_to_maneuver_m, s0.distance_to_maneuver_m);
            assert_eq!(st.speed_limit_kmh, s0.speed_limit_kmh, "bad fix {i}");
            assert_eq!(along_of(&st), along_of(&s0), "bad fix {i}");
            assert!(no_nan(&st), "bad fix {i} left a NaN");
        }
        // NaN speed and bearing alone still match, with no heading.
        let mut f = good;
        f.speed_mps = f32::NAN;
        f.bearing_deg = f32::NAN;
        let st = s.update(&f);
        assert!(no_nan(&st), "NaN speed left a NaN");
        assert_eq!(st.status, NavStatus::OnRoute);
        assert!((along_of(&st) - 300.0).abs() < 5.0, "{}", along_of(&st));

        // Before any good fix: nothing matched, no NaN.
        let mut s = l_session();
        let mut f = good;
        f.pos.lon = f64::NAN;
        let st = s.update(&f);
        assert!(st.matched.is_none());
        assert!(no_nan(&st));
        assert_eq!(st.status, NavStatus::OnRoute);
    }

    #[test]
    fn debug_hides_positions() {
        let r = l_route();
        let f = fix_on(&r, 100.0, 0.0, 14.0, None, 1.0);
        let dest = at(5.0, 5.0);
        let leaks = |text: &str, p: LonLat| {
            text.contains(&alloc::format!("{}", p.lon))
                || text.contains(&alloc::format!("{}", p.lat))
        };
        let text = alloc::format!("{f:?} {:?}", trip(dest));
        assert!(text.contains("<hidden>"));
        assert!(
            !leaks(&text, f.pos) && !leaks(&text, dest),
            "a position leaked"
        );
        let mut s = NavSession::new(r, trip(dest));
        let st = s.update(&f);
        let m = st.matched.expect("a match");
        let text = alloc::format!("{st:?}");
        assert!(text.contains("<hidden>"));
        assert!(!leaks(&text, m.pos), "a position leaked");
    }
}
