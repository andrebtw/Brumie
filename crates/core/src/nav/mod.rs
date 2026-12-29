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
//! least [`HEADING_MIN_SPEED_MPS`]) counting 30 m farther. When the heading
//! is known and that match's segment still points more than 90 degrees away
//! from it, the fix is matched again from the last match on (no reach
//! behind): a car turned round, or on the other carriageway, never drags the
//! match backwards; its distance grows until it is away (below).
//!
//! A fix is **held** (state unchanged) when its position is not finite or
//! out of range, its accuracy is not finite, its accuracy is negative or over [`HOLD_ACCURACY_M`], or its time
//! is earlier than the last fix's.
//!
//! # Arrival
//!
//! Arrival is terminal: within [`ARRIVE_M`] of the end with the fix within
//! `max(`[`OFF_ROUTE_MIN_M`]`, accuracy)` of the route, or matched at the
//! very end with the fix within [`ARRIVE_PAST_M`] of the end point. The
//! second rule holds even for a fix that is away (below): a car stopped or
//! turned just past the destination has arrived.
//!
//! # Off route
//!
//! A fix is **away** when it does not arrive past the end and it is
//! farther than [`OFF_ROUTE_FAR_M`] from its match whatever its heading, or
//! farther than `max(`[`OFF_ROUTE_MIN_M`]`, accuracy)` with its heading
//! unknown (speed under [`HEADING_MIN_SPEED_MPS`] or no bearing) or more
//! than [`OFF_ROUTE_HEADING_DEG`] from the matched segment's bearing. A
//! wrong-way heading alone, near the route, is not away. An away fix leaves
//! the match where it was.
//! [`OFF_ROUTE_FIXES`] away fixes in a row queue a [`NavJobKind::Reroute`]
//! and set [`NavStatus::Rerouting`]; only that job's result (its generation
//! and `seq`) is accepted. A fix that is not away resets the count, and
//! while rerouting (or off route after a failed reroute) sets
//! [`NavStatus::OnRoute`] again and cancels the reroute, unless the toll
//! toggle asked for it (see below). Held fixes neither
//! count nor reset. After a failed reroute ([`NavStatus::OffRoute`]) the
//! first away fix at least [`REROUTE_RETRY_MS`] after the last fix before
//! the failure queues a new one.
//!
//! # Wrong exits
//!
//! The **pending junction** is the first decision maneuver
//! ([`is_decision`]) ahead of the match. Once it is within
//! `max(`[`PRECOMPUTE_MIN_M`]`, speed × `[`PRECOMPUTE_LEAD_S`]`)`, a
//! [`NavJobKind::Junction`] is queued, once per junction and generation; the
//! next junction's job waits until the match has passed it. The host routes
//! from each of its [`wrong_exits`] and hands the routes to
//! [`NavSession::accept_ready`]. Ready routes (at most [`MAX_WRONG_EXITS`],
//! all for one junction) are dropped once the match is [`READY_MATCH_M`] past
//! their junction, and on any route switch.
//!
//! **Instant switch.** On every fix with a known heading, before the away
//! test, the fix is projected on each ready route's first [`READY_MATCH_M`].
//! The fix is on a ready route when the projection is at least 10 m along,
//! within `max(25 m, accuracy)`, the heading within
//! [`OFF_ROUTE_HEADING_DEG`] of the segment there, and the fix is nearer to
//! it than to the route by `max(`[`SWITCH_MARGIN_M`]`, accuracy / 2)` (the
//! nearest such route when several are). It switches to that route on the
//! second fix in a row on it, matched where that fix is; the first is
//! matched on the route like any other fix, so one GPS jump never switches.
//! A fix on no ready route (or with no heading) starts the count again, held
//! fixes neither count nor reset it, and it also starts again when the ready
//! routes are dropped (or replaced by the next junction's) and on any route
//! switch. A car stopped at the junction has no heading, so it never
//! switches.
//!
//! # Toll toggle
//!
//! At the start and after every route switch, a [`NavJobKind::TollAlternative`]
//! asks for the same trip from the route's start with the toll toggle
//! flipped. [`NavSession::toggle_tolls`] switches to it at once when it is
//! kept and the last fix is on it (within `max(`[`OFF_ROUTE_MIN_M`]`,
//! accuracy)` anywhere along it, heading within [`OFF_ROUTE_HEADING_DEG`]
//! when known), matched where that fix is. Otherwise the toggle queues a
//! reroute from the last fix that a fix on the route does not cancel. When
//! that reroute fails, the toggle reverts: the options go back to the ones
//! the current route was computed with (after two quick toggles too), the
//! car carries on along its route ([`NavStatus::OnRoute`]) and a new
//! `TollAlternative` is queued.
use alloc::vec::Vec;
use core::fmt;

use crate::geo::LonLat;
use crate::routing::{GraphId, Route, RouteError, RouteOptions, RouteType};
use line::{Projection, WRONG_WAY_DEG};

mod glide;
mod jobs;
mod junction;
mod line;

pub use glide::{GLIDE_BLEND_TAU_S, GLIDE_EXTRAPOLATE_MAX_S, Glide, PuckPose};
use jobs::Jobs;
pub use jobs::{MAX_PENDING_JOBS, NavJob, NavJobKind};
pub use junction::{MAX_WRONG_EXITS, exits_after, is_decision, wrong_exits};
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
/// A far fix heading more than this (degrees) from the route is away.
pub const OFF_ROUTE_HEADING_DEG: f32 = 45.0;
/// A fix farther than this from the route is away whatever its heading.
pub const OFF_ROUTE_FAR_M: f64 = 150.0;
/// This many away fixes in a row queue a reroute.
pub const OFF_ROUTE_FIXES: u8 = 3;
/// After a failed reroute, wait this long (fix time) before the next.
pub const REROUTE_RETRY_MS: u64 = 5_000;
/// The pending junction's wrong exits are routed this many seconds ahead
/// of it at the fix's speed...
pub const PRECOMPUTE_LEAD_S: f64 = 15.0;
/// ...or this many metres, when more.
pub const PRECOMPUTE_MIN_M: f64 = 150.0;
/// Ready routes are matched over their first this many metres, and dropped
/// once the match is this far past their junction.
pub const READY_MATCH_M: f64 = 200.0;
/// A fix must be this much nearer a ready route than the route (or half its
/// accuracy, when more) to switch.
pub const SWITCH_MARGIN_M: f64 = 10.0;

/// How far behind the last match the window starts.
const WINDOW_BACK_M: f64 = 30.0;
/// How far ahead of the last match the window reaches, before the speed
/// term.
const WINDOW_AHEAD_M: f64 = 300.0;
/// Upper bound of the window ahead of the last match.
const WINDOW_MAX_AHEAD_M: f64 = 5000.0;
/// Speed assumed for the window when the fix gives none.
const UNKNOWN_SPEED_MPS: f64 = 30.0;
/// A fix switches to a ready route only this far along it...
const READY_MIN_ALONG_M: f64 = 10.0;
/// ...and this close to it (or its accuracy, when more).
const READY_NEAR_M: f64 = 25.0;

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

impl Fix {
    /// A position good enough to follow: finite, in range and with an
    /// accuracy of at most [`HOLD_ACCURACY_M`]. Any other fix is held.
    pub fn is_usable(&self) -> bool {
        // `abs` of NaN is NaN, which fails both comparisons; a NaN
        // accuracy is in no range.
        self.pos.lon.abs() <= 180.0
            && self.pos.lat.abs() <= 90.0
            && (0.0..=HOLD_ACCURACY_M).contains(&self.accuracy_m)
    }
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
    /// Routes ready from the pending junction's wrong exits (the toll
    /// alternative is not counted).
    pub ready_routes: u8,
}

/// Follows one drive along a route.
pub struct NavSession {
    route: Route,
    trip: Trip,
    /// The options `route` was computed with: a toggle that fails reverts
    /// to them.
    route_options: RouteOptions,
    line: RouteLine,
    generation: u32,
    state: NavState,
    /// Time of the last fix that was not held.
    last_fix_ms: Option<u64>,
    /// Time of the last match.
    last_match_ms: u64,
    /// Away fixes in a row.
    away_fixes: u8,
    /// The `seq` of the reroute of this generation that was queued and has
    /// no result yet.
    reroute_outstanding: Option<u32>,
    /// The outstanding reroute was asked by the toll toggle: a fix on the
    /// route does not cancel it.
    reroute_forced: bool,
    /// After a failed reroute: no new one before this fix time.
    retry_at_ms: Option<u64>,
    /// The last fix that was not held. One value, never a list.
    last_pos: Option<LastFix>,
    /// The first decision maneuver ahead of the match.
    pending_junction: Option<u32>,
    /// The maneuver whose `Junction` job this generation queued last.
    junction_queued: Option<u32>,
    /// Routes from the wrong exits of one junction, at most
    /// [`MAX_WRONG_EXITS`] (room allocated once).
    ready: Vec<Ready>,
    /// The exit of the ready route the last fix was on (one fix of the two
    /// an instant switch needs).
    switch_candidate: Option<GraphId>,
    /// The `seq` of the queued `TollAlternative` with no result yet.
    toll_outstanding: Option<u32>,
    /// The trip with the toll toggle flipped, ready to switch to.
    toll_alt: Option<Route>,
    jobs: Jobs,
}

/// What the session keeps of the last fix that was not held.
#[derive(Clone, Copy)]
struct LastFix {
    pos: LonLat,
    /// The bearing when trusted (speed at least [`HEADING_MIN_SPEED_MPS`]).
    heading: Option<f32>,
    accuracy_m: f64,
}

/// A route from a wrong exit, with its line built for matching.
struct Ready {
    maneuver: u32,
    exit: GraphId,
    route: Route,
    line: RouteLine,
}

impl NavSession {
    pub fn new(route: Route, trip: Trip) -> Self {
        let line = RouteLine::new(&route.shape);
        let mut s = Self {
            route,
            route_options: trip.options,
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
            away_fixes: 0,
            reroute_outstanding: None,
            reroute_forced: false,
            retry_at_ms: None,
            last_pos: None,
            pending_junction: None,
            junction_queued: None,
            ready: Vec::with_capacity(MAX_WRONG_EXITS),
            switch_candidate: None,
            toll_outstanding: None,
            toll_alt: None,
            jobs: Jobs::new(),
        };
        s.set_progress(0.0, 0);
        s.pending_junction = s.next_decision(0.0);
        s.queue_toll_alternative();
        s
    }

    /// Matches `fix` and returns the new state. Allocates nothing beyond
    /// the pending jobs' fixed room.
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
        self.last_pos = Some(LastFix {
            pos: fix.pos,
            heading,
            accuracy_m: f64::from(fix.accuracy_m),
        });
        let p = match self.state.matched {
            None => self.line.project(fix.pos, 0.0, WINDOW_MAX_AHEAD_M, heading),
            Some(m) => {
                let dt_s = fix.time_ms.saturating_sub(self.last_match_ms) as f64 / 1000.0;
                let ahead = (WINDOW_AHEAD_M + 2.0 * speed * dt_s).min(WINDOW_MAX_AHEAD_M);
                let to_m = m.along_m + ahead;
                let p = self
                    .line
                    .project(fix.pos, m.along_m - WINDOW_BACK_M, to_m, heading);
                // Heading back along the route (turned round, or on the
                // other carriageway): no reach behind, so the match stays
                // and the distance grows.
                let back = heading
                    .zip(p)
                    .is_some_and(|(h, q)| line::angle_between(h, q.bearing_deg) > WRONG_WAY_DEG);
                if back {
                    self.line.project(fix.pos, m.along_m, to_m, heading)
                } else {
                    p
                }
            }
        };
        let route_m = p.map_or(f64::INFINITY, |p| p.distance_m);
        if self.switch_to_ready(fix, heading, route_m) {
            return self.state;
        }
        let Some(p) = p else {
            return self.state;
        };
        let near = p.distance_m <= OFF_ROUTE_MIN_M.max(f64::from(fix.accuracy_m));
        let along_route =
            heading.is_some_and(|h| line::angle_between(h, p.bearing_deg) <= OFF_ROUTE_HEADING_DEG);
        // Beyond the ceiling a parallel road (the other branch of a fork)
        // is still away.
        let far = p.distance_m > OFF_ROUTE_FAR_M;
        // Matched at the very end and close to it: arrives even when away
        // (stopped, or turned into a car park).
        let past_end = p.along_m >= self.line.length_m() && p.distance_m <= ARRIVE_PAST_M;
        if (far || (!near && !along_route)) && !past_end {
            self.away(fix, heading);
            return self.state;
        }
        self.away_fixes = 0;
        if !self.reroute_forced
            && matches!(
                self.state.status,
                NavStatus::Rerouting | NavStatus::OffRoute
            )
        {
            self.state.status = NavStatus::OnRoute;
            self.reroute_outstanding = None;
            self.retry_at_ms = None;
            self.jobs
                .cancel(|k| matches!(k, NavJobKind::Reroute { .. }));
        }
        self.last_match_ms = fix.time_ms;
        self.state.matched = Some(MatchedPos {
            pos: p.point,
            shape_index: p.segment,
            along_m: p.along_m,
        });
        self.set_progress(p.along_m, p.segment);
        if (near && self.state.remaining_m <= ARRIVE_M) || past_end {
            self.state.status = NavStatus::Arrived;
        } else {
            self.junction_work(p.along_m, speed);
        }
        self.state
    }

    pub fn state(&self) -> NavState {
        self.state
    }

    /// Moves the pending jobs, oldest first, to the end of `out`.
    pub fn take_jobs(&mut self, out: &mut Vec<NavJob>) {
        self.jobs.take(out);
    }

    /// Takes the result of the outstanding reroute: the [`NavJob`] of
    /// `generation` and `seq`. `Ok`
    /// replaces the route (generation + 1, matching starts again at the
    /// route's start, [`NavStatus::OnRoute`]). `Err` sets
    /// [`NavStatus::OffRoute`]; a later away fix retries (see the module
    /// docs). The `Err` of a reroute asked by [`Self::toggle_tolls`] reverts
    /// the toggle instead: the options the route was computed with restored,
    /// [`NavStatus::OnRoute`] on the same route, a new `TollAlternative` queued. A result for another generation or another job, or with no
    /// reroute outstanding (none queued, already answered, or cancelled by
    /// a fix back on the route), changes nothing. Returns whether the route
    /// was replaced.
    pub fn accept_reroute(
        &mut self,
        generation: u32,
        seq: u32,
        result: Result<Route, RouteError>,
    ) -> bool {
        if generation != self.generation || self.reroute_outstanding != Some(seq) {
            return false;
        }
        self.reroute_outstanding = None;
        let forced = core::mem::take(&mut self.reroute_forced);
        match result {
            Ok(route) => {
                self.switch_route(route);
                true
            }
            Err(_) if forced => {
                // The toggle reverts: the car still follows this route,
                // with the options it was computed with (a double toggle
                // must not flip them).
                self.trip.options = self.route_options;
                self.state.status = NavStatus::OnRoute;
                self.retry_at_ms = None;
                self.queue_toll_alternative();
                false
            }
            Err(_) => {
                self.state.status = NavStatus::OffRoute;
                self.retry_at_ms = Some(
                    self.last_fix_ms
                        .unwrap_or(0)
                        .saturating_add(REROUTE_RETRY_MS),
                );
                false
            }
        }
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

    /// Takes the route from wrong exit `exit` of maneuver `maneuver`. Kept
    /// when `generation` is current, `maneuver` is the pending junction (see
    /// the module docs) and `result` is `Ok`; a route for another junction
    /// is dropped first, one for the same exit replaced. Refused when
    /// [`MAX_WRONG_EXITS`] routes of the junction are kept already, and
    /// while a reroute asked by the toll toggle is outstanding (the route was
    /// asked with the old options). Returns whether it was kept.
    pub fn accept_ready(
        &mut self,
        generation: u32,
        maneuver: u32,
        exit: GraphId,
        result: Result<Route, RouteError>,
    ) -> bool {
        if generation != self.generation
            || self.pending_junction != Some(maneuver)
            || self.reroute_forced
        {
            return false;
        }
        let Ok(route) = result else {
            return false;
        };
        if self.ready.first().is_some_and(|r| r.maneuver != maneuver) {
            self.drop_ready();
        }
        let line = RouteLine::new(&route.shape);
        let ready = Ready {
            maneuver,
            exit,
            route,
            line,
        };
        if let Some(slot) = self.ready.iter_mut().find(|r| r.exit == exit) {
            *slot = ready;
            // The last fix was matched on the route this one replaces.
            if self.switch_candidate == Some(exit) {
                self.switch_candidate = None;
            }
        } else if self.ready.len() < MAX_WRONG_EXITS {
            self.ready.push(ready);
        } else {
            return false;
        }
        self.set_ready_count();
        true
    }

    /// Takes the result of the outstanding `TollAlternative` (its
    /// `generation` and `seq`): an `Ok` is kept for
    /// [`Self::toggle_tolls`]. Anything else changes nothing. Returns
    /// whether it was kept.
    pub fn accept_toll_alternative(
        &mut self,
        generation: u32,
        seq: u32,
        result: Result<Route, RouteError>,
    ) -> bool {
        if generation != self.generation || self.toll_outstanding != Some(seq) {
            return false;
        }
        self.toll_outstanding = None;
        match result {
            Ok(route) => {
                self.toll_alt = Some(route);
                true
            }
            Err(_) => false,
        }
    }

    /// Flips the trip's toll toggle. With the alternative kept and the car
    /// on it (see the module docs; always before any fix), switches to it at
    /// once (as a reroute's result does, but matched where the last fix is)
    /// and returns true. Otherwise drops the alternative, queues a reroute
    /// with the new options from the last fix (the route's start before
    /// any), sets [`NavStatus::Rerouting`] until its result
    /// ([`Self::accept_reroute`]) and returns false; a fix on the route does
    /// not cancel that reroute, and its failure reverts the toggle. After
    /// arrival, only flips the toggle.
    pub fn toggle_tolls(&mut self) -> bool {
        let options = &mut self.trip.options;
        options.tolls_allowed = !options.tolls_allowed;
        if self.state.status == NavStatus::Arrived {
            return false;
        }
        if let Some(alt) = self.toll_alt.take() {
            let line = RouteLine::new(&alt.shape);
            let Some(last) = self.last_pos else {
                // Before any fix the car is at the start of both.
                self.switch_to(alt, line);
                return true;
            };
            // The whole line: the car may be far along the trip.
            let p = line.project(last.pos, 0.0, line.length_m(), last.heading);
            let on_it = p.filter(|p| {
                p.distance_m <= OFF_ROUTE_MIN_M.max(last.accuracy_m)
                    && last.heading.is_none_or(|h| {
                        line::angle_between(h, p.bearing_deg) <= OFF_ROUTE_HEADING_DEG
                    })
            });
            if let Some(p) = on_it {
                self.switch_to(alt, line);
                self.match_at(&p, self.last_fix_ms.unwrap_or(0));
                return true;
            }
        }
        // Whatever comes back for the old options is refused.
        self.toll_outstanding = None;
        self.jobs.cancel(|k| {
            matches!(
                k,
                NavJobKind::TollAlternative { .. } | NavJobKind::Junction { .. }
            )
        });
        self.drop_ready();
        self.junction_queued = None;
        let start = self
            .route
            .shape
            .first()
            .map(|&p| (p, self.line.start_bearing()));
        let last = self.last_pos.map(|l| (l.pos, l.heading));
        let Some((from, bearing_deg)) = last.or(start) else {
            return false;
        };
        let seq = self.jobs.push(
            self.generation,
            NavJobKind::Reroute {
                from,
                bearing_deg,
                options: self.trip.options,
            },
        );
        self.reroute_outstanding = Some(seq);
        self.reroute_forced = true;
        self.retry_at_ms = None;
        self.state.status = NavStatus::Rerouting;
        false
    }

    /// The trip's options (the toll toggle included).
    pub fn options(&self) -> RouteOptions {
        self.trip.options
    }

    /// Counts an away fix: queues a reroute after [`OFF_ROUTE_FIXES`] in a
    /// row, or after [`REROUTE_RETRY_MS`] when a reroute failed.
    fn away(&mut self, fix: &Fix, heading: Option<f32>) {
        self.away_fixes = self.away_fixes.saturating_add(1);
        let due = match self.state.status {
            NavStatus::OnRoute => self.away_fixes >= OFF_ROUTE_FIXES,
            NavStatus::OffRoute => self.retry_at_ms.is_none_or(|t| fix.time_ms >= t),
            NavStatus::Rerouting | NavStatus::Arrived => false,
        };
        if !due {
            return;
        }
        let seq = self.jobs.push(
            self.generation,
            NavJobKind::Reroute {
                from: fix.pos,
                bearing_deg: heading,
                options: self.trip.options,
            },
        );
        self.reroute_outstanding = Some(seq);
        self.retry_at_ms = None;
        self.state.status = NavStatus::Rerouting;
    }

    /// Replaces the route: generation + 1, no match yet, counters reset,
    /// [`NavStatus::OnRoute`], jobs of older generations, ready routes and
    /// the toll alternative dropped, a new `TollAlternative` queued.
    fn switch_route(&mut self, route: Route) {
        let line = RouteLine::new(&route.shape);
        self.switch_to(route, line);
    }

    /// [`Self::switch_route`] with the line already built (allocates
    /// nothing but the job).
    fn switch_to(&mut self, route: Route, line: RouteLine) {
        self.line = line;
        self.route = route;
        // Every route switched to was asked with the trip's options as they
        // stand: a toggle replaces any outstanding reroute, and drops the
        // ready routes and the alternative of the old options.
        self.route_options = self.trip.options;
        self.generation = self.generation.wrapping_add(1);
        self.state.status = NavStatus::OnRoute;
        self.state.matched = None;
        self.away_fixes = 0;
        self.reroute_outstanding = None;
        self.reroute_forced = false;
        self.retry_at_ms = None;
        self.jobs.keep_generation(self.generation);
        self.drop_ready();
        self.junction_queued = None;
        self.toll_alt = None;
        self.set_progress(0.0, 0);
        self.pending_junction = self.next_decision(0.0);
        self.queue_toll_alternative();
    }

    /// The instant switch (see the module docs): when `fix`, heading
    /// `heading`, is on the ready route the fix before was on, switches to it
    /// and returns true; otherwise keeps the route it is on (if any) for the
    /// next fix. `route_m` is the fix's distance to the route.
    fn switch_to_ready(&mut self, fix: &Fix, heading: Option<f32>, route_m: f64) -> bool {
        let Some(heading) = heading else {
            self.switch_candidate = None;
            return false;
        };
        let accuracy = f64::from(fix.accuracy_m);
        let near = READY_NEAR_M.max(accuracy);
        let margin = SWITCH_MARGIN_M.max(accuracy / 2.0);
        let mut best: Option<(usize, Projection)> = None;
        for (i, r) in self.ready.iter().enumerate() {
            let Some(q) = r.line.project(fix.pos, 0.0, READY_MATCH_M, Some(heading)) else {
                continue;
            };
            let on_it = q.along_m >= READY_MIN_ALONG_M
                && q.distance_m <= near
                && line::angle_between(heading, q.bearing_deg) <= OFF_ROUTE_HEADING_DEG
                && route_m - q.distance_m >= margin;
            if on_it
                && best
                    .as_ref()
                    .is_none_or(|(_, b)| q.distance_m < b.distance_m)
            {
                best = Some((i, q));
            }
        }
        let Some((i, q)) = best else {
            self.switch_candidate = None;
            return false;
        };
        let exit = self.ready[i].exit;
        if self.switch_candidate != Some(exit) {
            self.switch_candidate = Some(exit);
            return false;
        }
        let r = self.ready.swap_remove(i);
        self.switch_to(r.route, r.line);
        self.match_at(&q, fix.time_ms);
        true
    }

    /// Matches the car at `p` on the route (just switched to) at fix time
    /// `time_ms`: progress and pending junction from there.
    fn match_at(&mut self, p: &Projection, time_ms: u64) {
        self.last_match_ms = time_ms;
        self.state.matched = Some(MatchedPos {
            pos: p.point,
            shape_index: p.segment,
            along_m: p.along_m,
        });
        self.set_progress(p.along_m, p.segment);
        self.pending_junction = self.next_decision(p.along_m);
    }

    /// After a match `along_m` metres along: drops ready routes past their
    /// junction, moves the pending junction and queues its job when near.
    fn junction_work(&mut self, along_m: f64, speed_mps: f64) {
        if let Some(r) = self.ready.first()
            && along_m >= self.maneuver_along(r.maneuver) + READY_MATCH_M
        {
            self.drop_ready();
        }
        self.pending_junction = self.next_decision(along_m);
        // Routed now, a junction's routes would have the toggle's old options.
        if self.reroute_forced {
            return;
        }
        let Some(m) = self.pending_junction else {
            return;
        };
        let lead = PRECOMPUTE_MIN_M.max(speed_mps * PRECOMPUTE_LEAD_S);
        if self.junction_queued != Some(m) && self.maneuver_along(m) - along_m <= lead {
            self.jobs
                .push(self.generation, NavJobKind::Junction { maneuver: m });
            self.junction_queued = Some(m);
        }
    }

    /// The first decision maneuver after `along_m` metres.
    fn next_decision(&self, along_m: f64) -> Option<u32> {
        let line = &self.line;
        let ms = &self.route.maneuvers;
        let next = ms.partition_point(|m| line.along_of_index(m.shape_index) <= along_m);
        let i = (next..ms.len()).find(|&i| is_decision(ms[i].kind))?;
        u32::try_from(i).ok()
    }

    /// Metres from the start to maneuver `m` (the end when out of range).
    fn maneuver_along(&self, m: u32) -> f64 {
        let shape_index = usize::try_from(m)
            .ok()
            .and_then(|i| self.route.maneuvers.get(i))
            .map_or(u32::MAX, |m| m.shape_index);
        self.line.along_of_index(shape_index)
    }

    /// Queues the trip with the toll toggle flipped, from the route's start.
    fn queue_toll_alternative(&mut self) {
        self.toll_outstanding = None;
        let Some(&from) = self.route.shape.first() else {
            return;
        };
        let mut options = self.trip.options;
        options.tolls_allowed = !options.tolls_allowed;
        let seq = self.jobs.push(
            self.generation,
            NavJobKind::TollAlternative {
                from,
                bearing_deg: self.line.start_bearing(),
                options,
            },
        );
        self.toll_outstanding = Some(seq);
    }

    /// Drops the ready routes, and the fix counted toward a switch to one.
    fn drop_ready(&mut self) {
        self.ready.clear();
        self.switch_candidate = None;
        self.set_ready_count();
    }

    fn set_ready_count(&mut self) {
        self.state.ready_routes = u8::try_from(self.ready.len()).unwrap_or(u8::MAX);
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
    !fix.is_usable() || last_fix_ms.is_some_and(|t| fix.time_ms < t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::LonLat;
    use crate::routing::testgraph::{TestGraph, offset};
    use crate::routing::{
        Graph, GraphId, ManeuverKind, Route, RouteError, RouteOptions, RouteRequest, RouteType,
        RoutingSection, SearchScratch, route, route_from_edge,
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
        // 300 m to the side of the last 30 m, then of the end itself: never
        // arrives. Beyond the off-route ceiling, so the third goes off route
        // even with the route's heading.
        for (i, along) in [1480.0, 1490.0, 1500.0].into_iter().enumerate() {
            let t = 1400.0 / 14.0 + 10.0 * (i as f64 + 1.0);
            let f = fix_on(s.route(), along, 300.0, 14.0, None, t);
            let st = s.update(&f);
            let want = if i < 2 {
                NavStatus::OnRoute
            } else {
                NavStatus::Rerouting
            };
            assert_eq!(st.status, want, "300 m off at {along} m");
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

    /// Takes the pending jobs and keeps the `Reroute` ones.
    fn take_reroutes(s: &mut NavSession) -> Vec<NavJob> {
        let mut jobs = Vec::new();
        s.take_jobs(&mut jobs);
        jobs.retain(|j| matches!(j.kind, NavJobKind::Reroute { .. }));
        jobs
    }

    /// Takes the pending jobs: exactly one `Reroute`; returns its `seq`.
    fn one_reroute(s: &mut NavSession) -> u32 {
        let jobs = take_reroutes(s);
        assert_eq!(jobs.len(), 1, "one reroute");
        jobs[0].seq
    }

    /// A fix `side_m` to the right of the route at `along_m`, heading
    /// `turn_deg` clockwise from the route's bearing there, at `t` seconds.
    /// Accuracy 5 m.
    fn off_fix(r: &Route, along_m: f64, side_m: f64, turn_deg: f32, speed: f32, t: f64) -> Fix {
        let bearing = along_route(r, along_m).1;
        fix_on(r, along_m, side_m, speed, Some(bearing + turn_deg), t)
    }

    /// Drives the first 300 m at 14 m/s from `t0` seconds; returns the time
    /// of the last fix.
    fn drive_300(s: &mut NavSession, t0: f64) -> f64 {
        let mut t = t0;
        for along in [0.0, 100.0, 200.0, 300.0] {
            t = t0 + along / 14.0;
            let f = fix_on(s.route(), along, 3.0, 14.0, None, t);
            assert_eq!(s.update(&f).status, NavStatus::OnRoute, "at {along} m");
        }
        t
    }

    /// Drives 300 m from `t0`, then three fixes 80 m off heading 90° away
    /// at 14 m/s, a second apart: `Rerouting`. Returns the time of the third.
    fn go_off_route(s: &mut NavSession, t0: f64) -> f64 {
        let t = drive_300(s, t0);
        for i in 1..=3 {
            let along = 300.0 + 14.0 * f64::from(i);
            let f = off_fix(s.route(), along, 80.0, 90.0, 14.0, t + f64::from(i));
            s.update(&f);
        }
        assert_eq!(s.state().status, NavStatus::Rerouting);
        t + 3.0
    }

    #[test]
    fn three_far_fixes_go_off_route() {
        let mut s = l_session();
        let t = drive_300(&mut s, 0.0);
        let mut last = None;
        for i in 1..=3 {
            let along = 300.0 + 14.0 * f64::from(i);
            let f = off_fix(s.route(), along, 80.0, 90.0, 14.0, t + f64::from(i));
            let st = s.update(&f);
            let want = if i < 3 {
                NavStatus::OnRoute
            } else {
                NavStatus::Rerouting
            };
            assert_eq!(st.status, want, "after {i} away fixes");
            // The match stays at the last good one.
            assert!((along_of(&st) - 300.0).abs() < 5.0, "{}", along_of(&st));
            if i < 3 {
                assert!(take_reroutes(&mut s).is_empty(), "after {i} away fixes");
            }
            last = Some(f);
        }
        let last = last.unwrap();
        let jobs = take_reroutes(&mut s);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].generation, s.generation());
        let NavJobKind::Reroute {
            from,
            bearing_deg,
            options,
        } = jobs[0].kind
        else {
            unreachable!("filtered on Reroute")
        };
        assert!(from == last.pos, "the reroute starts at the third fix");
        assert_eq!(bearing_deg, Some(last.bearing_deg));
        assert_eq!(options, s.trip().options);
        // Still away: no second job while the first is outstanding.
        for i in 4..=8 {
            let along = 300.0 + 14.0 * f64::from(i);
            let f = off_fix(s.route(), along, 80.0, 90.0, 14.0, t + f64::from(i));
            assert_eq!(s.update(&f).status, NavStatus::Rerouting, "fix {i}");
        }
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn near_fixes_never_go_off_route() {
        let mut s = l_session();
        let t = drive_300(&mut s, 0.0);
        for i in 1..=10 {
            let along = 300.0 + 14.0 * f64::from(i);
            let f = off_fix(s.route(), along, 35.0, 90.0, 14.0, t + f64::from(i));
            assert_eq!(s.update(&f).status, NavStatus::OnRoute, "fix {i}");
        }
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn accuracy_widens_threshold() {
        for (side_m, want) in [(44.0, NavStatus::OnRoute), (46.0, NavStatus::Rerouting)] {
            let mut s = l_session();
            let t = drive_300(&mut s, 0.0);
            for i in 1..=3 {
                let along = 300.0 + 14.0 * f64::from(i);
                let mut f = off_fix(s.route(), along, side_m, 90.0, 14.0, t + f64::from(i));
                f.accuracy_m = 45.0;
                s.update(&f);
            }
            assert_eq!(s.state().status, want, "{side_m} m off");
            let jobs = take_reroutes(&mut s).len();
            assert_eq!(
                jobs,
                usize::from(want == NavStatus::Rerouting),
                "{side_m} m off"
            );
        }
    }

    #[test]
    fn parallel_heading_is_not_off_route() {
        let mut s = l_session();
        let t = drive_300(&mut s, 0.0);
        for i in 1..=5 {
            let along = 300.0 + 20.0 * f64::from(i);
            let f = off_fix(s.route(), along, 60.0, 0.0, 20.0, t + f64::from(i));
            assert_eq!(s.update(&f).status, NavStatus::OnRoute, "fix {i}");
        }
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn far_parallel_road_goes_off_route() {
        // A road 200 m to the side running the same way: beyond the
        // ceiling, away whatever the heading.
        let mut s = l_session();
        let t = drive_300(&mut s, 0.0);
        for i in 1..=3 {
            let along = 300.0 + 25.0 * f64::from(i);
            let f = off_fix(s.route(), along, 200.0, 0.0, 25.0, t + f64::from(i));
            let st = s.update(&f);
            let want = if i < 3 {
                NavStatus::OnRoute
            } else {
                NavStatus::Rerouting
            };
            assert_eq!(st.status, want, "after {i} far fixes");
            let along = along_of(&st);
            assert!(
                (along - 300.0).abs() < 5.0,
                "far fix {i} moved the match to {along} m"
            );
            if i < 3 {
                assert!(take_reroutes(&mut s).is_empty(), "after {i} far fixes");
            }
        }
        assert_eq!(take_reroutes(&mut s).len(), 1, "one reroute");
    }

    #[test]
    fn near_fork_branch_within_ceiling_stays() {
        // 120 m to the side, same heading: within the ceiling, so the
        // heading rule keeps it on route (a branch of a fork running
        // alongside before it parts).
        let mut s = l_session();
        let t = drive_300(&mut s, 0.0);
        for i in 1..=5 {
            let along = 300.0 + 25.0 * f64::from(i);
            let f = off_fix(s.route(), along, 120.0, 0.0, 25.0, t + f64::from(i));
            assert_eq!(s.update(&f).status, NavStatus::OnRoute, "fix {i}");
        }
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn slow_fixes_skip_heading() {
        let mut s = l_session();
        let t = drive_300(&mut s, 0.0);
        for i in 1..=3 {
            let along = 300.0 + f64::from(i);
            let f = off_fix(s.route(), along, 80.0, 0.0, 1.0, t + f64::from(i));
            s.update(&f);
        }
        assert_eq!(s.state().status, NavStatus::Rerouting);
        let jobs = take_reroutes(&mut s);
        assert_eq!(jobs.len(), 1);
        let NavJobKind::Reroute { bearing_deg, .. } = jobs[0].kind else {
            unreachable!("filtered on Reroute")
        };
        assert_eq!(bearing_deg, None, "a bearing at 1 m/s is not trusted");
    }

    #[test]
    fn poor_accuracy_holds() {
        let mut s = l_session();
        let t = drive_300(&mut s, 0.0);
        let before = s.state();
        for i in 1..=5 {
            let along = 300.0 + 14.0 * f64::from(i);
            let mut f = off_fix(s.route(), along, 200.0, 90.0, 14.0, t + f64::from(i));
            f.accuracy_m = 60.0;
            let st = s.update(&f);
            assert_eq!(st.status, NavStatus::OnRoute, "fix {i}");
            assert!(st.matched == before.matched, "fix {i} moved the match");
        }
        assert!(take_reroutes(&mut s).is_empty());
        // Held fixes neither count nor reset: two away, a held one on the
        // route, a third away.
        for i in 6..=7 {
            let along = 300.0 + 14.0 * f64::from(i);
            let f = off_fix(s.route(), along, 80.0, 90.0, 14.0, t + f64::from(i));
            assert_eq!(s.update(&f).status, NavStatus::OnRoute, "fix {i}");
        }
        let mut f = fix_on(s.route(), 400.0, 3.0, 14.0, None, t + 8.0);
        f.accuracy_m = 60.0;
        assert_eq!(s.update(&f).status, NavStatus::OnRoute);
        let f = off_fix(s.route(), 420.0, 80.0, 90.0, 14.0, t + 9.0);
        assert_eq!(s.update(&f).status, NavStatus::Rerouting);
    }

    #[test]
    fn single_jump_is_ignored() {
        let mut s = l_session();
        let mut t = drive_300(&mut s, 0.0);
        let mut along = 300.0;
        // Jump, back, jump twice, back, jump twice, back.
        for (i, jumps) in [1, 2, 2].into_iter().enumerate() {
            for _ in 0..jumps {
                along += 14.0;
                t += 1.0;
                let mut f = off_fix(s.route(), along, 50.0, 90.0, 14.0, t);
                f.accuracy_m = 15.0;
                let st = s.update(&f);
                assert_eq!(st.status, NavStatus::OnRoute, "jump in round {i}");
            }
            along += 14.0;
            t += 1.0;
            let f = fix_on(s.route(), along, 3.0, 14.0, None, t);
            let st = s.update(&f);
            assert_eq!(st.status, NavStatus::OnRoute, "back in round {i}");
            assert!((along_of(&st) - along).abs() < 5.0, "{}", along_of(&st));
        }
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn reroute_result_switches_route() {
        let mut s = l_session();
        let t = go_off_route(&mut s, 0.0);
        let seq = one_reroute(&mut s);
        let g = s.generation();
        let r2 = out_and_back(500);
        assert!(s.accept_reroute(g, seq, Ok(r2.clone())));
        assert_eq!(s.generation(), g + 1);
        let st = s.state();
        assert_eq!(st.generation, g + 1);
        assert_eq!(st.status, NavStatus::OnRoute);
        assert!(st.matched.is_none(), "matching restarts on the new route");
        assert!(*s.route() == r2, "the route is replaced");
        let f = fix_on(s.route(), 100.0, 3.0, 14.0, None, t + 1.0);
        let st = s.update(&f);
        assert_eq!(st.status, NavStatus::OnRoute);
        assert_eq!(st.generation, g + 1);
        assert!((along_of(&st) - 100.0).abs() < 5.0, "{}", along_of(&st));
        assert!(
            (st.remaining_m - (r2.length_m - 100.0)).abs() < 5.0,
            "{} left",
            st.remaining_m
        );
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn stale_reroute_is_ignored() {
        // Nothing outstanding.
        let mut s = l_session();
        assert!(!s.accept_reroute(0, 0, Ok(l_route())));
        assert!(!s.accept_reroute(0, 0, Err(RouteError::NoRoute)));
        assert_eq!(s.generation(), 0);
        assert_eq!(s.state().status, NavStatus::OnRoute);
        // Off route on generation 0, switched to generation 1, off again.
        let t = go_off_route(&mut s, 0.0);
        let seq = one_reroute(&mut s);
        assert!(s.accept_reroute(0, seq, Ok(out_and_back(500))));
        let t = go_off_route(&mut s, t + 1.0);
        let jobs = take_reroutes(&mut s);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].generation, 1);
        let seq = jobs[0].seq;
        // A result for generation 0, or for another job, is refused.
        assert!(!s.accept_reroute(0, seq, Ok(l_route())));
        assert!(!s.accept_reroute(0, seq, Err(RouteError::NoRoute)));
        assert!(!s.accept_reroute(1, seq.wrapping_add(1), Ok(l_route())));
        assert!(!s.accept_reroute(1, seq.wrapping_sub(1), Err(RouteError::NoRoute)));
        assert_eq!(s.generation(), 1);
        assert_eq!(s.state().status, NavStatus::Rerouting);
        // The first for generation 1 is taken, a second is refused.
        assert!(s.accept_reroute(1, seq, Ok(l_route())));
        assert_eq!(s.generation(), 2);
        assert!(!s.accept_reroute(1, seq, Ok(out_and_back(500))));
        assert!(!s.accept_reroute(1, seq, Err(RouteError::NoRoute)));
        assert_eq!(s.generation(), 2);
        assert_eq!(s.state().status, NavStatus::OnRoute);
        assert!(*s.route() == l_route(), "the route is the accepted one");
        let f = fix_on(s.route(), 50.0, 3.0, 14.0, None, t + 1.0);
        assert_eq!(s.update(&f).status, NavStatus::OnRoute);
    }

    #[test]
    fn failed_reroute_retries_after_5_s() {
        let mut s = l_session();
        let t = go_off_route(&mut s, 0.0);
        let seq = one_reroute(&mut s);
        let g = s.generation();
        assert!(
            !s.accept_reroute(g, seq, Err(RouteError::NoRoute)),
            "a failed reroute replaces nothing"
        );
        assert_eq!(s.state().status, NavStatus::OffRoute);
        assert_eq!(s.generation(), g);
        // Still away 4 s later: no job yet.
        let f = off_fix(s.route(), 400.0, 80.0, 90.0, 14.0, t + 4.0);
        assert_eq!(s.update(&f).status, NavStatus::OffRoute);
        assert!(take_reroutes(&mut s).is_empty(), "4 s after the failure");
        // 5 s later: one new reroute.
        let f = off_fix(s.route(), 414.0, 80.0, 90.0, 14.0, t + 5.0);
        assert_eq!(s.update(&f).status, NavStatus::Rerouting);
        let jobs = take_reroutes(&mut s);
        assert_eq!(jobs.len(), 1, "5 s after the failure");
        assert_eq!(jobs[0].generation, g);
        assert!(jobs[0].seq != seq, "a new request");
        assert!(!s.accept_reroute(g, seq, Ok(out_and_back(500))));
        assert!(s.accept_reroute(g, jobs[0].seq, Ok(out_and_back(500))));
        assert_eq!(s.generation(), g + 1);
    }

    #[test]
    fn back_on_route_cancels_reroute() {
        // The job taken by the host, or still pending.
        for taken in [true, false] {
            let mut s = l_session();
            let t = go_off_route(&mut s, 0.0);
            if taken {
                one_reroute(&mut s);
            }
            let g = s.generation();
            let f = fix_on(s.route(), 400.0, 3.0, 14.0, None, t + 1.0);
            let st = s.update(&f);
            assert_eq!(st.status, NavStatus::OnRoute, "taken {taken}");
            assert!((along_of(&st) - 400.0).abs() < 5.0, "{}", along_of(&st));
            assert!(take_reroutes(&mut s).is_empty(), "taken {taken}");
            // Whatever its seq (only a few jobs were queued).
            for seq in 0..8 {
                assert!(
                    !s.accept_reroute(g, seq, Ok(out_and_back(500))),
                    "taken {taken}, seq {seq}"
                );
            }
            assert_eq!(s.generation(), g);
            assert!(*s.route() == l_route(), "the route is kept");
            // The away count starts again: two away fixes stay on route.
            for i in 1..=2 {
                let along = 400.0 + 14.0 * f64::from(i);
                let f = off_fix(s.route(), along, 80.0, 90.0, 14.0, t + 1.0 + f64::from(i));
                assert_eq!(s.update(&f).status, NavStatus::OnRoute, "fix {i}");
            }
        }
        // Back from OffRoute (after a failed reroute) too.
        let mut s = l_session();
        let t = go_off_route(&mut s, 0.0);
        let seq = one_reroute(&mut s);
        assert!(!s.accept_reroute(0, seq, Err(RouteError::NoRoute)));
        assert_eq!(s.state().status, NavStatus::OffRoute);
        let f = fix_on(s.route(), 400.0, 3.0, 14.0, None, t + 1.0);
        assert_eq!(s.update(&f).status, NavStatus::OnRoute);
        // No retry once back.
        let f = off_fix(s.route(), 414.0, 80.0, 90.0, 14.0, t + 10.0);
        assert_eq!(s.update(&f).status, NavStatus::OnRoute);
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn late_result_of_a_cancelled_reroute_is_refused() {
        let mut s = l_session();
        let t = go_off_route(&mut s, 0.0);
        let g = s.generation();
        let a = one_reroute(&mut s);
        // Back on the route: A is cancelled. Away again: B, same generation.
        let f = fix_on(s.route(), 400.0, 3.0, 14.0, None, t + 1.0);
        assert_eq!(s.update(&f).status, NavStatus::OnRoute);
        for i in 1..=3 {
            let along = 400.0 + 14.0 * f64::from(i);
            let f = off_fix(s.route(), along, 80.0, 90.0, 14.0, t + 1.0 + f64::from(i));
            s.update(&f);
        }
        assert_eq!(s.state().status, NavStatus::Rerouting);
        let b = one_reroute(&mut s);
        assert_eq!(s.generation(), g);
        assert!(a != b, "B is a new request");
        // A's late results change nothing.
        assert!(!s.accept_reroute(g, a, Ok(out_and_back(500))));
        assert!(!s.accept_reroute(g, a, Err(RouteError::NoRoute)));
        assert_eq!(s.state().status, NavStatus::Rerouting);
        assert_eq!(s.generation(), g);
        assert!(*s.route() == l_route(), "the route is kept");
        // B's result is taken.
        let r2 = out_and_back(500);
        assert!(s.accept_reroute(g, b, Ok(r2.clone())));
        assert_eq!(s.generation(), g + 1);
        assert!(*s.route() == r2, "B's route");
    }

    /// Drives the L route to 45 m before its end at 20 m/s; returns the
    /// time of the last fix and the route's length.
    fn near_the_end(s: &mut NavSession) -> (f64, f64) {
        let st = drive(s, &[0.0, 300.0, 600.0, 900.0, 1200.0, 1455.0], 20.0);
        assert_eq!(st.status, NavStatus::OnRoute, "45 m before the end");
        (1455.0 / 20.0, s.route().length_m)
    }

    #[test]
    fn arrives_stopped_past_the_end() {
        let mut s = l_session();
        let (t, end) = near_the_end(&mut s);
        // Stopped 60 m past the end: away (no heading), yet arrived.
        let f = fix_on(s.route(), end + 60.0, 0.0, 0.0, None, t + 10.0);
        assert_eq!(s.update(&f).status, NavStatus::Arrived);
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn arrives_turned_past_the_end() {
        let mut s = l_session();
        let (t, end) = near_the_end(&mut s);
        // 70 m past the end, turned 90° into a side road at 3 m/s.
        let f = off_fix(s.route(), end + 70.0, 0.0, 90.0, 3.0, t + 30.0);
        assert_eq!(s.update(&f).status, NavStatus::Arrived);
        assert!(take_reroutes(&mut s).is_empty());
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
        let job = NavJob {
            generation: 3,
            seq: 7,
            kind: NavJobKind::Reroute {
                from: f.pos,
                bearing_deg: Some(90.0),
                options: RouteOptions::ALLOW_ALL,
            },
        };
        let text = alloc::format!("{job:?}");
        assert!(text.contains("<hidden>") && text.contains("Reroute"));
        assert!(!leaks(&text, f.pos), "a position leaked");
    }

    /// Takes every pending job.
    fn take_all(s: &mut NavSession) -> Vec<NavJob> {
        let mut jobs = Vec::new();
        s.take_jobs(&mut jobs);
        jobs
    }

    /// The maneuvers of the `Junction` jobs among `jobs`.
    fn junctions(jobs: &[NavJob]) -> Vec<u32> {
        jobs.iter()
            .filter_map(|j| match j.kind {
                NavJobKind::Junction { maneuver } => Some(maneuver),
                _ => None,
            })
            .collect()
    }

    /// The `TollAlternative` jobs among `jobs`: (generation, seq, from,
    /// bearing, options).
    fn tolls(jobs: &[NavJob]) -> Vec<(u32, u32, LonLat, Option<f32>, RouteOptions)> {
        jobs.iter()
            .filter_map(|j| match j.kind {
                NavJobKind::TollAlternative {
                    from,
                    bearing_deg,
                    options,
                } => Some((j.generation, j.seq, from, bearing_deg, options)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn junction_job_at_15_s_or_150_m() {
        // The right turn is 1000 m along. 20 m/s: 300 m lead; 5 m/s: 150 m.
        for (speed, alongs) in [
            (20.0, &[0.0, 200.0, 400.0, 600.0, 680.0, 710.0][..]),
            (5.0, &[0.0, 200.0, 400.0, 600.0, 800.0, 840.0, 855.0][..]),
        ] {
            let mut s = l_session();
            take_all(&mut s);
            for (i, &along) in alongs.iter().enumerate() {
                drive(&mut s, &[along], speed);
                let got = junctions(&take_all(&mut s));
                let want: &[u32] = if i + 1 == alongs.len() { &[1] } else { &[] };
                assert_eq!(got, want, "{speed} m/s, {} m before", 1000.0 - along);
            }
        }
    }

    /// A staircase: 1 km east, right, 100 m south, left, 1 km east. Stubs
    /// carry on east at the first turn and south at the second.
    fn staircase() -> Route {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let j1 = t.node_at(at(1000.0, 0.0));
        let j2 = t.node_at(at(1000.0, -100.0));
        let d = t.node_at(at(2000.0, -100.0));
        let s1 = t.node_at(at(1100.0, 0.0));
        let s2 = t.node_at(at(1000.0, -200.0));
        t.way(a, j1);
        t.way(j1, j2);
        t.way(j2, d);
        t.way(j1, s1);
        t.way(j2, s2);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let req = RouteRequest {
            origin: at(0.0, 3.0),
            destination: at(1900.0, -97.0),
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
                ManeuverKind::Left,
                ManeuverKind::Arrive
            ]
        );
        r
    }

    #[test]
    fn one_junction_at_a_time() {
        let mut s = NavSession::new(staircase(), trip(at(1900.0, -100.0)));
        take_all(&mut s);
        // 14 m/s: 210 m lead. At 900 m both turns (1000 m, 1100 m) are
        // within it; only the first is queued.
        let steps: [(f64, &[u32]); 7] = [
            (0.0, &[]),
            (300.0, &[]),
            (600.0, &[]),
            (900.0, &[1]),
            (920.0, &[]),
            (950.0, &[]),
            (1020.0, &[2]),
        ];
        for (along, want) in steps {
            drive(&mut s, &[along], 14.0);
            assert_eq!(junctions(&take_all(&mut s)), want, "at {along} m");
        }
        drive(&mut s, &[1050.0, 1090.0], 14.0);
        assert!(junctions(&take_all(&mut s)).is_empty(), "the second, once");
    }

    /// A block: A (0, 0) east to J (1000, 0); at J the route turns right to
    /// S (1000, -600), and roads carry on east to E (1500, 0) and north to
    /// (1000, 500). E, SE (1500, -600) and S close the block. The route ends
    /// 100 m north of S.
    fn block() -> (Vec<u8>, Route) {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let j = t.node_at(at(1000.0, 0.0));
        let e = t.node_at(at(1500.0, 0.0));
        let n = t.node_at(at(1000.0, 500.0));
        let s = t.node_at(at(1000.0, -600.0));
        let se = t.node_at(at(1500.0, -600.0));
        t.way(a, j);
        t.way(j, e);
        t.way(j, n);
        t.way(j, s);
        t.way(e, se);
        t.way(se, s);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let req = RouteRequest {
            origin: at(0.0, 3.0),
            destination: block_dest(),
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        };
        let r = route(&sec, &req, &mut SearchScratch::new()).expect("a route");
        assert_eq!(r.maneuvers[1].kind, ManeuverKind::Right);
        (bytes, r)
    }

    fn block_dest() -> LonLat {
        at(1003.0, -500.0)
    }

    /// The block's wrong exit east at the turn and the route from it.
    fn east_exit(bytes: &[u8], r: &Route) -> (GraphId, Route) {
        exit_to(bytes, r, at(1500.0, 0.0))
    }

    /// The block's wrong exit at the turn that ends at `end`, and the route
    /// from it.
    fn exit_to(bytes: &[u8], r: &Route, end: LonLat) -> (GraphId, Route) {
        let sec = RoutingSection::open(bytes).unwrap();
        let mut g = Graph::new(&sec);
        let exits = wrong_exits(&mut g, r, 1);
        let exit = exits
            .into_iter()
            .find(|&e| {
                let to = g.edge(e).unwrap().end;
                let p = g.node(to).unwrap().pos;
                (p.lon - end.lon).abs() < 1e-6 && (p.lat - end.lat).abs() < 1e-6
            })
            .expect("the exit");
        let ready = route_from_edge(
            &sec,
            exit,
            block_dest(),
            RouteType::Fastest,
            RouteOptions::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("a route from the exit");
        (exit, ready)
    }

    /// A block session driven to 100 m before the turn at 12 m/s, with the
    /// east exit's route ready. Returns the session, the ready route and
    /// the time of the last fix.
    fn block_ready() -> (NavSession, Route, f64) {
        let (bytes, r) = block();
        let (exit, ready) = east_exit(&bytes, &r);
        let mut s = NavSession::new(r, trip(block_dest()));
        drive(&mut s, &[0.0, 300.0, 600.0, 900.0], 12.0);
        assert_eq!(junctions(&take_all(&mut s)), [1]);
        let g = s.generation();
        assert!(s.accept_ready(g, 1, exit, Ok(ready.clone())));
        assert_eq!(s.state().ready_routes, 1);
        (s, ready, 900.0 / 12.0)
    }

    /// A fix `east_m` east of the turn, on the east exit (1 m north of it).
    fn on_east_exit(east_m: f64, speed: f32, bearing_deg: f32, t: f64) -> Fix {
        Fix {
            pos: at(1000.0 + east_m, 1.0),
            speed_mps: speed,
            bearing_deg,
            accuracy_m: 5.0,
            time_ms: (t * 1000.0) as u64,
        }
    }

    #[test]
    fn wrong_exit_switches_on_second_fix() {
        let (mut s, ready, t) = block_ready();
        let g = s.generation();
        // The first fix down the exit only marks it.
        let f = on_east_exit(18.0, 12.0, 90.0, t + 118.0 / 12.0);
        let st = s.update(&f);
        assert_eq!(st.generation, g, "switched on the first fix");
        assert_eq!(st.ready_routes, 1);
        assert_eq!(st.status, NavStatus::OnRoute);
        // The second switches.
        let f = on_east_exit(30.0, 12.0, 90.0, t + 130.0 / 12.0);
        let st = s.update(&f);
        assert_eq!(s.generation(), g + 1);
        assert_eq!(st.generation, g + 1);
        assert_eq!(st.status, NavStatus::OnRoute);
        assert!(*s.route() == ready, "the ready route");
        assert!((along_of(&st) - 30.0).abs() < 5.0, "{}", along_of(&st));
        assert_eq!(st.ready_routes, 0);
        let jobs = take_all(&mut s);
        assert!(
            !jobs
                .iter()
                .any(|j| matches!(j.kind, NavJobKind::Reroute { .. })),
            "no reroute"
        );
        let toll = tolls(&jobs);
        assert_eq!(toll.len(), 1, "a toll alternative for the new route");
        assert_eq!(toll[0].0, g + 1);
        // The next fix follows the new route.
        let f = on_east_exit(60.0, 12.0, 90.0, t + 160.0 / 12.0);
        let st = s.update(&f);
        assert_eq!(st.status, NavStatus::OnRoute);
        assert!((along_of(&st) - 60.0).abs() < 5.0, "{}", along_of(&st));
    }

    #[test]
    fn stopped_at_junction_never_switches() {
        let (mut s, _, t) = block_ready();
        let g = s.generation();
        let mut t = t + 100.0 / 12.0;
        // Stopped at the red light, the GPS drifting along the wrong exit:
        // no speed, or no bearing (each twice in a row at least).
        for (i, (east_m, speed, bearing)) in [
            (15.0, 0.0, 90.0),
            (20.0, 1.0, 90.0),
            (15.0, f32::NAN, 90.0),
            (18.0, 0.0, f32::NAN),
            (22.0, 12.0, f32::NAN),
        ]
        .into_iter()
        .enumerate()
        {
            t += 10.0;
            let st = s.update(&on_east_exit(east_m, speed, bearing, t));
            assert_eq!(st.status, NavStatus::OnRoute, "fix {i}");
            assert_eq!(st.generation, g, "fix {i}");
            assert_eq!(st.ready_routes, 1, "fix {i}");
        }
        let jobs = take_all(&mut s);
        assert!(
            !jobs
                .iter()
                .any(|j| matches!(j.kind, NavJobKind::Reroute { .. })),
            "no reroute"
        );
        // Moving off along it: switches on the second fix.
        let st = s.update(&on_east_exit(35.0, 8.0, 90.0, t + 3.0));
        assert_eq!(st.generation, g);
        let st = s.update(&on_east_exit(43.0, 8.0, 90.0, t + 4.0));
        assert_eq!(st.generation, g + 1);
    }

    #[test]
    fn one_jump_toward_a_wrong_exit_never_switches() {
        let (mut s, _, _) = block_ready();
        let g = s.generation();
        // Through the turn at 12 m/s, one fix a second; twice a single fix
        // jumps 30 m down the east exit.
        let mut jumps = 0;
        for (i, along) in [990.0, 1002.0, 1014.0, 1026.0, 1038.0]
            .into_iter()
            .enumerate()
        {
            let t = along / 12.0;
            let f = if i % 2 == 1 {
                jumps += 1;
                on_east_exit(30.0, 12.0, 90.0, t)
            } else {
                fix_on(s.route(), along, 3.0, 12.0, None, t)
            };
            let st = s.update(&f);
            assert_eq!(st.generation, g, "fix {i}: switched");
            assert_eq!(st.ready_routes, 1, "fix {i}");
            assert_eq!(st.status, NavStatus::OnRoute, "fix {i}");
        }
        assert_eq!(jumps, 2);
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn alternating_ready_routes_do_not_switch() {
        let (bytes, r) = block();
        let (east, east_route) = east_exit(&bytes, &r);
        let (north, north_route) = exit_to(&bytes, &r, at(1000.0, 500.0));
        let mut s = NavSession::new(r, trip(block_dest()));
        drive(&mut s, &[0.0, 300.0, 600.0, 900.0], 12.0);
        let g = s.generation();
        assert!(s.accept_ready(g, 1, east, Ok(east_route.clone())));
        assert!(s.accept_ready(g, 1, north, Ok(north_route)));
        assert_eq!(s.state().ready_routes, 2);
        let mut t = 1000.0 / 12.0;
        // Each fix fits one exit, never the same as the fix before.
        for i in 0..4 {
            t += 1.0;
            let f = if i % 2 == 0 {
                on_east_exit(30.0, 12.0, 90.0, t)
            } else {
                Fix {
                    pos: at(999.0, 30.0),
                    speed_mps: 12.0,
                    bearing_deg: 0.0,
                    accuracy_m: 5.0,
                    time_ms: (t * 1000.0) as u64,
                }
            };
            let st = s.update(&f);
            assert_eq!(st.generation, g, "fix {i}: switched");
            assert_eq!(st.ready_routes, 2, "fix {i}");
        }
        // Twice the same exit: switches to it.
        let st = s.update(&on_east_exit(40.0, 12.0, 90.0, t + 1.0));
        assert_eq!(st.generation, g, "one fix");
        let st = s.update(&on_east_exit(50.0, 12.0, 90.0, t + 2.0));
        assert_eq!(st.generation, g + 1);
        assert!(*s.route() == east_route, "the east exit's route");
    }

    #[test]
    fn ready_routes_dropped_after_junction() {
        let (mut s, _, _) = block_ready();
        let g = s.generation();
        let st = drive(&mut s, &[1000.0, 1100.0], 12.0);
        assert_eq!(st.ready_routes, 1, "100 m past the turn");
        let st = drive(&mut s, &[1210.0], 12.0);
        assert_eq!(st.ready_routes, 0, "over 200 m past the turn");
        assert_eq!(st.generation, g);
        assert_eq!(st.status, NavStatus::OnRoute);
    }

    #[test]
    fn stale_ready_is_ignored() {
        let (bytes, r) = block();
        let (exit, ready) = east_exit(&bytes, &r);
        let mut s = NavSession::new(r.clone(), trip(block_dest()));
        drive(&mut s, &[0.0, 300.0, 600.0, 900.0], 12.0);
        let g = s.generation();
        assert!(
            !s.accept_ready(g + 1, 1, exit, Ok(ready.clone())),
            "a later generation"
        );
        assert!(!s.accept_ready(g.wrapping_sub(1), 1, exit, Ok(ready.clone())));
        assert!(!s.accept_ready(g, 0, exit, Ok(ready.clone())), "Depart");
        assert!(!s.accept_ready(g, 2, exit, Ok(ready.clone())), "Arrive");
        assert!(
            !s.accept_ready(g, 1, exit, Err(RouteError::NoRoute)),
            "an error"
        );
        assert_eq!(s.state().ready_routes, 0);
        // After a route switch, the old generation's result is refused.
        let mut s = NavSession::new(r.clone(), trip(block_dest()));
        go_off_route(&mut s, 0.0);
        let seq = one_reroute(&mut s);
        assert!(s.accept_reroute(0, seq, Ok(r)));
        drive(&mut s, &[0.0, 300.0, 600.0, 900.0], 12.0);
        assert!(
            !s.accept_ready(0, 1, exit, Ok(ready.clone())),
            "generation 0"
        );
        assert!(s.accept_ready(1, 1, exit, Ok(ready)), "generation 1");
    }

    #[test]
    fn toll_toggle_switches_at_once() {
        let mut s = l_session();
        let toll = tolls(&take_all(&mut s));
        assert_eq!(toll.len(), 1, "a toll alternative at the start");
        let (g, seq, from, bearing, options) = toll[0];
        assert_eq!(g, 0);
        assert!(from == s.route().shape[0], "from the route's start");
        let b = bearing.expect("the first segment's bearing");
        assert!((b - 90.0).abs() < 1.0, "{b}");
        assert!(!options.tolls_allowed, "tolls flipped");
        assert_eq!(options.highways_allowed, s.options().highways_allowed);
        let alt = out_and_back(500);
        assert!(!s.accept_toll_alternative(0, seq.wrapping_add(1), Ok(alt.clone())));
        assert!(!s.accept_toll_alternative(1, seq, Ok(alt.clone())));
        assert!(s.accept_toll_alternative(0, seq, Ok(alt.clone())));
        drive(&mut s, &[0.0, 100.0], 14.0);
        assert!(s.toggle_tolls());
        assert!(*s.route() == alt, "switched to the alternative");
        assert_eq!(s.generation(), 1);
        assert!(!s.options().tolls_allowed);
        assert!(!s.trip().options.tolls_allowed);
        let st = s.state();
        assert_eq!(st.status, NavStatus::OnRoute);
        assert_eq!(st.generation, 1);
        let jobs = take_all(&mut s);
        let toll = tolls(&jobs);
        assert_eq!(toll.len(), 1, "a new toll alternative");
        assert_eq!(toll[0].0, 1);
        assert!(toll[0].4.tolls_allowed, "flipped back");
        assert!(
            !jobs
                .iter()
                .any(|j| matches!(j.kind, NavJobKind::Reroute { .. }))
        );
        // The alternative was used: toggling back has none yet.
        assert!(!s.toggle_tolls());
        assert!(s.options().tolls_allowed);
    }

    #[test]
    fn toll_toggle_without_alternative_reroutes() {
        // Before any fix: from the route's start.
        let mut s = l_session();
        assert!(!s.toggle_tolls());
        assert_eq!(s.state().status, NavStatus::Rerouting);
        let jobs = take_reroutes(&mut s);
        assert_eq!(jobs.len(), 1);
        let NavJobKind::Reroute {
            from, bearing_deg, ..
        } = jobs[0].kind
        else {
            unreachable!("filtered on Reroute")
        };
        assert!(from == s.route().shape[0], "from the route's start");
        assert!(bearing_deg.is_some_and(|b| (b - 90.0).abs() < 1.0));

        let mut s = l_session();
        let toll = tolls(&take_all(&mut s));
        let toll_seq = toll[0].1;
        let t = drive_300(&mut s, 0.0);
        let last = fix_on(s.route(), 300.0, 3.0, 14.0, None, t);
        assert!(!s.toggle_tolls());
        assert_eq!(s.state().status, NavStatus::Rerouting);
        assert!(!s.options().tolls_allowed);
        let jobs = take_all(&mut s);
        assert!(tolls(&jobs).is_empty(), "the old alternative is dropped");
        let reroutes: Vec<&NavJob> = jobs
            .iter()
            .filter(|j| matches!(j.kind, NavJobKind::Reroute { .. }))
            .collect();
        assert_eq!(reroutes.len(), 1);
        let NavJobKind::Reroute {
            from,
            bearing_deg,
            options,
        } = reroutes[0].kind
        else {
            unreachable!("filtered on Reroute")
        };
        let seq = reroutes[0].seq;
        assert_eq!(reroutes[0].generation, 0);
        assert!(from == last.pos, "from the last fix");
        assert_eq!(bearing_deg, Some(last.bearing_deg));
        assert!(!options.tolls_allowed, "the new options");
        // A late alternative for the old options is refused.
        assert!(!s.accept_toll_alternative(0, toll_seq, Ok(out_and_back(500))));
        // On the route still: the forced reroute stays.
        let st = drive(&mut s, &[400.0], 14.0);
        assert_eq!(st.status, NavStatus::Rerouting);
        assert!((along_of(&st) - 400.0).abs() < 5.0, "{}", along_of(&st));
        let r2 = out_and_back(500);
        assert!(s.accept_reroute(0, seq, Ok(r2.clone())));
        assert!(*s.route() == r2, "the rerouted route");
        assert_eq!(s.generation(), 1);
        assert_eq!(s.state().status, NavStatus::OnRoute);
        let toll = tolls(&take_all(&mut s));
        assert_eq!(toll.len(), 1);
        assert_eq!(toll[0].0, 1);
        assert!(toll[0].4.tolls_allowed, "flipped from the new options");
    }

    /// A straight road east from x = -2 km to x = 12 km (nodes every km).
    /// The route starts at x = 0, its toll alternative at x = -1 km; both
    /// end at x = 11.5 km.
    fn long_road() -> (Route, Route) {
        let mut t = TestGraph::new();
        let n: Vec<usize> = (-2..=12)
            .map(|i| t.node_at(at(1000.0 * f64::from(i), 0.0)))
            .collect();
        for w in n.windows(2) {
            t.way(w[0], w[1]);
        }
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let run = |x: f64| {
            let req = RouteRequest {
                origin: at(x, 3.0),
                destination: at(11_500.0, 3.0),
                route_type: RouteType::Fastest,
                options: RouteOptions::ALLOW_ALL,
            };
            route(&sec, &req, &mut SearchScratch::new()).expect("a route")
        };
        (run(0.0), run(-1000.0))
    }

    #[test]
    fn toll_toggle_far_along_matches_where_the_car_is() {
        let (r, alt) = long_road();
        let mut s = NavSession::new(r, trip(at(11_500.0, 0.0)));
        let seq = tolls(&take_all(&mut s))[0].1;
        assert!(s.accept_toll_alternative(0, seq, Ok(alt.clone())));
        // 8 km along at 25 m/s.
        let alongs: Vec<f64> = (0..=16).map(|i| 500.0 * f64::from(i)).collect();
        let st = drive(&mut s, &alongs, 25.0);
        assert!((along_of(&st) - 8000.0).abs() < 5.0, "{}", along_of(&st));
        assert!(s.toggle_tolls(), "the car is on the alternative");
        assert!(*s.route() == alt, "switched");
        let st = s.state();
        assert_eq!(st.generation, 1);
        assert_eq!(st.status, NavStatus::OnRoute);
        // The alternative starts 1 km earlier.
        assert!((along_of(&st) - 9000.0).abs() < 5.0, "{}", along_of(&st));
        assert!(
            (st.remaining_m - (alt.length_m - 9000.0)).abs() < 5.0,
            "{} left",
            st.remaining_m
        );
        // The next fix carries on from there.
        let f = fix_on(s.route(), 9500.0, 3.0, 25.0, None, 8500.0 / 25.0);
        let st = s.update(&f);
        assert_eq!(st.status, NavStatus::OnRoute);
        assert!((along_of(&st) - 9500.0).abs() < 5.0, "{}", along_of(&st));
    }

    #[test]
    fn toll_toggle_past_the_divergence_reroutes() {
        let mut s = l_session();
        let seq = tolls(&take_all(&mut s))[0].1;
        // The alternative leaves the L at 500 m (round a block, back west).
        assert!(s.accept_toll_alternative(0, seq, Ok(out_and_back(500))));
        drive_300(&mut s, 0.0);
        let st = drive(&mut s, &[500.0, 700.0, 800.0], 14.0);
        assert!((along_of(&st) - 800.0).abs() < 5.0, "{}", along_of(&st));
        assert!(!s.toggle_tolls(), "the car is not on the alternative");
        assert!(*s.route() == l_route(), "the route is kept");
        assert_eq!(s.generation(), 0);
        assert_eq!(s.state().status, NavStatus::Rerouting);
        assert!(!s.options().tolls_allowed);
        let jobs = take_reroutes(&mut s);
        assert_eq!(jobs.len(), 1, "a forced reroute");
        let NavJobKind::Reroute { options, .. } = jobs[0].kind else {
            unreachable!("filtered on Reroute")
        };
        assert!(!options.tolls_allowed, "the flipped options");
        // The alternative is dropped: toggling again has none.
        assert!(!s.toggle_tolls());
        assert_eq!(s.generation(), 0);
    }

    #[test]
    fn failed_toll_toggle_reverts() {
        let mut s = l_session();
        take_all(&mut s);
        drive_300(&mut s, 0.0);
        let g = s.generation();
        assert!(!s.toggle_tolls());
        let seq = one_reroute(&mut s);
        let exit = GraphId {
            level: 2,
            tile: 0,
            index: 0,
        };
        assert!(
            !s.accept_ready(g, 1, exit, Ok(l_route())),
            "refused while the toggle's reroute is out"
        );
        assert!(!s.accept_reroute(g, seq, Err(RouteError::NoRoute)));
        assert!(s.options().tolls_allowed, "the toggle reverted");
        assert_eq!(s.state().status, NavStatus::OnRoute);
        assert_eq!(s.generation(), g);
        let toll = tolls(&take_all(&mut s));
        assert_eq!(toll.len(), 1, "a new toll alternative");
        assert_eq!(toll[0].0, g);
        assert!(
            !toll[0].4.tolls_allowed,
            "flipped from the restored options"
        );
        // Junction results fit the options again.
        assert!(s.accept_ready(g, 1, exit, Ok(l_route())));
        assert_eq!(s.state().ready_routes, 1);
        // The next fix on the route stays on it.
        let st = drive(&mut s, &[400.0], 14.0);
        assert_eq!(st.status, NavStatus::OnRoute);
        assert!(take_reroutes(&mut s).is_empty());
    }

    #[test]
    fn double_toll_toggle_revert_restores_the_route_options() {
        let mut s = l_session();
        take_all(&mut s);
        drive_300(&mut s, 0.0);
        let g = s.generation();
        let route_options = s.options();
        assert!(route_options.tolls_allowed);
        // Twice in a row, no alternative: the second reroute replaces the
        // first, with the options flipped back.
        assert!(!s.toggle_tolls());
        assert!(!s.toggle_tolls());
        let seq = one_reroute(&mut s);
        assert!(!s.accept_reroute(g, seq, Err(RouteError::NoRoute)));
        assert_eq!(s.options(), route_options, "the route's own options");
        assert_eq!(s.state().status, NavStatus::OnRoute);
        let toll = tolls(&take_all(&mut s));
        assert_eq!(toll.len(), 1, "a new toll alternative");
        assert_eq!(toll[0].4.tolls_allowed, !route_options.tolls_allowed);
    }

    #[test]
    fn u_turn_goes_off_route() {
        let mut s = l_session();
        let st = drive(&mut s, &[0.0, 200.0, 400.0, 600.0], 14.0);
        assert!((along_of(&st) - 600.0).abs() < 1.0, "{}", along_of(&st));
        // Turned round at 600 m: back west, 3 m off the line, at 14 m/s.
        let mut rerouting_at = None;
        for i in 1..=10 {
            let along = 600.0 - 14.0 * f64::from(i);
            let f = fix_on(
                s.route(),
                along,
                3.0,
                14.0,
                Some(270.0),
                600.0 / 14.0 + f64::from(i),
            );
            let st = s.update(&f);
            let got = along_of(&st);
            assert!(got >= 599.0, "fix {i}: the match went back to {got}");
            if st.status == NavStatus::Rerouting {
                rerouting_at = Some(i);
                break;
            }
        }
        assert!(rerouting_at.is_some(), "never went off route");
        assert_eq!(take_reroutes(&mut s).len(), 1);
    }

    #[test]
    fn opposite_carriageway_goes_off_route() {
        let mut s = l_session();
        drive(&mut s, &[0.0, 200.0, 400.0, 600.0], 25.0);
        // On the other carriageway, 20 m to the left, heading back west.
        let mut rerouting_at = None;
        for i in 1..=10 {
            let along = 600.0 - 25.0 * f64::from(i);
            let t = 600.0 / 25.0 + f64::from(i);
            let f = fix_on(s.route(), along, -20.0, 25.0, Some(270.0), t);
            let st = s.update(&f);
            assert!(along_of(&st) >= 599.0, "fix {i}: {}", along_of(&st));
            if st.status == NavStatus::Rerouting {
                rerouting_at = Some(i);
                break;
            }
        }
        assert!(rerouting_at.is_some(), "never went off route");
    }

    /// Asserts that `f`, and the same fix 1 s later, do not switch `s` to
    /// its ready route.
    fn no_switch(s: &mut NavSession, f: &Fix, what: &str) {
        let g = s.generation();
        let mut f = *f;
        for i in 0..2 {
            let st = s.update(&f);
            assert_eq!(st.generation, g, "{what}, fix {i}: switched");
            assert_eq!(st.ready_routes, 1, "{what}, fix {i}");
            f.time_ms += 1000;
        }
    }

    /// Asserts that `f` does not switch `s` and the same fix 1 s later
    /// switches it to its ready route.
    fn switches_on_second(s: &mut NavSession, f: &Fix, what: &str) {
        let g = s.generation();
        let mut f = *f;
        let st = s.update(&f);
        assert_eq!(st.generation, g, "{what}: switched on the first fix");
        f.time_ms += 1000;
        let st = s.update(&f);
        assert_eq!(st.generation, g.wrapping_add(1), "{what}");
    }

    #[test]
    fn ready_route_needs_10_m_along() {
        // A ready route that does not start on the route (so only the
        // along rule holds the switch): west along the block's south road
        // from 200 m short of its corner, about 300 m from the route.
        let (bytes, r) = block();
        let sec = RoutingSection::open(&bytes).unwrap();
        let req = RouteRequest {
            origin: at(1300.0, -603.0),
            destination: block_dest(),
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        };
        let ready = route(&sec, &req, &mut SearchScratch::new()).expect("a route");
        let exit = ready.edges[0];
        let mut s = NavSession::new(r, trip(block_dest()));
        drive(&mut s, &[0.0, 300.0, 600.0, 900.0], 12.0);
        assert!(s.accept_ready(s.generation(), 1, exit, Ok(ready.clone())));
        let t = 900.0 / 12.0;
        let f = fix_on(&ready, 8.0, 1.0, 12.0, None, t + 1.0);
        no_switch(&mut s, &f, "8 m along");
        let f = fix_on(&ready, 20.0, 1.0, 12.0, None, t + 3.0);
        switches_on_second(&mut s, &f, "20 m along");
    }

    #[test]
    fn ready_route_needs_to_be_near() {
        let (mut s, _, t) = block_ready();
        // 30 m off the east exit, 60 m along it, 67 m from the route.
        let mut f = on_east_exit(60.0, 12.0, 90.0, t + 160.0 / 12.0);
        f.pos = at(1060.0, 30.0);
        no_switch(&mut s, &f, "30 m off");
        // An accuracy of 35 m widens the window to 35 m.
        f.accuracy_m = 35.0;
        f.time_ms += 2000;
        switches_on_second(&mut s, &f, "30 m off, accuracy 35 m");
    }

    #[test]
    fn ready_route_needs_the_heading() {
        let (mut s, _, t) = block_ready();
        // 50 degrees off the east exit's bearing.
        let f = on_east_exit(30.0, 12.0, 140.0, t + 130.0 / 12.0);
        no_switch(&mut s, &f, "heading 140");
        let f = on_east_exit(35.0, 12.0, 130.0, t + 147.0 / 12.0);
        switches_on_second(&mut s, &f, "heading 130");
    }

    #[test]
    fn ready_route_needs_the_margin() {
        let (mut s, _, t) = block_ready();
        let t = t + 112.0 / 12.0;
        // 12 m along, 3 m off: 9.4 m nearer the ready route than the route.
        let mut f = on_east_exit(12.0, 12.0, 90.0, t);
        f.pos = at(1012.0, 3.0);
        no_switch(&mut s, &f, "a 9.4 m margin");
        // 20 m along, 5 m off: 15.6 m nearer, under half an accuracy of 40 m.
        let mut f = on_east_exit(20.0, 12.0, 90.0, t + 2.0);
        f.pos = at(1020.0, 5.0);
        f.accuracy_m = 40.0;
        no_switch(&mut s, &f, "a 15.6 m margin, accuracy 40 m");
        // The same at accuracy 5 m switches.
        f.accuracy_m = 5.0;
        f.time_ms += 2000;
        switches_on_second(&mut s, &f, "a 15.6 m margin, accuracy 5 m");
    }
}
