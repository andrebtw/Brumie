// SPDX-License-Identifier: GPL-3.0-or-later
//! Smooth position along the route: between GPS fixes the puck glides along
//! the route line at the last speed, instead of jumping once per fix.
use alloc::vec::Vec;
use core::fmt;

use super::line::RouteLine;
use super::{Fix, HEADING_MIN_SPEED_MPS, NavState, NavStatus};
use crate::geo::LonLat;
use crate::routing::Route;

/// The puck keeps moving at the last speed for this long after a fix.
pub const GLIDE_EXTRAPOLATE_MAX_S: f64 = 1.5;
/// Time constant of the blend toward the target.
pub const GLIDE_BLEND_TAU_S: f64 = 0.25;

/// Where to draw the puck.
#[derive(Clone, Copy, PartialEq)]
pub struct PuckPose {
    pub pos: LonLat,
    /// Degrees clockwise from north.
    pub heading_deg: f32,
    /// Metres from the route's start (the last on-route value when off it).
    pub along_m: f64,
    /// Index of the segment's first point in the route's shape.
    pub segment: u32,
    pub on_route: bool,
}

impl fmt::Debug for PuckPose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PuckPose")
            .field("pos", &format_args!("<hidden>"))
            .field("heading_deg", &self.heading_deg)
            .field("along_m", &self.along_m)
            .field("segment", &self.segment)
            .field("on_route", &self.on_route)
            .finish()
    }
}

/// Smooths the puck of one route. Build a new one on every route switch.
pub struct Glide {
    line: RouteLine,
    started: bool,
    on_route: bool,
    anchor_along: f64,
    anchor_time_ms: u64,
    anchor_speed: f64,
    shown_along: f64,
    last_step_ms: Option<u64>,
    /// The pose last returned (the off-route pose when off the route).
    pos: LonLat,
    heading_deg: f32,
    segment: u32,
    /// The last fix while off the route.
    off_target: LonLat,
}

/// NaN, negative or infinite speeds count as 0.
fn sane_speed(v: f32) -> f64 {
    if v.is_finite() && v > 0.0 {
        f64::from(v)
    } else {
        0.0
    }
}

impl Glide {
    pub fn new(route: &Route) -> Glide {
        let origin = LonLat { lon: 0.0, lat: 0.0 };
        Glide {
            line: RouteLine::new(&route.shape),
            started: false,
            on_route: true,
            anchor_along: 0.0,
            anchor_time_ms: 0,
            anchor_speed: 0.0,
            shown_along: 0.0,
            last_step_ms: None,
            pos: origin,
            heading_deg: 0.0,
            segment: 0,
            off_target: origin,
        }
    }

    pub fn on_fix(&mut self, state: &NavState, fix: &Fix) {
        // A fix without a usable position carries nothing to show.
        if !(fix.pos.lon.is_finite() && fix.pos.lat.is_finite()) {
            return;
        }
        let matched = match state.status {
            NavStatus::OnRoute | NavStatus::Arrived => state.matched,
            NavStatus::OffRoute | NavStatus::Rerouting => None,
        };
        match matched {
            Some(m) => {
                // Arrived means at the destination, whatever the last match.
                let along = if state.status == NavStatus::Arrived {
                    self.line.length_m()
                } else if m.along_m.is_finite() {
                    m.along_m.max(0.0).min(self.line.length_m())
                } else {
                    0.0
                };
                if !self.started || !self.on_route {
                    self.shown_along = along;
                }
                self.on_route = true;
                self.anchor_along = along;
                self.anchor_time_ms = fix.time_ms;
                self.anchor_speed = sane_speed(fix.speed_mps);
            }
            None => {
                if !self.started {
                    self.pos = fix.pos;
                } else if self.on_route {
                    // No `at()` ran since the last on-route fix: start the
                    // blend from where the puck is on the route.
                    self.pos = self.line.point_at(self.shown_along).0;
                }
                self.on_route = false;
                self.off_target = fix.pos;
                if fix.speed_mps >= HEADING_MIN_SPEED_MPS && fix.bearing_deg.is_finite() {
                    self.heading_deg = fix.bearing_deg;
                }
            }
        }
        self.started = true;
    }

    pub fn at(&mut self, now_ms: u64) -> Option<PuckPose> {
        if !self.started {
            return None;
        }
        // Time going backwards counts as no time.
        let dt_s = self
            .last_step_ms
            .map_or(0.0, |t| now_ms.saturating_sub(t) as f64 / 1000.0);
        self.last_step_ms = Some(self.last_step_ms.map_or(now_ms, |t| t.max(now_ms)));
        let alpha = 1.0 - libm::exp(-dt_s / GLIDE_BLEND_TAU_S);
        if self.on_route {
            let elapsed_s = now_ms.saturating_sub(self.anchor_time_ms) as f64 / 1000.0;
            let target = (self.anchor_along
                + self.anchor_speed * elapsed_s.min(GLIDE_EXTRAPOLATE_MAX_S))
            .min(self.line.length_m());
            if target > self.shown_along {
                self.shown_along += (target - self.shown_along) * alpha;
            }
            let (pos, bearing, segment) = self.line.point_at(self.shown_along);
            self.pos = pos;
            self.heading_deg = bearing;
            self.segment = segment;
        } else {
            // Both positions are finite (see `on_fix`; the route's own points
            // may not be, so check the result too).
            let next = LonLat {
                lon: self.pos.lon + (self.off_target.lon - self.pos.lon) * alpha,
                lat: self.pos.lat + (self.off_target.lat - self.pos.lat) * alpha,
            };
            self.pos = if next.lon.is_finite() && next.lat.is_finite() {
                next
            } else {
                // The route had a bad point: fall back to the fix.
                self.off_target
            };
        }
        Some(PuckPose {
            pos: self.pos,
            heading_deg: self.heading_deg,
            along_m: self.shown_along,
            segment: self.segment,
            on_route: self.on_route,
        })
    }
}

/// Splits the route shape at the puck: the part driven (ending at the puck)
/// and the part ahead (starting at it). Only meaningful on the route.
pub fn split_route(shape: &[LonLat], pose: &PuckPose) -> (Vec<LonLat>, Vec<LonLat>) {
    let cut = usize::try_from(pose.segment)
        .unwrap_or(usize::MAX)
        .saturating_add(1)
        .min(shape.len());
    let mut driven = Vec::with_capacity(cut + 1);
    driven.extend_from_slice(&shape[..cut]);
    driven.push(pose.pos);
    let mut ahead = Vec::with_capacity(shape.len() - cut + 1);
    ahead.push(pose.pos);
    ahead.extend_from_slice(&shape[cut..]);
    (driven, ahead)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nav::MatchedPos;
    use crate::nav::line::{local, scale};
    use crate::routing::RouteType;
    use crate::routing::testgraph::offset;
    use alloc::format;
    use alloc::vec;

    fn at(east_m: f64) -> LonLat {
        offset(
            LonLat {
                lon: 2.1,
                lat: 48.1,
            },
            east_m,
            0.0,
        )
    }

    /// 1 km straight east, with a point every 250 m.
    fn route() -> Route {
        Route {
            route_type: RouteType::Fastest,
            edges: vec![],
            edge_shape_index: vec![],
            shape: (0..=4).map(|i| at(250.0 * f64::from(i))).collect(),
            length_m: 1000.0,
            duration_s: 50.0,
            fuel_l: 0.0,
            uses_tolls: false,
            uses_motorway: false,
            maneuvers: vec![],
            speed_limits: vec![],
        }
    }

    fn state(status: NavStatus, along: Option<f64>) -> NavState {
        NavState {
            status,
            matched: along.map(|a| MatchedPos {
                pos: at(a),
                shape_index: 0,
                along_m: a,
            }),
            maneuver: None,
            distance_to_maneuver_m: 0.0,
            speed_limit_kmh: 0,
            remaining_m: 0.0,
            remaining_s: 0.0,
            generation: 0,
            ready_routes: 0,
        }
    }

    fn fix(east: f64, speed: f32, t: u64) -> Fix {
        Fix {
            pos: at(east),
            speed_mps: speed,
            bearing_deg: 90.0,
            accuracy_m: 5.0,
            time_ms: t,
        }
    }

    fn on(g: &mut Glide, along: f64, speed: f32, t: u64) {
        g.on_fix(
            &state(NavStatus::OnRoute, Some(along)),
            &fix(along, speed, t),
        );
    }

    #[test]
    fn glide_arrived_goes_to_the_end() {
        let mut g = Glide::new(&route());
        on(&mut g, 900.0, 0.0, 0);
        g.at(0);
        g.on_fix(
            &state(NavStatus::Arrived, Some(960.0)),
            &fix(960.0, 0.0, 1000),
        );
        for t in (1050..=4000).step_by(50) {
            g.at(t);
        }
        let a = g.at(4000).unwrap().along_m;
        assert!((a - 1000.0).abs() < 0.5, "{a}");
    }

    #[test]
    fn glide_moves_between_fixes() {
        let mut g = Glide::new(&route());
        assert!(g.at(0).is_none());
        on(&mut g, 100.0, 20.0, 10_000);
        assert!((g.at(10_000).unwrap().along_m - 100.0).abs() < 1e-9);
        let p = g.at(10_500).unwrap();
        assert!(p.along_m > 100.0 && p.along_m <= 110.0, "{}", p.along_m);
        assert!(p.on_route && (p.heading_deg - 90.0).abs() < 0.1);
    }

    #[test]
    fn glide_never_moves_backward() {
        let mut g = Glide::new(&route());
        on(&mut g, 100.0, 20.0, 0);
        g.at(0);
        let mut shown = 0.0;
        for t in (100..=700).step_by(100) {
            shown = g.at(t).unwrap().along_m;
        }
        assert!(shown > 105.0, "{shown}");
        // The next fix is behind the puck.
        on(&mut g, 105.0, 20.0, 700);
        let mut prev = shown;
        for t in (800..=3000).step_by(50) {
            let a = g.at(t).unwrap().along_m;
            assert!(a >= prev, "{a} < {prev}");
            prev = a;
        }
        // Time going backwards changes nothing.
        assert!(g.at(100).unwrap().along_m >= prev);
    }

    #[test]
    fn glide_stops_after_extrapolate_max() {
        let mut g = Glide::new(&route());
        on(&mut g, 100.0, 20.0, 0);
        g.at(0);
        for t in (50..=5000).step_by(50) {
            let a = g.at(t).unwrap().along_m;
            assert!(a <= 100.0 + 20.0 * GLIDE_EXTRAPOLATE_MAX_S + 1e-6, "{a}");
        }
        assert!(g.at(5000).unwrap().along_m > 120.0);
    }

    #[test]
    fn glide_ignores_bad_speed() {
        for speed in [f32::NAN, -3.0, f32::INFINITY, f32::NEG_INFINITY] {
            let mut g = Glide::new(&route());
            on(&mut g, 100.0, speed, 0);
            for t in (0..=3000).step_by(100) {
                let p = g.at(t).unwrap();
                assert!(p.along_m.is_finite() && p.heading_deg.is_finite());
                assert!((p.along_m - 100.0).abs() < 1e-9, "{}", p.along_m);
            }
        }
    }

    #[test]
    fn glide_off_route_follows_the_fix() {
        let mut g = Glide::new(&route());
        on(&mut g, 100.0, 10.0, 0);
        g.at(0);
        g.at(100);
        let off = Fix {
            pos: offset(at(150.0), 0.0, 80.0),
            speed_mps: 10.0,
            bearing_deg: 0.0,
            accuracy_m: 5.0,
            time_ms: 200,
        };
        g.on_fix(&state(NavStatus::OffRoute, Some(100.0)), &off);
        let mut last = None;
        for t in (200..=2200).step_by(20) {
            last = g.at(t);
        }
        let p = last.unwrap();
        assert!(!p.on_route);
        let (dx, dy) = local(p.pos, off.pos, scale(p.pos, off.pos));
        assert!(libm::hypot(dx, dy) < 1.0, "{}", libm::hypot(dx, dy));
        assert_eq!(p.heading_deg, 0.0);
    }

    fn dist_m(a: LonLat, b: LonLat) -> f64 {
        let (dx, dy) = local(a, b, scale(a, b));
        libm::hypot(dx, dy)
    }

    #[test]
    fn glide_on_then_off_without_a_frame_stays_near_the_route() {
        let mut g = Glide::new(&route());
        on(&mut g, 100.0, 10.0, 0);
        let off = Fix {
            pos: offset(at(105.0), 0.0, 30.0),
            speed_mps: 10.0,
            bearing_deg: 0.0,
            accuracy_m: 5.0,
            time_ms: 100,
        };
        g.on_fix(&state(NavStatus::OffRoute, None), &off);
        for t in [100, 120, 500, 3000] {
            let p = g.at(t).unwrap();
            assert!(!p.on_route);
            assert!(
                dist_m(p.pos, at(100.0)) < 200.0,
                "{}",
                dist_m(p.pos, at(100.0))
            );
        }
    }

    #[test]
    fn glide_ignores_a_fix_without_a_position() {
        let mut g = Glide::new(&route());
        let bad = Fix {
            pos: LonLat {
                lon: f64::NAN,
                lat: f64::NAN,
            },
            ..fix(0.0, 5.0, 0)
        };
        g.on_fix(&state(NavStatus::OffRoute, None), &bad);
        assert!(g.at(0).is_none());
        g.on_fix(&state(NavStatus::OffRoute, None), &fix(50.0, 5.0, 10));
        for t in [10, 200, 2000] {
            let p = g.at(t).unwrap();
            assert!(p.pos.lon.is_finite() && p.pos.lat.is_finite());
            assert!(dist_m(p.pos, at(50.0)) < 1.0);
        }
    }

    #[test]
    fn glide_survives_a_nan_shape_point() {
        let mut r = route();
        r.shape[2] = LonLat {
            lon: f64::NAN,
            lat: f64::NAN,
        };
        let mut g = Glide::new(&r);
        on(&mut g, 300.0, 10.0, 0);
        g.at(0);
        g.at(500);
        g.on_fix(&state(NavStatus::OffRoute, None), &fix(300.0, 10.0, 600));
        for t in [600, 800, 2000] {
            g.at(t);
        }
        on(&mut g, 100.0, 10.0, 3000);
        g.at(3500);
    }

    #[test]
    fn split_route_meets_at_the_puck() {
        let r = route();
        let mut g = Glide::new(&r);
        on(&mut g, 600.0, 0.0, 0);
        let pose = g.at(0).unwrap();
        let (driven, ahead) = split_route(&r.shape, &pose);
        assert!(driven.last() == Some(&pose.pos) && ahead.first() == Some(&pose.pos));
        let mut joined = driven[..driven.len() - 1].to_vec();
        joined.extend_from_slice(&ahead[1..]);
        assert_eq!(joined, r.shape);
        assert_eq!(driven.len(), 4);
        assert!(format!("{pose:?}").contains("<hidden>"));
    }
}
