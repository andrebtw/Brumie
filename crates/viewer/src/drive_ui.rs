// SPDX-License-Identifier: GPL-3.0-or-later
//! The simulated drive: a [`SimDrive`] feeding fixes to a [`NavDriver`]
//! (the code the phone runs), its keys, its text panel and its map overlay
//! (route lines, puck and pin).
//!
//! No panel line ever holds a position, the drive keeps only the smoothed
//! puck (for its marker), and nothing here prints a position (project rule 1).

use std::time::Instant;

use brumie_core::geo::{LonLat, project};
use brumie_core::nav::{
    Fix, Glide, NavState, NavStatus, PuckPose, Trip, is_decision, split_route, wrong_exits,
};
use brumie_core::routing::{Graph, GraphId, ManeuverKind, Route, RoutingSource};
use brumie_core::style::OverlayColors;
use brumie_core::view::FollowInput;
use brumie_host::{JobResult, NavDriver, RerouteTiming, RoutingWorkers};
use brumie_render_wgpu::{Casing, MapOverlay, OverlayLine, Puck};

use crate::sim::{GpsQuality, SimDrive, SimPath, TIME_SPEEDS, side_exit};

/// Route fill and casing widths, and the driven trail's, from the mockup.
const ROUTE_WIDTH_PX: f32 = 12.0;
const ROUTE_CASING_PX: f32 = 17.0;
const TRAIL_WIDTH_PX: f32 = 14.0;
/// How far a wrong turn drives before it ends (or a dead end does).
pub(crate) const OFF_ROAD_M: f64 = 3000.0;
/// Simulated seconds a finished path still delivers fixes, for arrival.
const FINISH_GRACE_S: u64 = 5;
/// Real seconds the clock runs on after the car stops (the puck's blend
/// has a 0.25 s time constant).
const SETTLE_S: f64 = 2.0;
/// A longer frame (a stall, a hidden window) counts as this long, so the
/// car never leaps ahead.
const MAX_FRAME_S: f64 = 0.5;
/// Route edges searched for a wrong exit's junction past the maneuver's.
const EXIT_SEARCH_EDGES: usize = 32;

/// A key of the drive mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKey {
    /// `d`: start or stop the drive.
    StartStop,
    /// `+` or `=`: double the time speed.
    Faster,
    /// `-`: halve the time speed.
    Slower,
    /// `g`: next GPS quality.
    Gps,
    /// `w`: take a wrong exit at the next decision junction.
    MissTurn,
    /// `W`: turn off at the next straight-on junction.
    TurnOff,
    /// `t` while driving: the toll toggle.
    Tolls,
}

fn action(kind: ManeuverKind) -> &'static str {
    use ManeuverKind as K;
    match kind {
        K::Depart => "Depart",
        K::Arrive => "Arrive",
        K::Continue => "Continue",
        K::SlightLeft => "Slight left",
        K::Left => "Turn left",
        K::SharpLeft => "Sharp left",
        K::SlightRight => "Slight right",
        K::Right => "Turn right",
        K::SharpRight => "Sharp right",
        K::UTurn => "U-turn",
        K::Roundabout => "Roundabout",
        K::ExitLeft => "Exit left",
        K::ExitRight => "Exit right",
        K::Merge => "Merge",
        K::KeepLeft => "Keep left",
        K::KeepRight => "Keep right",
    }
}

fn gps_name(q: GpsQuality) -> &'static str {
    match q {
        GpsQuality::Clean => "clean",
        GpsQuality::Normal => "normal",
        GpsQuality::Poor => "poor",
        GpsQuality::Tunnel => "tunnel",
    }
}

/// The panel lines shown while driving, top to bottom (see the module
/// docs: none holds a position).
pub fn panel_lines(
    state: &NavState,
    route: &Route,
    last: Option<RerouteTiming>,
    speed: u32,
    gps: GpsQuality,
) -> Vec<String> {
    let status = match state.status {
        NavStatus::OnRoute => "On route",
        NavStatus::OffRoute => "Off route",
        NavStatus::Rerouting => "Rerouting…",
        NavStatus::Arrived => "Arrived",
    };
    let next = state
        .maneuver
        .and_then(|i| route.maneuvers.get(usize::try_from(i).ok()?))
        .map_or_else(
            || "Next: —".to_string(),
            |m| {
                let mut text = format!("Next: {}", action(m.kind));
                if m.kind == ManeuverKind::Roundabout {
                    text.push_str(&format!(", exit {}", m.roundabout_exit));
                }
                if !m.street.is_empty() {
                    text.push_str(&format!(" onto {}", m.street));
                } else if !m.road_ref.is_empty() {
                    text.push_str(&format!(" onto {}", m.road_ref));
                } else if !m.toward.is_empty() {
                    text.push_str(&format!(" toward {}", m.toward));
                }
                format!("{text} · {}", format_distance(state.distance_to_maneuver_m))
            },
        );
    let limit = match state.speed_limit_kmh {
        0 => "Limit unknown".to_string(),
        n => format!("Limit {n} km/h"),
    };
    let left_s = state.remaining_s.max(0.0);
    let time = if left_s < 60.0 {
        "<1 min".to_string()
    } else {
        format!("{} min", (left_s / 60.0).ceil() as u64)
    };
    let reroute = match last {
        Some(RerouteTiming::Ready) => "Last reroute: ready (0 ms)".to_string(),
        Some(RerouteTiming::Urgent { ms }) => format!("Last reroute: {ms} ms"),
        None => "Last reroute: none".to_string(),
    };
    vec![
        status.to_string(),
        next,
        limit,
        format!("{} · {time} left", format_distance(state.remaining_m)),
        format!("Ready routes: {}", state.ready_routes),
        reroute,
        format!("×{speed} · GPS {}", gps_name(gps)),
    ]
}

/// Under 1000 m: rounded to 10 m ("350 m"); else km with one decimal
/// ("1.2 km"). Negative counts as 0.
pub fn format_distance(m: f64) -> String {
    let m = m.max(0.0);
    let tens = (m / 10.0).round() * 10.0;
    if tens < 1000.0 {
        format!("{tens:.0} m")
    } else {
        format!("{:.1} km", m / 1000.0)
    }
}

/// Where `w` leaves the route: at the first decision maneuver from index
/// `from_maneuver` on whose junction lies past shape point `after_point`,
/// its first wrong exit that leaves from a route node (a roundabout's exit
/// after the route's own leaves from the ring past it: skipped). The shape
/// index of that node and the exit; `None` without a target.
pub fn miss_target(
    g: &mut Graph,
    route: &Route,
    from_maneuver: u32,
    after_point: u32,
) -> Option<(u32, GraphId)> {
    let from = usize::try_from(from_maneuver).ok()?;
    let (i, m) = route
        .maneuvers
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, m)| is_decision(m.kind) && m.shape_index > after_point)?;
    let first = usize::try_from(m.edge_index).ok()?.checked_sub(1)?;
    let end = route
        .maneuvers
        .get(i + 1)
        .and_then(|n| usize::try_from(n.edge_index).ok())
        .unwrap_or(route.edges.len())
        .min(first + EXIT_SEARCH_EDGES)
        .min(route.edges.len());
    for exit in wrong_exits(g, route, u32::try_from(i).ok()?) {
        for k in first..end {
            // The node between route edges k and k + 1.
            let Some(&idx) = route.edge_shape_index.get(k + 1) else {
                break;
            };
            if idx <= after_point {
                continue;
            }
            let Some(rec) = g.edge(route.edges[k]) else {
                continue;
            };
            if g.outgoing(rec.end).contains(&exit) {
                return Some((idx, exit));
            }
        }
    }
    None
}

/// A simulated drive along the selected route.
pub struct Drive {
    driver: NavDriver,
    sim: SimDrive,
    state: NavState,
    /// Index in [`TIME_SPEEDS`].
    speed: usize,
    last_tick: Instant,
    /// The latest fix (its Debug hides the position): the puck's smoothing
    /// restarts from it on a new route. Only the latest: no trace is kept.
    last_fix: Option<Fix>,
    /// Smooths the puck along the current route.
    glide: Glide,
    /// The pose last drawn and its time, for the next route's glide.
    shown: Option<(PuckPose, u64)>,
    /// The generation whose route `glide` was built for.
    glide_generation: u32,
    /// The generation whose route the simulator drives.
    driven_generation: u32,
    /// The simulator's clock when its path ended.
    finished_at_ms: Option<u64>,
    /// Real seconds left to keep the clock running after the car stopped,
    /// so the puck glides to its last place.
    settle_left_s: f64,
    /// True while the simulator drives the current route point for point
    /// with no turn planned: `w` and `W` may plan one (they use the route's
    /// shape indexes).
    on_route_path: bool,
}

impl Drive {
    /// Starts driving `route` at time speed 1 and Normal GPS.
    pub fn start(
        src: &dyn RoutingSource,
        route: Route,
        trip: Trip,
        workers: &RoutingWorkers,
        seed: u64,
        now: Instant,
    ) -> Drive {
        let path = SimPath::along_route(&mut Graph::new(src), &route);
        let driver = NavDriver::start(route, trip, workers);
        let state = driver.state();
        let glide = Glide::new(driver.route());
        Drive {
            glide,
            shown: None,
            glide_generation: state.generation,
            driver,
            sim: SimDrive::new(path, seed),
            driven_generation: state.generation,
            finished_at_ms: None,
            settle_left_s: 0.0,
            state,
            speed: 0,
            last_tick: now,
            last_fix: None,
            on_route_path: true,
        }
    }

    /// Ends the drive: its queued routing jobs never start (see
    /// [`NavDriver::stop`]).
    pub fn stop(self, workers: &RoutingWorkers) {
        self.driver.stop(workers);
    }

    /// False once arrived, or once the simulated path ended and its last
    /// fixes had [`FINISH_GRACE_S`] simulated seconds to arrive (a dead end
    /// after a missed turn never arrives): the car stops moving.
    pub fn moving(&self) -> bool {
        self.state.status != NavStatus::Arrived
            && self
                .finished_at_ms
                .is_none_or(|t| self.sim.now_ms() < t + FINISH_GRACE_S * 1000)
    }

    /// True while a frame can still change: the car moves or the puck is
    /// still settling. The viewer redraws continuously only then.
    pub fn active(&self) -> bool {
        self.moving() || self.settle_left_s > 0.0
    }

    /// Moves the car by the real time since the last tick times the time
    /// speed and matches its fix. True when the panel or the lines changed.
    pub fn tick(&mut self, now: Instant, workers: &RoutingWorkers) -> bool {
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f64()
            .min(MAX_FRAME_S);
        self.last_tick = now;
        if !self.moving() {
            // Stopped: only the clock runs, until the puck has settled.
            self.sim.idle(dt);
            self.settle_left_s = (self.settle_left_s - dt).max(0.0);
            return false;
        }
        self.settle_left_s = SETTLE_S;
        let speed = f64::from(TIME_SPEEDS[self.speed]);
        let fix = self.sim.advance(dt * speed);
        if self.sim.finished() && self.finished_at_ms.is_none() {
            self.finished_at_ms = Some(self.sim.now_ms());
        }
        let Some(fix) = fix else {
            return false;
        };
        self.last_fix = Some(fix);
        let before = self.state.generation;
        self.state = self.driver.update(&fix, workers);
        self.sync_glide();
        self.glide.on_fix(&self.state, &fix);
        if self.state.generation != before
            && self.driver.last_reroute() == Some(RerouteTiming::Ready)
        {
            eprintln!("reroute: ready (0 ms)");
        }
        true
    }

    /// Hands a navigation result to the driver. Call [`Self::follow`]
    /// after the last one.
    pub fn accept(&mut self, result: JobResult, workers: &RoutingWorkers) {
        let before = self.driver.state().generation;
        // Only a `Choices` result comes back, and the caller keeps those.
        let _ = self.driver.accept(result, workers);
        if self.driver.state().generation != before
            && let Some(RerouteTiming::Urgent { ms }) = self.driver.last_reroute()
        {
            eprintln!("reroute: {ms} ms");
        }
        self.state = self.driver.state();
        self.sync_glide();
    }

    /// Builds a new [`Glide`] when the route changed (a new generation),
    /// fed with the latest fix so the puck does not vanish until the next.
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
        self.glide_generation = self.state.generation;
        if let Some(fix) = self.last_fix {
            self.glide.on_fix(&self.state, &fix);
        }
    }

    /// True when the route changed and the simulator still drives the
    /// old one: call [`Self::follow`].
    pub fn needs_follow(&self) -> bool {
        self.state.generation != self.driven_generation
    }

    /// The car continues on the current route from where it is: near the
    /// session's match when it has one (a toll switch matches the car far
    /// along a route that starts behind it).
    pub fn follow(&mut self, src: &dyn RoutingSource) {
        let path = SimPath::along_route(&mut Graph::new(src), self.driver.route());
        self.sim
            .follow(path, self.state.matched.map(|m| m.shape_index));
        self.driven_generation = self.state.generation;
        self.on_route_path = true;
        // A new path: the car moves again, whatever the old one's end was.
        self.finished_at_ms = None;
        self.settle_left_s = 0.0;
    }

    /// Acts on a key other than [`DriveKey::StartStop`]. True when the
    /// panel changed. `w` and `W` do nothing without a target.
    pub fn key(
        &mut self,
        key: DriveKey,
        src: &dyn RoutingSource,
        workers: &RoutingWorkers,
    ) -> bool {
        match key {
            DriveKey::StartStop => false,
            DriveKey::Faster => {
                self.speed = (self.speed + 1).min(TIME_SPEEDS.len() - 1);
                true
            }
            DriveKey::Slower => {
                self.speed = self.speed.saturating_sub(1);
                true
            }
            DriveKey::Gps => {
                self.sim.set_quality(match self.sim.quality() {
                    GpsQuality::Clean => GpsQuality::Normal,
                    GpsQuality::Normal => GpsQuality::Poor,
                    GpsQuality::Poor => GpsQuality::Tunnel,
                    GpsQuality::Tunnel => GpsQuality::Clean,
                });
                true
            }
            DriveKey::MissTurn | DriveKey::TurnOff => {
                if !self.on_route_path || !self.moving() {
                    return false;
                }
                let mut g = Graph::new(src);
                let route = self.driver.route();
                let here = self.sim.point_index();
                let target = if key == DriveKey::MissTurn {
                    let next = self.state.maneuver.unwrap_or(0);
                    miss_target(&mut g, route, next, here)
                } else {
                    side_exit(&mut g, route, here)
                };
                let Some((at, exit)) = target else {
                    return false;
                };
                self.sim
                    .plan_turn(at, SimPath::off_road(&mut g, exit, OFF_ROAD_M));
                self.on_route_path = false;
                false
            }
            DriveKey::Tolls => {
                let switched = self.driver.toggle_tolls(workers);
                self.state = self.driver.state();
                self.sync_glide();
                eprintln!(
                    "toll toggle: {}",
                    if switched {
                        "switched at once"
                    } else {
                        "rerouting"
                    }
                );
                true
            }
        }
    }

    pub fn panel(&self) -> Vec<String> {
        panel_lines(
            &self.state,
            self.driver.route(),
            self.driver.last_reroute(),
            TIME_SPEEDS[self.speed],
            self.sim.quality(),
        )
    }

    /// The simulator's clock: what [`Self::pose`] takes.
    pub fn now_ms(&self) -> u64 {
        self.sim.now_ms()
    }

    /// Where the puck is drawn at `now_ms` on the simulator's clock (the
    /// clock of the fixes); `None` before the first fix.
    pub fn pose(&mut self, now_ms: u64) -> Option<PuckPose> {
        let pose = self.glide.at(now_ms);
        self.shown = pose.map(|p| (p, now_ms));
        pose
    }

    /// What the map shows at the simulator's clock: the driven part of the
    /// route in the trail color, the rest in navigation violet with its
    /// casing, the pin at the destination and the puck, plus the follow
    /// camera's input (none before the first fix).
    pub fn frame(&mut self, night: bool) -> (MapOverlay, Option<FollowInput>) {
        let pose = self.pose(self.now_ms());
        let overlay = self.overlay(night, pose.as_ref());
        let input = pose.map(|p| FollowInput {
            puck: project(p.pos),
            heading_deg: p.heading_deg,
            speed_mps: if self.moving() {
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

    /// [`Self::frame`]'s overlay for a pose (see there).
    pub fn overlay(&self, night: bool, pose: Option<&PuckPose>) -> MapOverlay {
        let colors = if night {
            OverlayColors::NIGHT
        } else {
            OverlayColors::DAY
        };
        let shape = &self.driver.route().shape;
        let line = |points: &[LonLat], color, casing| OverlayLine {
            points: points.iter().map(|&p| project(p)).collect(),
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
            // The route ahead keeps labels clear; the driven trail does not.
            avoid_labels: casing,
        };
        let puck = pose.map(|p| Puck {
            pos: project(p.pos),
            heading_deg: p.heading_deg,
        });
        let lines = match pose.filter(|p| p.on_route) {
            Some(p) => {
                let (driven, ahead) = split_route(shape, p);
                vec![
                    line(&driven, colors.trail, false),
                    line(&ahead, colors.route, true),
                ]
            }
            None => vec![line(shape, colors.route, true)],
        };
        MapOverlay {
            lines,
            puck,
            pin: shape.last().map(|&p| project(p)),
            nav_color: colors.route,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::nav::NavStatus;
    use brumie_core::routing::{Maneuver, ManeuverKind, RouteType};

    fn maneuver(kind: ManeuverKind, street: &str, road_ref: &str, toward: &str) -> Maneuver {
        Maneuver {
            kind,
            shape_index: 0,
            distance_to_next_m: 0.0,
            street: street.to_string(),
            road_ref: road_ref.to_string(),
            roundabout_exit: 0,
            lanes: Vec::new(),
            edge_index: 0,
            toward: toward.to_string(),
        }
    }

    /// A route with no shape (no position anywhere) and these maneuvers.
    fn route(maneuvers: Vec<Maneuver>) -> Route {
        Route {
            route_type: RouteType::Fastest,
            edges: Vec::new(),
            edge_shape_index: Vec::new(),
            shape: Vec::new(),
            length_m: 20_000.0,
            duration_s: 1_500.0,
            fuel_l: 0.0,
            uses_tolls: false,
            uses_motorway: false,
            maneuvers,
            speed_limits: Vec::new(),
        }
    }

    /// 350 m before maneuver 1, limit 50, 12.3 km and 13 min 5 s left.
    fn state() -> NavState {
        NavState {
            status: NavStatus::OnRoute,
            matched: None,
            maneuver: Some(1),
            distance_to_maneuver_m: 350.0,
            speed_limit_kmh: 50,
            remaining_m: 12_300.0,
            remaining_s: 13.0 * 60.0 + 5.0,
            generation: 0,
            ready_routes: 1,
        }
    }

    fn depart() -> Maneuver {
        maneuver(ManeuverKind::Depart, "Avenue Carnot", "", "")
    }

    #[test]
    fn panel_on_route() {
        let r = route(vec![
            depart(),
            maneuver(ManeuverKind::Right, "Rue Blatin", "D 2089", ""),
        ]);
        let lines = panel_lines(&state(), &r, None, 1, GpsQuality::Normal);
        assert_eq!(
            lines,
            [
                "On route",
                "Next: Turn right onto Rue Blatin · 350 m",
                "Limit 50 km/h",
                "12.3 km · 14 min left",
                "Ready routes: 1",
                "Last reroute: none",
                "×1 · GPS normal",
            ]
        );
        // The other statuses, limits, short times, speeds and qualities.
        let mut s = state();
        s.speed_limit_kmh = 0;
        s.remaining_s = 59.0;
        s.ready_routes = 0;
        for (status, text) in [
            (NavStatus::OffRoute, "Off route"),
            (NavStatus::Rerouting, "Rerouting…"),
            (NavStatus::Arrived, "Arrived"),
        ] {
            s.status = status;
            let lines = panel_lines(&s, &r, None, 16, GpsQuality::Tunnel);
            assert_eq!(lines[0], text);
            assert_eq!(lines[2], "Limit unknown");
            assert_eq!(lines[3], "12.3 km · <1 min left");
            assert_eq!(lines[4], "Ready routes: 0");
            assert_eq!(lines[6], "×16 · GPS tunnel");
        }
        for (q, text) in [
            (GpsQuality::Clean, "×4 · GPS clean"),
            (GpsQuality::Poor, "×4 · GPS poor"),
        ] {
            assert_eq!(panel_lines(&s, &r, None, 4, q)[6], text);
        }
        // Exactly one minute rounds to 1, a second more to 2.
        s.remaining_s = 60.0;
        assert_eq!(
            panel_lines(&s, &r, None, 1, GpsQuality::Clean)[3],
            "12.3 km · 1 min left"
        );
        s.remaining_s = 61.0;
        assert_eq!(
            panel_lines(&s, &r, None, 1, GpsQuality::Clean)[3],
            "12.3 km · 2 min left"
        );
    }

    #[test]
    fn panel_street_fallbacks() {
        let next = |m: Maneuver| {
            let r = route(vec![depart(), m]);
            panel_lines(&state(), &r, None, 1, GpsQuality::Normal)[1].clone()
        };
        use ManeuverKind as K;
        assert_eq!(
            next(maneuver(K::ExitRight, "", "A 71", "Paris")),
            "Next: Exit right onto A 71 · 350 m"
        );
        assert_eq!(
            next(maneuver(K::ExitRight, "", "", "Paris")),
            "Next: Exit right toward Paris · 350 m"
        );
        assert_eq!(
            next(maneuver(K::ExitRight, "", "", "")),
            "Next: Exit right · 350 m"
        );
        let mut round = maneuver(K::Roundabout, "Rue Blatin", "", "");
        round.roundabout_exit = 3;
        assert_eq!(
            next(round),
            "Next: Roundabout, exit 3 onto Rue Blatin · 350 m"
        );
        for (kind, action) in [
            (K::Depart, "Depart"),
            (K::Arrive, "Arrive"),
            (K::Continue, "Continue"),
            (K::SlightLeft, "Slight left"),
            (K::Left, "Turn left"),
            (K::SharpLeft, "Sharp left"),
            (K::SlightRight, "Slight right"),
            (K::Right, "Turn right"),
            (K::SharpRight, "Sharp right"),
            (K::UTurn, "U-turn"),
            (K::ExitLeft, "Exit left"),
            (K::ExitRight, "Exit right"),
            (K::Merge, "Merge"),
            (K::KeepLeft, "Keep left"),
            (K::KeepRight, "Keep right"),
        ] {
            assert_eq!(
                next(maneuver(kind, "", "", "")),
                format!("Next: {action} · 350 m")
            );
        }
        // No next maneuver yet (before the first match).
        let mut s = state();
        s.maneuver = None;
        let r = route(vec![depart()]);
        assert_eq!(
            panel_lines(&s, &r, None, 1, GpsQuality::Normal)[1],
            "Next: —"
        );
    }

    #[test]
    fn panel_reroute_timings() {
        let r = route(vec![depart(), maneuver(ManeuverKind::Right, "", "", "")]);
        let line = |last| panel_lines(&state(), &r, last, 1, GpsQuality::Normal)[5].clone();
        assert_eq!(
            line(Some(RerouteTiming::Ready)),
            "Last reroute: ready (0 ms)"
        );
        assert_eq!(
            line(Some(RerouteTiming::Urgent { ms: 412 })),
            "Last reroute: 412 ms"
        );
        assert_eq!(line(None), "Last reroute: none");
    }

    #[test]
    fn distances_format() {
        assert_eq!(format_distance(4.0), "0 m");
        assert_eq!(format_distance(346.0), "350 m");
        assert_eq!(format_distance(999.0), "1.0 km");
        assert_eq!(format_distance(1234.0), "1.2 km");
        assert_eq!(format_distance(12_300.0), "12.3 km");
        assert_eq!(format_distance(-3.0), "0 m");
    }

    #[test]
    fn miss_target_is_a_wrong_exit_at_the_junction() {
        use brumie_core::geo::LonLat;
        use brumie_core::routing::testgraph::{TestGraph, offset};
        use brumie_core::routing::{
            RouteOptions, RouteRequest, RoutingSection, SearchScratch, route as find_route,
        };
        let o = LonLat {
            lon: 2.1,
            lat: 48.1,
        };
        let at = |e, n| offset(o, e, n);
        // West to a junction J, then a left turn north; straight on east is
        // the wrong exit.
        let mut t = TestGraph::new();
        let w = t.node_at(at(-500.0, 0.0));
        let j = t.node_at(at(0.0, 0.0));
        let e = t.node_at(at(600.0, 0.0));
        let n = t.node_at(at(0.0, 500.0));
        t.way(w, j);
        t.way(j, e);
        t.way(j, n);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let req = RouteRequest {
            origin: at(-400.0, 3.0),
            destination: at(0.0, 400.0),
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        };
        let r = find_route(&sec, &req, &mut SearchScratch::new()).expect("a route");
        let left = r
            .maneuvers
            .iter()
            .position(|m| m.kind == ManeuverKind::Left)
            .expect("a left turn");
        let mut g = Graph::new(&sec);
        let (idx, exit) = miss_target(&mut g, &r, 0, 0).expect("a target");
        assert_eq!(idx, r.maneuvers[left].shape_index, "at the junction");
        assert!(!r.edges.contains(&exit), "not a route edge");
        assert_eq!(wrong_exits(&mut g, &r, left as u32).first(), Some(&exit));
        // Once the car is at the junction there is nothing left to miss.
        assert!(miss_target(&mut g, &r, 0, idx).is_none());
        assert!(miss_target(&mut g, &r, left as u32 + 1, 0).is_none());
    }

    /// A toll toggle mid-drive that switches at once to an alternative on
    /// the same road: the car carries on from where it is, not from near
    /// the alternative's start.
    #[test]
    fn toll_switch_keeps_the_car_where_it_is() {
        use brumie_core::geo::LonLat;
        use brumie_core::routing::{RouteOptions, SearchScratch, route_choices};
        use brumie_host::{load_pack, read_public_key};
        use std::path::Path;
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        const JAUDE: LonLat = LonLat {
            lon: 3.0822,
            lat: 45.7772,
        };
        const STATION: LonLat = LonLat {
            lon: 3.1003,
            lat: 45.7787,
        };
        /// Metres between two points (small distances).
        fn dist(a: LonLat, b: LonLat) -> f64 {
            let k = ((a.lat + b.lat) / 2.0).to_radians().cos();
            ((a.lon - b.lon) * k).hypot(a.lat - b.lat) * 111_194.93
        }
        let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let key = (0, read_public_key(&testdata.join("dev.pub")).unwrap());
        let pack =
            Arc::new(load_pack(&testdata.join("clermont.brumiepack"), &[key]).expect("loads"));
        let (tx, rx) = mpsc::channel();
        let workers = RoutingWorkers::spawn(
            pack.clone(),
            Arc::new(move || {
                let _ = tx.send(());
            }),
        );
        let src = pack.routing().expect("routing");
        let options = RouteOptions::ALLOW_ALL;
        let cards = route_choices(&src, JAUDE, STATION, options, &mut SearchScratch::new())
            .expect("choices");
        let route = cards[0].route.clone();
        let toggle_at = 1000.0_f64.min(0.6 * route.length_m);
        let trip = Trip {
            destination: STATION,
            route_type: RouteType::Fastest,
            options,
        };
        let mut now = Instant::now();
        let mut d = Drive::start(&src, route, trip, &workers, 1, now);
        d.sim.set_quality(GpsQuality::Clean);
        // The only job so far is the toll alternative: wait for it.
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the toll alternative within 10 s");
        while let Some(r) = workers.try_recv() {
            d.accept(r, &workers);
        }
        for _ in 0..4 {
            d.key(DriveKey::Faster, &src, &workers);
        }
        let mut ticks = 0;
        while d.state.matched.is_none_or(|m| m.along_m < toggle_at) {
            ticks += 1;
            assert!(ticks < 3000, "never got {toggle_at:.0} m along");
            now += Duration::from_millis(100);
            d.tick(now, &workers);
            while let Some(r) = workers.try_recv() {
                d.accept(r, &workers);
            }
            if d.needs_follow() {
                d.follow(&src);
            }
        }
        let before = d.last_fix.expect("a fix").pos;
        let g = d.state.generation;
        d.key(DriveKey::Tolls, &src, &workers);
        assert_eq!(d.state.generation, g + 1, "switched at once");
        assert_eq!(d.state.status, NavStatus::OnRoute);
        assert!(d.needs_follow());
        d.follow(&src);
        // The next fix, one simulated second on.
        let next = d.sim.advance(1.0).expect("a fix");
        let moved = dist(before, next.pos);
        assert!(moved < 20.0, "the car moved {moved:.0} m in 1 s");
    }

    /// The whole loop on the Clermont fixture with the real routing
    /// threads: a missed turn, then the drive goes on to arrive.
    #[test]
    fn drive_arrives_after_a_missed_turn() {
        use brumie_core::geo::LonLat;
        use brumie_core::routing::{RouteOptions, SearchScratch, route_choices};
        use brumie_host::{load_pack, read_public_key};
        use std::path::Path;
        use std::sync::Arc;
        use std::time::Duration;

        const JAUDE: LonLat = LonLat {
            lon: 3.0822,
            lat: 45.7772,
        };
        const STATION: LonLat = LonLat {
            lon: 3.1003,
            lat: 45.7787,
        };
        let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let key = (0, read_public_key(&testdata.join("dev.pub")).unwrap());
        let pack =
            Arc::new(load_pack(&testdata.join("clermont.brumiepack"), &[key]).expect("loads"));
        let workers = RoutingWorkers::spawn(pack.clone(), Arc::new(|| {}));
        let src = pack.routing().expect("routing");
        let options = RouteOptions::ALLOW_ALL;
        let cards = route_choices(&src, JAUDE, STATION, options, &mut SearchScratch::new())
            .expect("choices");
        let trip = Trip {
            destination: STATION,
            route_type: RouteType::Fastest,
            options,
        };
        let mut now = Instant::now();
        let mut d = Drive::start(&src, cards[0].route.clone(), trip, &workers, 1, now);
        for _ in 0..4 {
            d.key(DriveKey::Faster, &src, &workers);
        }
        assert!(d.panel()[6].starts_with("×16 "), "{}", d.panel()[6]);
        const MISS_AT: u32 = 3;
        let (mut missed, mut switches) = (false, 0);
        for _ in 0..3000 {
            now += Duration::from_millis(100);
            d.tick(now, &workers);
            while let Some(r) = workers.try_recv() {
                d.accept(r, &workers);
            }
            if d.needs_follow() {
                d.follow(&src);
                switches += 1;
            }
            if !missed && d.state.maneuver.is_some_and(|m| m >= MISS_AT) {
                d.key(DriveKey::MissTurn, &src, &workers);
                assert!(!d.on_route_path, "the route has a turn to miss");
                missed = true;
            }
            if !d.moving() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(missed);
        assert!(switches >= 1, "the missed turn gave a new route");
        assert!(d.driver.last_reroute().is_some());
        assert_eq!(d.panel()[0], "Arrived");
        // The puck settles at the end of the route (2 s of idle run-on).
        for _ in 0..25 {
            now += Duration::from_millis(100);
            d.tick(now, &workers);
            d.pose(d.now_ms());
        }
        let pose = d.pose(d.now_ms()).expect("a pose");
        let route = d.driver.route();
        let line_m = route.shape.windows(2).fold(0.0, |m, w| {
            let k = ((w[0].lat + w[1].lat) / 2.0).to_radians().cos();
            m + ((w[0].lon - w[1].lon) * k).hypot(w[0].lat - w[1].lat) * 111_194.93
        });
        assert!(
            (pose.along_m - line_m).abs() < 1.0,
            "puck {:.1} m along, route {line_m:.1} m",
            pose.along_m
        );
        // Arrived: the whole route is driven, the rest is a point at the end.
        let (o, _) = d.frame(false);
        assert_eq!(o.lines.len(), 2);
        assert!(o.lines[0].color == OverlayColors::DAY.trail && o.lines[0].casing.is_none());
        assert_eq!(o.lines[0].width_px, 14.0);
        assert!(
            !o.lines[0].avoid_labels,
            "labels may cover the driven trail"
        );
        let rest = &o.lines[1];
        assert!(rest.color == OverlayColors::DAY.route && rest.width_px == 12.0);
        assert!(rest.avoid_labels, "labels keep clear of the route ahead");
        assert_eq!(rest.casing.map(|c| c.width_px), Some(17.0));
        assert!(o.puck.is_some() && o.pin.is_some());
        let (night, _) = d.frame(true);
        assert_eq!(
            night.lines[1].casing.map(|c| c.color),
            Some(OverlayColors::NIGHT.route_casing)
        );
    }

    /// A drive whose path ended without arriving (a dead end after a missed
    /// turn) stops moving, so the viewer's loop can idle.
    #[test]
    fn finished_sim_without_arrival_is_not_moving() {
        use crate::sim::shift;
        use brumie_core::routing::{RouteOptions, SearchScratch, route_choices};
        use brumie_host::{load_pack, read_public_key};
        use std::path::Path;
        use std::sync::Arc;
        use std::time::Duration;

        const JAUDE: LonLat = LonLat {
            lon: 3.0822,
            lat: 45.7772,
        };
        const STATION: LonLat = LonLat {
            lon: 3.1003,
            lat: 45.7787,
        };
        let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let key = (0, read_public_key(&testdata.join("dev.pub")).unwrap());
        let pack =
            Arc::new(load_pack(&testdata.join("clermont.brumiepack"), &[key]).expect("loads"));
        let workers = RoutingWorkers::spawn(pack.clone(), Arc::new(|| {}));
        let src = pack.routing().expect("routing");
        let options = RouteOptions::ALLOW_ALL;
        let cards = route_choices(&src, JAUDE, STATION, options, &mut SearchScratch::new())
            .expect("choices");
        let trip = Trip {
            destination: STATION,
            route_type: RouteType::Fastest,
            options,
        };
        let mut now = Instant::now();
        let mut d = Drive::start(&src, cards[0].route.clone(), trip, &workers, 1, now);
        // A 60 m path far from the route that ends at once.
        let a = shift(JAUDE, 0.0, 3000.0);
        let path = SimPath::from_points(vec![a, shift(a, 60.0, 0.0)], vec![10.0]);
        d.sim = SimDrive::new(path, 1);
        let mut ticks = 0;
        while d.moving() {
            ticks += 1;
            assert!(ticks < 400, "still moving after 40 s");
            now += Duration::from_millis(100);
            d.tick(now, &workers);
        }
        assert_ne!(d.state.status, NavStatus::Arrived);
        assert!(d.sim.finished());
        // The clock runs on briefly, then the viewer may idle.
        for _ in 0..30 {
            now += Duration::from_millis(100);
            d.tick(now, &workers);
        }
        assert!(!d.active(), "idle after settling");
        // A late reroute gives the car a new path: it moves on, and the old
        // path's end does not stop it 5 s later.
        d.follow(&src);
        assert!(d.moving() && d.finished_at_ms.is_none());
        for _ in 0..100 {
            now += Duration::from_millis(100);
            d.tick(now, &workers);
        }
        assert!(d.moving(), "still driving 10 s into the new path");
    }

    /// The puck is drawn on the simulator's clock: at time speed 4 it
    /// advances four times as fast per real second as at speed 1.
    #[test]
    fn drive_pose_uses_sim_clock() {
        use brumie_core::geo::LonLat;
        use brumie_core::routing::{RouteOptions, SearchScratch, route_choices};
        use brumie_host::{load_pack, read_public_key};
        use std::path::Path;
        use std::sync::Arc;
        use std::time::Duration;

        const JAUDE: LonLat = LonLat {
            lon: 3.0822,
            lat: 45.7772,
        };
        const STATION: LonLat = LonLat {
            lon: 3.1003,
            lat: 45.7787,
        };
        let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let key = (0, read_public_key(&testdata.join("dev.pub")).unwrap());
        let pack =
            Arc::new(load_pack(&testdata.join("clermont.brumiepack"), &[key]).expect("loads"));
        let workers = RoutingWorkers::spawn(pack.clone(), Arc::new(|| {}));
        let src = pack.routing().expect("routing");
        let options = RouteOptions::ALLOW_ALL;
        let cards = route_choices(&src, JAUDE, STATION, options, &mut SearchScratch::new())
            .expect("choices");
        let trip = Trip {
            destination: STATION,
            route_type: RouteType::Fastest,
            options,
        };
        // Drives 5 real seconds at the given number of Faster presses.
        let run = |presses: usize| {
            let mut now = Instant::now();
            let mut d = Drive::start(&src, cards[0].route.clone(), trip, &workers, 1, now);
            d.sim.set_quality(GpsQuality::Clean);
            for _ in 0..presses {
                d.key(DriveKey::Faster, &src, &workers);
            }
            assert!(d.pose(d.now_ms()).is_none(), "no pose before a fix");
            for _ in 0..50 {
                now += Duration::from_millis(100);
                d.tick(now, &workers);
                // Every frame asks for the pose, as the viewer does.
                d.pose(d.now_ms());
            }
            let ms = d.now_ms();
            let along = d.pose(ms).expect("a pose after fixes").along_m;
            (ms, along)
        };
        let (ms1, along1) = run(0);
        let (ms4, along4) = run(2);
        assert_eq!((ms1, ms4), (5000, 20_000), "the clock scales with speed");
        assert!(
            along4 > 2.0 * along1 && along1 > 10.0,
            "along {along1:.0} m at x1, {along4:.0} m at x4"
        );
    }
}
