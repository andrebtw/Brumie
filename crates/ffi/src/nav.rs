// SPDX-License-Identifier: GPL-3.0-or-later
//! Position, planning and trips for the phone apps.
//!
//! One [`Navigator`] per opened pack. It keeps the latest GPS fix (only the
//! latest: no trace), plans routes on the pack's routing threads (one
//! Fastest route, or every type with a [`RoutePlan`]), and drives one trip at
//! a time with a [`DriveView`].
//!
//! # Threads and locks
//!
//! * `state` (the navigator lock) holds the fix, the trip, the workers and
//!   the plans waiting for an answer. Everything done under it is bounded
//!   and short: matching a fix, building a frame's overlay, moving routing
//!   results and queueing jobs. No search or routing runs under it. It is
//!   taken after the `MapView` lock (render thread) and never takes one.
//! * The workers' own lock is only ever taken inside the navigator lock
//!   (`submit`, `set_generation`, `try_recv`) or alone (`cancel_choices`),
//!   never the other way round: the workers call `notify` without their
//!   lock held.
//! * A route plan's locks are taken inside the navigator lock (to hand it
//!   an answer or to end it) or alone, never the other way round. Its
//!   waiting call holds no other lock. The answers are made into cards after
//!   the navigator lock is released: that takes long on long routes.
//! * `search` guards the one reused search scratch; a search holds it, not
//!   the navigator lock.
//!
//! `notify` holds a `Weak` to the navigator. It takes the navigator lock and
//! drains every result: plan answers wake the waiting `plan_fastest` (one
//! condvar, answers keyed by job id), route choices go to the last
//! [`RoutePlan`], navigation results go to the trip.
//! [`Navigator::close`] (and the navigator's drop) never waits for the
//! routing threads: it hands the workers to a short-lived thread,
//! `brumie-nav-close`, whose drop joins them. A running search may take a
//! while, and `close` runs on Kotlin's main thread (or on a routing thread,
//! which must not join itself).
//!
//! A simulated trip (debug builds, feature `sim-drive`) is driven by a
//! `brumie-sim` thread: see `crate::sim` for its clock and how it stops.
//!
//! Nothing here logs or stores a position (project rule 1): the `Debug` of
//! every type holding one prints `<hidden>`, and errors carry no strings.

use brumie_core::geo::LonLat;
use brumie_core::nav::{Fix, NavStatus, Trip};
use brumie_core::routing::{
    Lane, Maneuver, ManeuverKind, Route, RouteError, RouteOptions, RouteType,
};
use brumie_core::search::{SearchIndex, SearchScratch, category_of_query};
use brumie_core::view::{Camera, FollowInput};
use brumie_host::{
    DriveView, Job, JobResult, LoadedPack, RerouteTiming, RoutingWorkers, WorkerOptions,
};
use brumie_render_wgpu::MapOverlay;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use crate::pack::PackHandle;
use crate::plan::{RoutePlan, TripOptions};
use crate::search::{self, MapLabel, SearchAnswer, SearchHit};

/// Accuracy given to a fix that has none (m).
const DEFAULT_ACCURACY_M: f32 = 50.0;
/// A fix older than this (s, trip clock) is no position: planning from it
/// would start where the car no longer is. A running trip is unaffected.
pub(crate) const STALE_FIX_S: f64 = 30.0;
/// A trip without a usable fix for this long (s, trip clock) has lost its
/// GPS: its speed and distances would look live but are not.
pub(crate) const GPS_LOST_S: u64 = 5;

/// A point on the map.
#[derive(Clone, Copy, PartialEq, uniffi::Record)]
pub struct GeoPoint {
    pub lon: f64,
    pub lat: f64,
}

impl fmt::Debug for GeoPoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GeoPoint(<hidden>)")
    }
}

impl From<GeoPoint> for LonLat {
    fn from(p: GeoPoint) -> Self {
        LonLat {
            lon: p.lon,
            lat: p.lat,
        }
    }
}

impl From<LonLat> for GeoPoint {
    fn from(p: LonLat) -> Self {
        GeoPoint {
            lon: p.lon,
            lat: p.lat,
        }
    }
}

/// A GPS fix as the platform gives it; a missing field is `None`.
#[derive(Clone, Copy, PartialEq, uniffi::Record)]
pub struct GpsFix {
    pub lon: f64,
    pub lat: f64,
    pub speed_mps: Option<f32>,
    /// Degrees clockwise from north.
    pub bearing_deg: Option<f32>,
    pub accuracy_m: Option<f32>,
}

impl fmt::Debug for GpsFix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GpsFix")
            .field("pos", &format_args!("<hidden>"))
            .field("speed_mps", &self.speed_mps)
            .field("bearing_deg", &self.bearing_deg)
            .field("accuracy_m", &self.accuracy_m)
            .finish()
    }
}

/// What a maneuver does. Mirrors core's `ManeuverKind`, same order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TurnKind {
    Depart,
    Arrive,
    Continue,
    SlightLeft,
    Left,
    SharpLeft,
    SlightRight,
    Right,
    SharpRight,
    UTurn,
    Roundabout,
    ExitLeft,
    ExitRight,
    Merge,
    KeepLeft,
    KeepRight,
}

impl From<ManeuverKind> for TurnKind {
    fn from(k: ManeuverKind) -> Self {
        // Exhaustive on purpose: a new kind must be mapped by hand.
        match k {
            ManeuverKind::Depart => TurnKind::Depart,
            ManeuverKind::Arrive => TurnKind::Arrive,
            ManeuverKind::Continue => TurnKind::Continue,
            ManeuverKind::SlightLeft => TurnKind::SlightLeft,
            ManeuverKind::Left => TurnKind::Left,
            ManeuverKind::SharpLeft => TurnKind::SharpLeft,
            ManeuverKind::SlightRight => TurnKind::SlightRight,
            ManeuverKind::Right => TurnKind::Right,
            ManeuverKind::SharpRight => TurnKind::SharpRight,
            ManeuverKind::UTurn => TurnKind::UTurn,
            ManeuverKind::Roundabout => TurnKind::Roundabout,
            ManeuverKind::ExitLeft => TurnKind::ExitLeft,
            ManeuverKind::ExitRight => TurnKind::ExitRight,
            ManeuverKind::Merge => TurnKind::Merge,
            ManeuverKind::KeepLeft => TurnKind::KeepLeft,
            ManeuverKind::KeepRight => TurnKind::KeepRight,
        }
    }
}

/// One lane before a maneuver, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct LaneInfo {
    /// Core `LaneDir` bits.
    pub directions: u16,
    /// The lane can be used for the maneuver.
    pub active: bool,
}

impl From<&Lane> for LaneInfo {
    fn from(l: &Lane) -> Self {
        LaneInfo {
            directions: l.directions,
            active: l.active,
        }
    }
}

/// A maneuver as the turn card shows it. Kotlin builds the text.
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct TurnInfo {
    pub kind: TurnKind,
    pub street: String,
    pub road_ref: String,
    /// Only when `street` and `road_ref` are both empty: where the road
    /// leads.
    pub toward: String,
    /// `Roundabout` only: exits passed, the one taken included.
    pub roundabout_exit: u8,
    /// `Roundabout` only: where the exit road lies, seen from the road
    /// arriving, in degrees -180 to 180: 0 straight on, positive to the
    /// right. `None` when the route ends on the roundabout.
    pub roundabout_turn_deg: Option<i16>,
    pub lanes: Vec<LaneInfo>,
}

/// Road names tell where the route goes: hidden like positions.
impl fmt::Debug for TurnInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnInfo")
            .field("kind", &self.kind)
            .field("roads", &format_args!("<hidden>"))
            .field("roundabout_exit", &self.roundabout_exit)
            .field("roundabout_turn_deg", &self.roundabout_turn_deg)
            .field("lanes", &self.lanes)
            .finish()
    }
}

impl From<&Maneuver> for TurnInfo {
    fn from(m: &Maneuver) -> Self {
        TurnInfo {
            kind: m.kind.into(),
            street: m.street.clone(),
            road_ref: m.road_ref.clone(),
            toward: m.toward.clone(),
            roundabout_exit: m.roundabout_exit,
            roundabout_turn_deg: m.roundabout_turn_deg,
            lanes: m.lanes.iter().map(LaneInfo::from).collect(),
        }
    }
}

/// Where a trip stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TripStatus {
    /// Started, no usable fix since.
    WaitingForFix,
    OnRoute,
    OffRoute,
    Rerouting,
    Arrived,
    /// No usable fix for [`GPS_LOST_S`]: the progress is old. The next
    /// usable fix ends it.
    GpsLost,
}

impl From<NavStatus> for TripStatus {
    fn from(s: NavStatus) -> Self {
        match s {
            NavStatus::OnRoute => TripStatus::OnRoute,
            NavStatus::OffRoute => TripStatus::OffRoute,
            NavStatus::Rerouting => TripStatus::Rerouting,
            NavStatus::Arrived => TripStatus::Arrived,
        }
    }
}

/// GPS quality of a simulated trip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum SimGps {
    Clean,
    Normal,
    Poor,
    Tunnel,
}

/// A simulated trip's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SimInfo {
    pub time_speed: u32,
    pub gps: SimGps,
}

/// What the driving screen shows.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TripSnapshot {
    pub status: TripStatus,
    pub turn: Option<TurnInfo>,
    pub distance_to_turn_m: f64,
    /// The maneuver after `turn`, and the distance between them.
    pub then_turn: Option<TurnInfo>,
    pub then_distance_m: f64,
    /// `None`: unknown, or without GPS ([`GPS_LOST_S`]).
    pub speed_kmh: Option<u16>,
    pub speed_limit_kmh: Option<u16>,
    pub remaining_m: f64,
    pub remaining_s: f64,
    pub tolls_allowed: bool,
    /// +1 when a toll switch found no route and went back.
    pub toll_failures: u32,
    /// The choice of the last switch that failed; `tolls_allowed` may have
    /// been switched again since. Means nothing while `toll_failures` is 0.
    pub failed_tolls_allowed: bool,
    /// +1 on every route switch.
    pub generation: u32,
    /// How long the last reroute took; `Some(0)` for a ready (pre-computed)
    /// switch.
    pub last_reroute_ms: Option<u32>,
    /// Simulated trips only.
    pub sim: Option<SimInfo>,
}

/// Why navigation cannot do what was asked. Carries no strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Error)]
pub enum NavError {
    /// The pack has no routing graph.
    NoRouting,
    /// No GPS fix yet.
    NoPosition,
    NoRoadNearOrigin,
    NoRoadNearDestination,
    NoRoute,
    /// A newer plan replaced this one before it started.
    Superseded,
    /// The navigator was closed.
    Closed,
    /// Not in this build (the simulated trip of release builds).
    NotAvailable,
}

impl fmt::Display for NavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NavError::NoRouting => "the pack has no routing",
            NavError::NoPosition => "no position yet",
            NavError::NoRoadNearOrigin => "no road near the start",
            NavError::NoRoadNearDestination => "no road near the destination",
            NavError::NoRoute => "no route found",
            NavError::Superseded => "replaced by a newer plan",
            NavError::Closed => "navigator closed",
            NavError::NotAvailable => "not available in this build",
        })
    }
}

impl std::error::Error for NavError {}

impl From<RouteError> for NavError {
    fn from(e: RouteError) -> Self {
        match e {
            RouteError::NoRoadNearOrigin => NavError::NoRoadNearOrigin,
            RouteError::NoRoadNearDestination => NavError::NoRoadNearDestination,
            RouteError::NoRoute | RouteError::SearchLimit => NavError::NoRoute,
        }
    }
}

/// A planned route, ready to drive.
#[derive(uniffi::Object)]
pub struct PlannedRoute {
    pub(crate) route: Route,
    pub(crate) trip: Trip,
    /// The pack it was planned on: a trip only starts on that pack.
    pub(crate) pack: Weak<LoadedPack>,
}

impl fmt::Debug for PlannedRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PlannedRoute(<hidden>)")
    }
}

#[uniffi::export]
impl PlannedRoute {
    pub fn length_m(&self) -> f64 {
        self.route.length_m
    }

    pub fn duration_s(&self) -> f64 {
        self.route.duration_s
    }

    pub fn uses_tolls(&self) -> bool {
        self.route.uses_tolls
    }
}

/// What the map draws for the trip this frame (for `MapView`).
pub(crate) struct DriveFrame {
    pub overlay: MapOverlay,
    pub follow: Option<FollowInput>,
    /// This frame shows something new (a fix, a route switch, a moving
    /// puck) or the next may differ: draw it and keep drawing.
    pub active: bool,
}

/// Where the phone is, from its latest fix.
pub(crate) struct Position {
    pub pos: LonLat,
    pub accuracy_m: f32,
    /// At most [`STALE_FIX_S`] old.
    pub fresh: bool,
}

impl fmt::Debug for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Position(<hidden>)")
    }
}

/// The answer to one `plan_fastest`.
enum PlanAnswer {
    Route(Result<Route, RouteError>),
    Superseded,
}

/// A running trip.
struct Running {
    view: DriveView,
    /// The time (trip clock) of the last usable fix since the trip
    /// started. The trip's progress ignores the others.
    usable_fix_ms: Option<u64>,
    /// The route generation of the last frame drawn.
    drawn_generation: Option<u32>,
    /// Toll switches that found no route.
    toll_failures: u32,
    /// The toll choice of the last one.
    failed_tolls_allowed: bool,
    /// `State::options` has its toll choice from this trip's switch, not
    /// from a later `set_options`: a failed switch takes it back.
    set_toll_option: bool,
    /// The simulated car and clock of a simulated trip.
    #[cfg(feature = "sim-drive")]
    sim: Option<crate::sim::SimTrip>,
}

impl Running {
    /// The trip's clock at `wall_ms` (the navigator's clock): the
    /// simulated one for a simulated trip.
    fn now_ms(&self, wall_ms: u64) -> u64 {
        #[cfg(feature = "sim-drive")]
        if let Some(sim) = &self.sim {
            return sim.now_ms(wall_ms);
        }
        wall_ms
    }

    /// Notes that the trip took `fix`.
    fn took(&mut self, fix: &Fix) {
        if fix.is_usable() {
            self.usable_fix_ms = Some(fix.time_ms);
        }
    }

    /// At `wall_ms`, a usable fix came in the last [`GPS_LOST_S`].
    fn gps_alive(&self, wall_ms: u64) -> bool {
        // Up to where the simulated car drove, not its clock: a stalled
        // simulator is no tunnel.
        #[cfg(feature = "sim-drive")]
        let now = self.sim.as_ref().map_or(wall_ms, |sim| sim.driven_ms());
        #[cfg(not(feature = "sim-drive"))]
        let now = wall_ms;
        self.usable_fix_ms
            .is_some_and(|t| now.saturating_sub(t) < GPS_LOST_S * 1000)
    }

    fn status(&self, gps_alive: bool) -> TripStatus {
        match self.view.state().status {
            NavStatus::Arrived => TripStatus::Arrived,
            _ if self.usable_fix_ms.is_none() => TripStatus::WaitingForFix,
            _ if !gps_alive => TripStatus::GpsLost,
            s => s.into(),
        }
    }

    /// The car can still move (the puck glides).
    fn moving(&self) -> bool {
        #[cfg(feature = "sim-drive")]
        if let Some(sim) = &self.sim {
            return sim.moving(&self.view);
        }
        self.view.state().status != NavStatus::Arrived
    }

    fn simulated(&self) -> bool {
        #[cfg(feature = "sim-drive")]
        return self.sim.is_some();
        #[cfg(not(feature = "sim-drive"))]
        false
    }

    fn sim_info(&self) -> Option<SimInfo> {
        #[cfg(feature = "sim-drive")]
        return self.sim.as_ref().map(crate::sim::SimTrip::info);
        #[cfg(not(feature = "sim-drive"))]
        None
    }
}

/// Everything behind the navigator lock.
struct State {
    closed: bool,
    /// `None` without routing, and once closed.
    workers: Option<Arc<RoutingWorkers>>,
    /// The latest fix only.
    last_fix: Option<Fix>,
    trip: Option<Running>,
    /// For the next plans. The toll choice follows the running trip's
    /// switch.
    options: RouteOptions,
    /// The next id of a `Route` or `Choices` job.
    next_plan: u64,
    /// The last route plan.
    plan: Weak<RoutePlan>,
    /// `plan_fastest` calls waiting: job id and, once it came, the answer.
    plans: Vec<(u64, Option<PlanAnswer>)>,
    /// The thread of the simulated trip. Taken out (and signalled) under
    /// the lock, joined after it.
    #[cfg(feature = "sim-drive")]
    sim_thread: Option<crate::sim::SimThread>,
}

impl State {
    /// Stores `answer` for plan `id`; false when no one waits for it.
    fn answer(&mut self, id: u64, answer: PlanAnswer) -> bool {
        match self.plans.iter_mut().find(|(i, _)| *i == id) {
            Some((_, slot)) => {
                *slot = Some(answer);
                true
            }
            None => false,
        }
    }

    /// Takes the answer of plan `id` when it came, and stops waiting.
    fn take_answer(&mut self, id: u64) -> Option<PlanAnswer> {
        let at = self
            .plans
            .iter()
            .position(|(i, a)| *i == id && a.is_some())?;
        self.plans.swap_remove(at).1
    }

    /// The last route plan, when `id` is its job.
    fn plan(&self, id: u64) -> Option<Arc<RoutePlan>> {
        self.plan.upgrade().filter(|p| p.id() == id)
    }

    fn forget(&mut self, id: u64) {
        self.plans.retain(|(i, _)| *i != id);
    }

    /// Ends the last route plan with `Closed`: once the workers stop, no
    /// answer comes for it.
    fn end_plan(&mut self) {
        if let Some(p) = self.plan.upgrade() {
            p.end(NavError::Closed);
        }
    }

    /// Ends the trip (its queued jobs never start) and takes out the
    /// simulator's thread, already told to stop: no tick runs after this.
    /// Join it with [`SimStop::join`] after releasing the lock.
    fn end_trip(&mut self) -> SimStop {
        if let (Some(t), Some(w)) = (self.trip.take(), self.workers.as_ref()) {
            t.view.stop(w);
        }
        #[cfg(feature = "sim-drive")]
        {
            let thread = self.sim_thread.take();
            if let Some(t) = &thread {
                t.signal();
            }
            SimStop(thread)
        }
        #[cfg(not(feature = "sim-drive"))]
        SimStop()
    }
}

/// A stopped simulator thread, to join outside the navigator lock.
#[must_use]
struct SimStop(#[cfg(feature = "sim-drive")] Option<crate::sim::SimThread>);

impl SimStop {
    /// Waits for the thread (never when it is the caller).
    fn join(self) {
        #[cfg(feature = "sim-drive")]
        if let Some(t) = self.0 {
            t.stop();
        }
    }
}

/// Navigation on one pack: position, search, planning and the trip.
#[derive(uniffi::Object)]
pub struct Navigator {
    pack: Arc<PackHandle>,
    has_routing: bool,
    has_search: bool,
    /// The trip clock: fixes and frames are stamped in ms since this.
    clock: Instant,
    /// Test only: added to the clock.
    #[cfg(test)]
    skew_ms: std::sync::atomic::AtomicU64,
    /// Test only: while true, `notify` waits at its start (a routing
    /// thread kept busy, like a long search).
    #[cfg(test)]
    notify_hold: (Mutex<bool>, Condvar),
    /// Test only: `notify` calls that reached the hold.
    #[cfg(test)]
    notify_held: std::sync::atomic::AtomicUsize,
    /// Test only: the thread that stops the workers after `close`.
    #[cfg(test)]
    closer: Mutex<Option<std::thread::JoinHandle<()>>>,
    state: Mutex<State>,
    /// Wakes `plan_fastest` when an answer came or on `close`.
    plan_cv: Condvar,
    /// The one search scratch, reused.
    search: Mutex<SearchScratch>,
    /// This navigator, for the simulator's thread.
    #[cfg(feature = "sim-drive")]
    me: Weak<Navigator>,
    /// Test only: simulated trips start without their thread (stepped by
    /// `sim_advance_ms`), and the trip clock moves only by
    /// `advance_clock_ms`.
    #[cfg(all(test, feature = "sim-drive"))]
    sim_manual: std::sync::atomic::AtomicBool,
    /// Test only: ticks run by simulator threads.
    #[cfg(all(test, feature = "sim-drive"))]
    sim_ticks: std::sync::atomic::AtomicU64,
}

/// Drops `workers` (or the last handle to them) on a short-lived thread:
/// their drop joins the routing threads, which may be busy with a search
/// (or, on a routing thread, be the caller). No caller ever waits for that.
/// `None` when the thread cannot start: they are then dropped here, which
/// blocks but is correct.
pub(crate) fn drop_elsewhere(workers: impl Send + 'static) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("brumie-nav-close".into())
        .spawn(move || drop(workers))
        .ok()
}

/// Locks `m`, carrying on after a panic elsewhere.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Navigator {
    fn build(pack: Arc<PackHandle>, options: WorkerOptions) -> Arc<Navigator> {
        let has_routing = pack.loaded().routing().is_some();
        let has_search = pack.loaded().search().is_some();
        Arc::new_cyclic(|me: &Weak<Navigator>| {
            let workers = has_routing.then(|| {
                let me = me.clone();
                let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                    if let Some(nav) = me.upgrade() {
                        nav.drain();
                    }
                });
                Arc::new(RoutingWorkers::spawn_with(pack.shared(), notify, options))
            });
            Navigator {
                has_routing,
                has_search,
                clock: Instant::now(),
                #[cfg(test)]
                skew_ms: std::sync::atomic::AtomicU64::new(0),
                #[cfg(test)]
                notify_hold: (Mutex::new(false), Condvar::new()),
                #[cfg(test)]
                notify_held: std::sync::atomic::AtomicUsize::new(0),
                #[cfg(test)]
                closer: Mutex::new(None),
                state: Mutex::new(State {
                    closed: false,
                    workers,
                    last_fix: None,
                    trip: None,
                    options: RouteOptions::ALLOW_ALL,
                    next_plan: 1,
                    plan: Weak::new(),
                    plans: Vec::new(),
                    #[cfg(feature = "sim-drive")]
                    sim_thread: None,
                }),
                plan_cv: Condvar::new(),
                search: Mutex::new(SearchScratch::new()),
                #[cfg(feature = "sim-drive")]
                me: me.clone(),
                #[cfg(all(test, feature = "sim-drive"))]
                sim_manual: std::sync::atomic::AtomicBool::new(false),
                #[cfg(all(test, feature = "sim-drive"))]
                sim_ticks: std::sync::atomic::AtomicU64::new(0),
                pack,
            }
        })
    }

    /// Test only: a navigator whose workers run with `options` (gates).
    #[cfg(test)]
    pub(crate) fn with_options(pack: Arc<PackHandle>, options: WorkerOptions) -> Arc<Navigator> {
        Self::build(pack, options)
    }

    /// Test only: moves the trip clock on by `ms`.
    #[cfg(test)]
    pub(crate) fn advance_clock_ms(&self, ms: u64) {
        self.skew_ms
            .fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
    }

    /// Test only: makes `notify` wait at its start (`true`) or go on.
    #[cfg(test)]
    pub(crate) fn hold_notify(&self, hold: bool) {
        *lock(&self.notify_hold.0) = hold;
        self.notify_hold.1.notify_all();
    }

    /// Test only: `notify` calls that waited at the hold.
    #[cfg(test)]
    pub(crate) fn notify_held(&self) -> usize {
        self.notify_held.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Test only: waits until the workers stopped by `close` are gone.
    #[cfg(test)]
    pub(crate) fn join_closer(&self) {
        if let Some(t) = lock(&self.closer).take() {
            t.join().expect("the closer thread ends");
        }
    }

    /// Test only: the latest fix as stored.
    #[cfg(test)]
    pub(crate) fn stored_fix(&self) -> Option<Fix> {
        lock(&self.state).last_fix
    }

    /// Test only: the oldest routing answer not taken yet.
    #[cfg(test)]
    pub(crate) fn next_result(&self) -> Option<JobResult> {
        self.lock().workers.as_ref()?.try_recv()
    }

    /// Test only: plans waiting for an answer.
    #[cfg(test)]
    pub(crate) fn waiting_plans(&self) -> usize {
        lock(&self.state).plans.len()
    }

    /// `fix` is at most [`STALE_FIX_S`] old.
    fn is_fresh(&self, fix: &Fix) -> bool {
        (self.now_ms().saturating_sub(fix.time_ms) as f64) <= STALE_FIX_S * 1000.0
    }

    /// The latest fix, unless older than [`STALE_FIX_S`].
    fn fresh_fix(&self, s: &State) -> Option<Fix> {
        s.last_fix.filter(|f| self.is_fresh(f))
    }

    /// The latest fix, fresh or not; `None` before the first and once
    /// closed.
    pub(crate) fn position(&self) -> Option<Position> {
        let s = self.lock();
        s.last_fix.map(|f| Position {
            pos: f.pos,
            accuracy_m: f.accuracy_m,
            fresh: self.is_fresh(&f),
        })
    }

    /// Where a plan starts: `from`, else the latest fix.
    fn start_of(&self, s: &State, from: Option<GeoPoint>) -> Result<LonLat, NavError> {
        match from {
            Some(p) => Ok(p.into()),
            None => Ok(self.fresh_fix(s).ok_or(NavError::NoPosition)?.pos),
        }
    }

    /// Stops `workers` without waiting for them (see [`drop_elsewhere`]).
    fn stop_workers(&self, workers: Option<Arc<RoutingWorkers>>) {
        let closer = workers.and_then(drop_elsewhere);
        #[cfg(test)]
        if closer.is_some() {
            *lock(&self.closer) = closer;
        }
        #[cfg(not(test))]
        drop(closer);
    }

    /// Ms on the trip clock. Read under the navigator lock, so fixes and
    /// frames see it in order.
    fn now_ms(&self) -> u64 {
        let ms = u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
        #[cfg(all(test, feature = "sim-drive"))]
        let ms = if self.sim_manual.load(std::sync::atomic::Ordering::SeqCst) {
            0
        } else {
            ms
        };
        #[cfg(test)]
        let ms = ms.saturating_add(self.skew_ms.load(std::sync::atomic::Ordering::SeqCst));
        ms
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// The workers' `notify` (on a routing thread, without the workers'
    /// lock): takes every result.
    fn drain(&self) {
        #[cfg(test)]
        {
            let held = lock(&self.notify_hold.0);
            if *held {
                self.notify_held
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            drop(
                self.notify_hold
                    .1
                    .wait_while(held, |h| *h)
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
        let mut s = self.lock();
        let Some(workers) = s.workers.clone() else {
            return;
        };
        let mut answered = false;
        let mut plan: Option<Arc<RoutePlan>> = None;
        while let Some(result) = workers.try_recv() {
            match result {
                JobResult::Route { id, result, .. } => {
                    answered |= s.answer(id, PlanAnswer::Route(result));
                }
                JobResult::Superseded { id } => {
                    answered |= s.answer(id, PlanAnswer::Superseded);
                    if let Some(p) = s.plan(id) {
                        p.end(NavError::Superseded);
                    }
                }
                JobResult::Choice {
                    id,
                    route_type,
                    route,
                    ..
                } => {
                    if let Some(p) = s.plan(id) {
                        p.push(route_type, route);
                        plan = Some(p);
                    }
                }
                JobResult::ChoicesDone { id, error } => {
                    if let Some(p) = s.plan(id) {
                        p.finish(error.map(NavError::from));
                        plan = Some(p);
                    }
                }
                nav => {
                    if let Some(t) = s.trip.as_mut() {
                        let before = t.view.trip().options.tolls_allowed;
                        // Only the trip's own results: nothing comes back.
                        let _ = t.view.accept(nav, &workers);
                        let allowed = t.view.trip().options.tolls_allowed;
                        if allowed != before {
                            // A toll switch found no route and went back.
                            t.toll_failures = t.toll_failures.saturating_add(1);
                            t.failed_tolls_allowed = before;
                            // Unless the choice was set again meanwhile.
                            if t.set_toll_option {
                                s.options.tolls_allowed = allowed;
                            }
                        }
                    }
                }
            }
        }
        drop(s);
        if answered {
            self.plan_cv.notify_all();
        }
        // After the lock: it takes long, and the render thread waits for
        // the lock. Only one plan gets answers while it is held.
        if let Some(p) = plan {
            p.fold();
        }
        // Dropped after the lock: if `close` ran meanwhile this may be the
        // last handle; its drop (on this routing thread) joins only the
        // other routing thread.
        drop(workers);
    }

    /// The running simulated trip: `Closed`, or `NotAvailable` without one.
    #[cfg(feature = "sim-drive")]
    fn sim_trip(s: &mut State) -> Result<(&DriveView, &mut crate::sim::SimTrip), NavError> {
        if s.closed {
            return Err(NavError::Closed);
        }
        let t = s.trip.as_mut().ok_or(NavError::NotAvailable)?;
        let sim = t.sim.as_mut().ok_or(NavError::NotAvailable)?;
        Ok((&t.view, sim))
    }

    /// One tick of the simulator's thread (see `crate::sim`). Nothing once
    /// `stop` is set: it is set under this lock.
    #[cfg(feature = "sim-drive")]
    pub(crate) fn sim_tick(&self, stop: &std::sync::atomic::AtomicBool) {
        let mut s = self.lock();
        if stop.load(std::sync::atomic::Ordering::SeqCst) || s.closed {
            return;
        }
        #[cfg(test)]
        self.sim_ticks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.step_sim(&mut s);
    }

    /// Advances the simulated trip to the simulated clock's now.
    #[cfg(feature = "sim-drive")]
    fn step_sim(&self, s: &mut State) {
        let wall = self.now_ms();
        let State { trip, workers, .. } = s;
        if let (Some(t), Some(w)) = (trip.as_mut(), workers.as_ref())
            && let Some(sim) = t.sim.as_mut()
            && let Some(fix) = sim.tick(self.pack.loaded(), &mut t.view, w, wall)
        {
            t.took(&fix);
        }
    }

    /// Test only: the next simulated trip runs without its thread, and the
    /// trip clock moves only by `advance_clock_ms` / `sim_advance_ms`.
    #[cfg(all(test, feature = "sim-drive"))]
    pub(crate) fn sim_manual(&self) {
        self.sim_manual
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Test only: moves the trip clock on by `ms` and runs one tick, as
    /// the thread would.
    #[cfg(all(test, feature = "sim-drive"))]
    pub(crate) fn sim_advance_ms(&self, ms: u64) {
        self.advance_clock_ms(ms);
        let mut s = self.lock();
        self.step_sim(&mut s);
    }

    /// Test only: the simulated clock, for a simulated trip.
    #[cfg(all(test, feature = "sim-drive"))]
    pub(crate) fn sim_now_ms(&self) -> Option<u64> {
        let s = self.lock();
        let wall = self.now_ms();
        s.trip.as_ref()?.sim.as_ref().map(|sim| sim.now_ms(wall))
    }

    /// Test only: ticks run by simulator threads so far.
    #[cfg(all(test, feature = "sim-drive"))]
    pub(crate) fn sim_ticks(&self) -> u64 {
        self.sim_ticks.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The pack's search index; `None` once closed.
    fn index(&self) -> Option<SearchIndex<'_>> {
        if self.lock().closed {
            return None;
        }
        self.pack.loaded().search()
    }

    /// What the map draws for the trip at the trip clock's now, for
    /// `camera`; `None` without a trip. Short: one overlay build.
    pub(crate) fn drive_frame(&self, camera: &Camera, night: bool) -> Option<DriveFrame> {
        let mut s = self.lock();
        let t = s.trip.as_mut()?;
        let now = t.now_ms(self.now_ms());
        let moving = t.moving();
        // Read before the frame too: drawing a new fix clears its `pending`
        // flag, and a still fix leaves nothing else that says it is new.
        // That frame must be drawn (never skipped as unchanged).
        let undrawn = t.view.settling(now);
        let (overlay, follow) = t.view.frame(now, camera, night, moving);
        let generation = t.view.state().generation;
        // A route switch is always drawn, whatever `settling` says.
        let switched = t.drawn_generation.replace(generation) != Some(generation);
        Some(DriveFrame {
            overlay,
            follow,
            active: switched || undrawn || t.view.settling(now),
        })
    }
}

#[uniffi::export]
impl Navigator {
    /// Navigation on `pack`. The routing threads start only when the pack
    /// has a routing graph.
    #[uniffi::constructor]
    pub fn new(pack: Arc<PackHandle>) -> Arc<Navigator> {
        Self::build(pack, WorkerOptions::default())
    }

    pub fn has_routing(&self) -> bool {
        self.has_routing
    }

    /// False when the pack has no search index, or one this version cannot
    /// read.
    pub fn has_search(&self) -> bool {
        self.has_search
    }

    /// Takes a GPS fix: kept as the latest (only that one) and fed to a
    /// running trip. Stamped with the trip clock.
    pub fn on_fix(&self, fix: GpsFix) {
        let mut s = self.lock();
        if s.closed {
            return;
        }
        let fix = Fix {
            pos: LonLat {
                lon: fix.lon,
                lat: fix.lat,
            },
            speed_mps: fix.speed_mps.unwrap_or(f32::NAN),
            bearing_deg: fix.bearing_deg.unwrap_or(f32::NAN),
            accuracy_m: fix.accuracy_m.unwrap_or(DEFAULT_ACCURACY_M),
            time_ms: self.now_ms(),
        };
        s.last_fix = Some(fix);
        let State { trip, workers, .. } = &mut *s;
        // A simulated trip takes only the simulator's fixes.
        if let (Some(t), Some(w)) = (trip.as_mut().filter(|t| !t.simulated()), workers.as_ref()) {
            t.view.on_fix(&fix, w);
            t.took(&fix);
        }
    }

    /// True when the latest fix is at most [`STALE_FIX_S`] old.
    pub fn has_position(&self) -> bool {
        let s = self.lock();
        self.fresh_fix(&s).is_some()
    }

    /// Places matching `query`, ranked near `near`; at most `max` (clamped
    /// to 20), and the category the query names. Blocking: call it off the
    /// UI thread. Empty without a search index and once closed.
    pub fn search(&self, query: String, near: GeoPoint, max: u32) -> SearchAnswer {
        let Some(index) = self.index() else {
            return SearchAnswer {
                hits: Vec::new(),
                category: None,
            };
        };
        let mut scratch = lock(&self.search);
        SearchAnswer {
            hits: search::hits(&index, &mut scratch, &query, near, max),
            category: category_of_query(&query),
        }
    }

    /// The places of a category (an id of [`SearchAnswer`]) nearest to
    /// `near`, nearest first; at most `max` (clamped to 100). Blocking: call
    /// it off the UI thread. Empty without a search index and once closed.
    pub fn places_in_category(&self, category: u16, near: GeoPoint, max: u32) -> Vec<SearchHit> {
        self.index()
            .map(|index| search::nearby(&index, category, near, max))
            .unwrap_or_default()
    }

    /// The place of a label tapped on the map: its search entry, else what
    /// the label shows. `near` is the reference of its distance. Call it off
    /// the UI thread.
    pub fn describe(&self, label: MapLabel, near: GeoPoint) -> SearchHit {
        search::of_label(self.index().as_ref(), label, near)
    }

    /// A point picked on the map. `near` is the reference of its distance.
    pub fn point(&self, at: GeoPoint, near: GeoPoint) -> SearchHit {
        search::point(at, near)
    }

    /// What the next plans may use (everything by default). The toll choice
    /// also follows [`Self::toggle_tolls`] and the trip started last.
    pub fn options(&self) -> TripOptions {
        self.lock().options.into()
    }

    /// Sets what the next plans may use. A running trip is untouched.
    pub fn set_options(&self, o: TripOptions) {
        let mut s = self.lock();
        s.options = o.into();
        if let Some(t) = s.trip.as_mut() {
            t.set_toll_option = false;
        }
    }

    /// Starts searching the routes of every type from `from` (`None`: the
    /// latest fix) to `to`, with the current [`Self::options`]. Returns at
    /// once. It replaces the last plan, which ends with `Superseded`.
    pub fn plan_routes(
        &self,
        from: Option<GeoPoint>,
        to: GeoPoint,
    ) -> Result<Arc<RoutePlan>, NavError> {
        let to = LonLat::from(to);
        let mut s = self.lock();
        if s.closed {
            return Err(NavError::Closed);
        }
        let workers = s.workers.as_ref().ok_or(NavError::NoRouting)?;
        let from = self.start_of(&s, from)?;
        let (id, options) = (s.next_plan, s.options);
        let plan = RoutePlan::new(
            id,
            to,
            options,
            Arc::downgrade(&self.pack.shared()),
            Arc::downgrade(workers),
        );
        // Under the lock, so the last plan is also the last job. `submit`
        // never calls `notify`.
        workers.submit(Job::Choices {
            id,
            from,
            to,
            options,
        });
        s.next_plan += 1;
        let last = std::mem::replace(&mut s.plan, Arc::downgrade(&plan));
        if let Some(last) = last.upgrade() {
            last.end(NavError::Superseded);
        }
        Ok(plan)
    }

    /// The Fastest route from `from` (`None`: the latest fix) to `to`, with
    /// the current [`Self::options`]. Blocks until the routing
    /// thread answers: call it off the UI thread. A newer plan replaces one
    /// still queued (`Superseded`); `close` ends the wait (`Closed`).
    pub fn plan_fastest(
        &self,
        from: Option<GeoPoint>,
        to: GeoPoint,
    ) -> Result<Arc<PlannedRoute>, NavError> {
        let to = LonLat::from(to);
        let (id, workers, from, options) = {
            let mut s = self.lock();
            if s.closed {
                return Err(NavError::Closed);
            }
            let workers = s.workers.clone().ok_or(NavError::NoRouting)?;
            let from = self.start_of(&s, from)?;
            let id = s.next_plan;
            s.next_plan += 1;
            s.plans.push((id, None));
            (id, workers, from, s.options)
        };
        // `submit` never calls `notify`; the lock is free anyway.
        workers.submit(Job::Route {
            id,
            from,
            to,
            route_type: RouteType::Fastest,
            options,
        });
        let pack = Arc::downgrade(&self.pack.shared());
        // Not kept while waiting: `close` must be able to stop the threads.
        drop(workers);
        let mut s = self.lock();
        let answer = loop {
            if let Some(a) = s.take_answer(id) {
                break a;
            }
            if s.closed {
                s.forget(id);
                return Err(NavError::Closed);
            }
            s = self.plan_cv.wait(s).unwrap_or_else(PoisonError::into_inner);
        };
        drop(s);
        match answer {
            PlanAnswer::Route(Ok(route)) => Ok(Arc::new(PlannedRoute {
                route,
                trip: Trip {
                    destination: to,
                    route_type: RouteType::Fastest,
                    options,
                },
                pack,
            })),
            PlanAnswer::Route(Err(e)) => Err(e.into()),
            PlanAnswer::Superseded => Err(NavError::Superseded),
        }
    }

    /// Starts driving `route` (ending a running trip first). A simulated
    /// trip drives a simulated car from the route's start (debug builds;
    /// `NotAvailable` in builds without the simulator). A route planned on
    /// another pack is `Closed`: that pack was.
    pub fn start_trip(&self, route: Arc<PlannedRoute>, simulated: bool) -> Result<(), NavError> {
        if self.lock().closed {
            return Err(NavError::Closed);
        }
        if simulated && !cfg!(feature = "sim-drive") {
            return Err(NavError::NotAvailable);
        }
        if !Weak::ptr_eq(&route.pack, &Arc::downgrade(&self.pack.shared())) {
            return Err(NavError::Closed);
        }
        let planned = route.route.clone();
        let mut s = self.lock();
        if s.closed {
            return Err(NavError::Closed);
        }
        let workers = s.workers.clone().ok_or(NavError::NoRouting)?;
        let old = s.end_trip();
        s.options.tolls_allowed = route.trip.options.tolls_allowed;
        let view = DriveView::start(planned, route.trip, &workers);
        #[cfg(feature = "sim-drive")]
        let (sim, sim_thread) = if simulated {
            let sim = crate::sim::SimTrip::start(self.pack.loaded(), &view, self.now_ms())
                .ok_or(NavError::NoRouting);
            #[cfg(test)]
            let manual = self.sim_manual.load(std::sync::atomic::Ordering::SeqCst);
            #[cfg(not(test))]
            let manual = false;
            let thread = match &sim {
                Ok(_) if !manual => crate::sim::SimThread::spawn(self.me.clone()).map(Some),
                _ => Ok(None),
            };
            match (sim, thread) {
                (Ok(sim), Ok(thread)) => (Some(sim), thread),
                (Err(e), _) | (_, Err(e)) => {
                    view.stop(&workers);
                    drop(s);
                    old.join();
                    return Err(e);
                }
            }
        } else {
            (None, None)
        };
        s.trip = Some(Running {
            view,
            usable_fix_ms: None,
            drawn_generation: None,
            toll_failures: 0,
            failed_tolls_allowed: false,
            set_toll_option: false,
            #[cfg(feature = "sim-drive")]
            sim,
        });
        #[cfg(feature = "sim-drive")]
        {
            s.sim_thread = sim_thread;
        }
        drop(s);
        old.join();
        Ok(())
    }

    /// Ends the running trip, if any.
    pub fn end_trip(&self) {
        let stop = self.lock().end_trip();
        stop.join();
    }

    /// The running trip as the driving screen shows it; `None` without one.
    pub fn snapshot(&self) -> Option<TripSnapshot> {
        let s = self.lock();
        let t = s.trip.as_ref()?;
        let gps_alive = t.gps_alive(self.now_ms());
        let state = t.view.state();
        let maneuvers = &t.view.route().maneuvers;
        let current = state.maneuver.and_then(|i| maneuvers.get(i as usize));
        let then = state.maneuver.and_then(|i| maneuvers.get(i as usize + 1));
        Some(TripSnapshot {
            status: t.status(gps_alive),
            turn: current.map(TurnInfo::from),
            distance_to_turn_m: if current.is_some() {
                state.distance_to_maneuver_m
            } else {
                0.0
            },
            then_turn: then.map(TurnInfo::from),
            then_distance_m: match (current, then) {
                (Some(c), Some(_)) => c.distance_to_next_m,
                _ => 0.0,
            },
            speed_kmh: t
                .view
                .last_speed_mps()
                .filter(|v| gps_alive && *v >= 0.0)
                .map(|v| (v * 3.6).round().min(f32::from(u16::MAX)) as u16),
            speed_limit_kmh: (state.speed_limit_kmh > 0).then(|| u16::from(state.speed_limit_kmh)),
            remaining_m: state.remaining_m,
            remaining_s: state.remaining_s,
            tolls_allowed: t.view.trip().options.tolls_allowed,
            toll_failures: t.toll_failures,
            failed_tolls_allowed: t.failed_tolls_allowed,
            generation: state.generation,
            last_reroute_ms: t.view.last_reroute().map(|r| match r {
                RerouteTiming::Ready => 0,
                RerouteTiming::Urgent { ms } => ms,
            }),
            sim: t.sim_info(),
        })
    }

    /// Flips the toll choice: for the running trip (true when it switched
    /// to the other route at once), else for the next plan (false).
    pub fn toggle_tolls(&self) -> bool {
        let mut s = self.lock();
        if s.closed {
            return false;
        }
        let State {
            trip,
            workers,
            options,
            ..
        } = &mut *s;
        match (trip.as_mut(), workers.as_ref()) {
            (Some(t), Some(w)) => {
                let switched = t.view.toggle_tolls(w);
                options.tolls_allowed = t.view.trip().options.tolls_allowed;
                t.set_toll_option = true;
                switched
            }
            _ => {
                options.tolls_allowed = !options.tolls_allowed;
                false
            }
        }
    }

    /// Simulated trips: the time speed nearest `speed` among 1, 2, 4, 8 and
    /// 16. `NotAvailable` without a simulated trip (and in release builds).
    pub fn sim_set_time_speed(&self, speed: u32) -> Result<(), NavError> {
        #[cfg(feature = "sim-drive")]
        {
            let mut s = self.lock();
            let wall = self.now_ms();
            Self::sim_trip(&mut s)?.1.set_speed(wall, speed);
            Ok(())
        }
        #[cfg(not(feature = "sim-drive"))]
        {
            let _ = speed;
            Err(NavError::NotAvailable)
        }
    }

    /// Simulated trips: the next GPS quality (Clean, Normal, Poor, Tunnel,
    /// Clean...), returned. `NotAvailable` without a simulated trip.
    pub fn sim_cycle_gps(&self) -> Result<SimGps, NavError> {
        #[cfg(feature = "sim-drive")]
        {
            let mut s = self.lock();
            Ok(Self::sim_trip(&mut s)?.1.cycle_gps())
        }
        #[cfg(not(feature = "sim-drive"))]
        Err(NavError::NotAvailable)
    }

    /// Simulated trips: the car misses the next turn. False without a
    /// turn to miss (or while a wrong turn is under way). `NotAvailable`
    /// without a simulated trip.
    pub fn sim_wrong_turn(&self) -> Result<bool, NavError> {
        #[cfg(feature = "sim-drive")]
        {
            let mut s = self.lock();
            let (view, sim) = Self::sim_trip(&mut s)?;
            Ok(sim.wrong_turn(self.pack.loaded(), view))
        }
        #[cfg(not(feature = "sim-drive"))]
        Err(NavError::NotAvailable)
    }

    /// Ends the trip, forgets the fix, wakes waiting plans (`Closed`) and
    /// stops the routing threads. Later calls give `Closed` or do nothing.
    ///
    /// Kotlin calls it `shutdown()`: UniFFI's Kotlin objects already have a
    /// `close()` (`AutoCloseable`, which only releases the handle).
    #[uniffi::method(name = "shutdown")]
    pub fn close(&self) {
        let (workers, sim) = {
            let mut s = self.lock();
            s.closed = true;
            s.last_fix = None;
            s.plans.clear();
            s.end_plan();
            let sim = s.end_trip();
            (s.workers.take(), sim)
        };
        self.plan_cv.notify_all();
        // Outside the lock: the simulator's thread ticks under it.
        sim.join();
        // Outside the lock: a routing thread may wait for it in `notify`.
        self.stop_workers(workers);
    }
}

/// The last handle gone without `close` (Kotlin's `close()` / `destroy()`,
/// or the last `Arc` dropped in `notify`): the workers stop the same way,
/// without the dropping thread waiting for them.
impl Drop for Navigator {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        state.end_plan();
        // The simulator's thread can only be waiting to upgrade its `Weak`,
        // which fails now; on that thread itself, it is not joined.
        let sim = state.end_trip();
        let workers = state.workers.take();
        sim.join();
        // Never joins the closer here: this may run on a routing thread,
        // which the closer joins.
        self.stop_workers(workers);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pack::PackHandle;
    use brumie_host::Gate;
    use std::sync::mpsc;
    use std::time::Duration;

    pub(crate) const JAUDE: GeoPoint = GeoPoint {
        lon: 3.0822,
        lat: 45.7772,
    };
    pub(crate) const STATION: GeoPoint = GeoPoint {
        lon: 3.1003,
        lat: 45.7787,
    };
    /// 300 m from [`JAUDE`].
    pub(crate) const NORTH_OF_JAUDE: GeoPoint = GeoPoint {
        lat: JAUDE.lat + 0.0027,
        ..JAUDE
    };
    /// About 5 km east of the fixture's bounds (3.05 to 3.12 E, 45.76 to
    /// 45.80 N).
    pub(crate) const OUTSIDE: GeoPoint = GeoPoint {
        lon: 3.185,
        lat: 45.78,
    };

    pub(crate) fn nav() -> Arc<Navigator> {
        Navigator::new(PackHandle::test_fixture())
    }

    /// Runs `f` on its own thread and fails if it takes over 60 s (a
    /// deadlock would otherwise hang the test run).
    pub(crate) fn bounded<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(Duration::from_secs(60))
            .expect("finishes within 60 s")
    }

    pub(crate) fn fix_at(p: GeoPoint, bearing_deg: f32) -> GpsFix {
        GpsFix {
            lon: p.lon,
            lat: p.lat,
            speed_mps: Some(10.0),
            bearing_deg: Some(bearing_deg),
            accuracy_m: Some(5.0),
        }
    }

    /// The point `d` metres along `shape` and the bearing of its segment.
    pub(crate) fn along(shape: &[LonLat], d: f64) -> (GeoPoint, f32) {
        let mut left = d;
        for w in shape.windows(2) {
            let k = w[0].lat.to_radians().cos();
            let dx = (w[1].lon - w[0].lon) * k * 111_195.0;
            let dy = (w[1].lat - w[0].lat) * 111_195.0;
            let len = dx.hypot(dy);
            if left <= len && len > 0.0 {
                let t = left / len;
                let bearing = dx.atan2(dy).to_degrees().rem_euclid(360.0) as f32;
                return (
                    GeoPoint {
                        lon: w[0].lon + (w[1].lon - w[0].lon) * t,
                        lat: w[0].lat + (w[1].lat - w[0].lat) * t,
                    },
                    bearing,
                );
            }
            left -= len;
        }
        panic!("past the route's end");
    }

    #[test]
    fn plan_from_a_point_gives_a_fastest_route() {
        let n = nav();
        assert!(n.has_routing());
        let r = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        assert!(r.length_m() > 0.0);
        assert!(r.duration_s() > 0.0);
        let _ = r.uses_tolls();
        n.close();
    }

    #[test]
    fn plan_without_position_is_no_position() {
        let n = nav();
        assert!(!n.has_position());
        assert_eq!(
            n.plan_fastest(None, STATION).err(),
            Some(NavError::NoPosition)
        );
        n.close();
    }

    #[test]
    fn plan_uses_the_latest_fix() {
        let n = nav();
        n.on_fix(fix_at(OUTSIDE, 0.0));
        n.on_fix(fix_at(JAUDE, 0.0));
        assert!(n.has_position());
        let r = bounded({
            let n = n.clone();
            move || n.plan_fastest(None, STATION)
        });
        // From OUTSIDE (the older fix) there is no road near the origin.
        assert!(r.is_ok(), "{:?}", r.err());
        n.close();
    }

    #[test]
    fn plan_far_from_roads_is_an_error() {
        let n = nav();
        let r = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), OUTSIDE)
        });
        assert_eq!(r.err(), Some(NavError::NoRoadNearDestination));
        n.close();
    }

    #[test]
    fn pack_without_routing_has_no_navigation() {
        let n = Navigator::new(PackHandle::tiles_only_fixture());
        assert!(!n.has_routing());
        n.on_fix(fix_at(JAUDE, 0.0));
        assert_eq!(
            n.plan_fastest(Some(JAUDE), STATION).err(),
            Some(NavError::NoRouting)
        );
        assert_eq!(
            n.plan_fastest(None, STATION).err(),
            Some(NavError::NoRouting)
        );
        assert!(!n.has_search());
        assert!(n.search("jaude".into(), JAUDE, 20).hits.is_empty());
        assert!(n.snapshot().is_none());
        assert!(!n.toggle_tolls());
        n.close();
    }

    /// The fixture with another version number on its Search section.
    pub(crate) fn resigned_with_search_version(version: u16) -> Arc<PackHandle> {
        use brumie_core::pack::SectionKind;
        PackHandle::resigned_fixture(
            &[
                SectionKind::MapTiles,
                SectionKind::Routing,
                SectionKind::Search,
            ],
            |kind, data| {
                if kind == SectionKind::Search {
                    data[4..6].copy_from_slice(&version.to_le_bytes());
                }
            },
        )
    }

    /// A route across the fixture.
    pub(crate) fn planned(n: &Arc<Navigator>) -> Arc<PlannedRoute> {
        let n = n.clone();
        bounded(move || n.plan_fastest(Some(JAUDE), STATION)).expect("a route")
    }

    /// Waits for what another thread does; fails after 30 s.
    pub(crate) fn spin_until(done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(30), "never happened");
            std::thread::yield_now();
        }
    }

    #[test]
    fn real_trip_follows_fixes() {
        let n = nav();
        let route = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        assert!(n.snapshot().is_none(), "no trip yet");
        n.start_trip(route.clone(), false).expect("starts");
        let first = n.snapshot().expect("a trip");
        assert_eq!(first.status, TripStatus::WaitingForFix);
        assert!(first.sim.is_none());
        assert!(first.tolls_allowed, "tolls allowed by default");
        let shape = route.route.shape.clone();
        let mut seen = Vec::new();
        for i in 0..20 {
            let (p, bearing) = along(&shape, 5.0 + 10.0 * f64::from(i));
            n.advance_clock_ms(1000);
            n.on_fix(fix_at(p, bearing));
            let s = n.snapshot().expect("a trip");
            assert_eq!(s.status, TripStatus::OnRoute, "fix {i}");
            assert!(s.turn.is_some(), "fix {i}");
            assert_eq!(s.speed_kmh, Some(36));
            seen.push(s.remaining_m);
        }
        assert!(
            seen.last().unwrap() + 150.0 < seen[0],
            "remaining went from {} to {}",
            seen[0],
            seen.last().unwrap()
        );
        assert!(seen.windows(2).all(|w| w[1] <= w[0] + 1e-6));
        n.end_trip();
        assert!(n.snapshot().is_none());
        n.close();
    }

    /// Every turn of a trip, and the one after it, down to the arrival.
    #[test]
    fn then_turn_is_the_one_after_the_next() {
        let n = nav();
        let route = planned(&n);
        n.start_trip(route.clone(), false).expect("starts");
        let maneuvers = &route.route.maneuvers;
        let length: f64 = route.length_m();
        let (mut d, mut turns, mut last) = (5.0, 0, None);
        while d < length - 40.0 {
            let (p, bearing) = along(&route.route.shape, d);
            n.advance_clock_ms(1000);
            n.on_fix(fix_at(p, bearing));
            let s = n.snapshot().expect("a trip");
            let i = n.lock().trip.as_ref().unwrap().view.state().maneuver;
            let i = i.expect("a maneuver ahead") as usize;
            assert_eq!(s.turn, Some(TurnInfo::from(&maneuvers[i])));
            assert_eq!(s.then_turn, maneuvers.get(i + 1).map(TurnInfo::from));
            if s.then_turn.is_some() {
                assert_eq!(s.then_distance_m, maneuvers[i].distance_to_next_m);
                turns += 1;
            } else {
                assert_eq!(s.then_distance_m, 0.0);
                last = s.turn;
            }
            d += 10.0;
        }
        assert!(turns > 0);
        // Nothing comes after the arrival.
        assert_eq!(last.expect("the last leg").kind, TurnKind::Arrive);
        n.close();
    }

    /// 0: the exit is not known. The app then says no number.
    #[test]
    fn roundabout_without_an_exit_number_keeps_0() {
        let turn = TurnInfo::from(&Maneuver {
            kind: ManeuverKind::Roundabout,
            shape_index: 3,
            distance_to_next_m: 100.0,
            street: String::new(),
            road_ref: "D 941".into(),
            roundabout_exit: 0,
            roundabout_turn_deg: Some(-90),
            lanes: Vec::new(),
            edge_index: 2,
            toward: String::new(),
        });
        assert_eq!((turn.kind, turn.roundabout_exit), (TurnKind::Roundabout, 0));
        assert_eq!(turn.roundabout_turn_deg, Some(-90));
        assert_eq!(turn.road_ref, "D 941");
    }

    /// Off at a junction whose wrong exits have their routes already.
    #[test]
    fn ready_switch_takes_0_ms() {
        use brumie_core::nav::{is_decision, wrong_exits};
        use brumie_core::routing::{Graph, SearchScratch as Search, route_from_edge};
        let n = nav();
        let route = planned(&n);
        let r = &route.route;
        let src = n.pack.loaded().routing().expect("routing");
        let m = (r.maneuvers.iter())
            .position(|m| is_decision(m.kind))
            .expect("a turn");
        let junction_m: f64 = r.maneuvers[..m].iter().map(|m| m.distance_to_next_m).sum();
        let exit = wrong_exits(&mut Graph::new(&src), r, m as u32)[0];
        let wrong = route_from_edge(
            &src,
            exit,
            STATION.into(),
            RouteType::Fastest,
            RouteOptions::ALLOW_ALL,
            &mut Search::new(),
        )
        .expect("a route from the wrong exit");

        n.start_trip(route.clone(), false).expect("starts");
        // To 50 m before the junction, 10 m each second.
        let steps = ((junction_m - 50.0).max(0.0) / 10.0) as u32;
        for i in 0..=steps {
            let (p, bearing) = along(&r.shape, f64::from(i) * 10.0);
            n.advance_clock_ms(1000);
            n.on_fix(fix_at(p, bearing));
        }
        assert_eq!(n.snapshot().expect("a trip").last_reroute_ms, None);
        spin_until(|| n.lock().trip.as_ref().unwrap().view.state().ready_routes > 0);
        for d in [30.0, 40.0, 50.0] {
            let (p, bearing) = along(&wrong.shape, d);
            n.advance_clock_ms(if d == 30.0 { 8000 } else { 1000 });
            n.on_fix(fix_at(p, bearing));
        }
        let s = n.snapshot().expect("a trip");
        assert_eq!((s.generation, s.last_reroute_ms), (1, Some(0)));
        n.close();
    }

    #[test]
    fn drive_frame_follows_the_trip() {
        use brumie_core::geo::project;
        use brumie_core::view::Camera;
        let n = nav();
        let camera = |p: GeoPoint| Camera {
            center: project(p.into()),
            zoom: 17.0,
            width: 400,
            height: 600,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        };
        assert!(n.drive_frame(&camera(JAUDE), false).is_none());
        let route = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        n.start_trip(route.clone(), false).expect("starts");
        let (p, bearing) = along(&route.route.shape, 20.0);
        n.on_fix(fix_at(p, bearing));
        let f = n.drive_frame(&camera(p), true).expect("a frame");
        assert!(f.overlay.puck.is_some() && f.follow.is_some());
        assert!(!f.overlay.lines.is_empty());
        assert!(f.active, "a new fix is drawn");
        n.end_trip();
        assert!(n.drive_frame(&camera(p), true).is_none());
        n.close();
    }

    /// A new fix at speed 0, at the spot already drawn, still makes the
    /// frame that draws it active; the frame after that is not.
    #[test]
    fn drive_frame_marks_a_new_still_fix() {
        use brumie_core::geo::project;
        use brumie_core::view::Camera;
        let n = nav();
        let route = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        n.start_trip(route.clone(), false).expect("starts");
        let (p, bearing) = along(&route.route.shape, 20.0);
        let still = GpsFix {
            speed_mps: Some(0.0),
            ..fix_at(p, bearing)
        };
        let camera = Camera {
            center: project(p.into()),
            zoom: 17.0,
            width: 400,
            height: 600,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        };
        n.on_fix(still);
        let mut settled = false;
        for _ in 0..200 {
            n.advance_clock_ms(16);
            if !n.drive_frame(&camera, false).expect("a frame").active {
                settled = true;
                break;
            }
        }
        assert!(settled, "a still car settles");
        n.advance_clock_ms(1000);
        n.on_fix(still);
        n.advance_clock_ms(16);
        assert!(n.drive_frame(&camera, false).expect("a frame").active);
        n.advance_clock_ms(16);
        assert!(!n.drive_frame(&camera, false).expect("a frame").active);
        n.close();
    }

    #[test]
    fn fix_without_optional_fields_is_accepted() {
        let n = nav();
        let route = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        n.start_trip(route.clone(), false).expect("starts");
        let (p, _) = along(&route.route.shape, 20.0);
        n.on_fix(GpsFix {
            lon: p.lon,
            lat: p.lat,
            speed_mps: None,
            bearing_deg: None,
            accuracy_m: None,
        });
        let s = n.snapshot().expect("a trip");
        assert_ne!(s.status, TripStatus::WaitingForFix);
        assert_eq!(s.speed_kmh, None);
        let stored = n.stored_fix().expect("kept");
        assert!(stored.speed_mps.is_nan() && stored.bearing_deg.is_nan());
        assert_eq!(stored.accuracy_m, 50.0);
        assert!(n.has_position());
        n.close();
    }

    #[test]
    fn stale_fix_is_no_position() {
        let n = nav();
        n.on_fix(fix_at(JAUDE, 0.0));
        n.advance_clock_ms(29_000);
        assert!(n.has_position(), "29 s old still counts");
        n.advance_clock_ms(2_000);
        assert!(!n.has_position(), "31 s old is stale");
        assert_eq!(
            n.plan_fastest(None, STATION).err(),
            Some(NavError::NoPosition)
        );
        // A new fix counts again.
        n.on_fix(fix_at(JAUDE, 0.0));
        assert!(n.has_position());
        n.close();
    }

    /// `close` (Kotlin: on the main thread) never waits for a routing
    /// thread, even one busy with a job.
    #[test]
    fn close_does_not_wait_for_a_busy_routing_thread() {
        bounded(|| {
            let n = nav();
            n.hold_notify(true);
            let (tx, rx) = mpsc::channel();
            let planner = n.clone();
            std::thread::spawn(move || {
                let _ = tx.send(planner.plan_fastest(Some(JAUDE), STATION));
            });
            // The urgent thread finished the search and is held in notify.
            let start = std::time::Instant::now();
            while n.notify_held() == 0 {
                assert!(start.elapsed() < Duration::from_secs(30), "never notified");
                std::thread::yield_now();
            }
            let (done_tx, done_rx) = mpsc::channel();
            let closer = n.clone();
            std::thread::spawn(move || {
                closer.close();
                let _ = done_tx.send(());
            });
            let closed = done_rx.recv_timeout(Duration::from_millis(200));
            // Let the routing thread go whatever happened, so nothing hangs.
            n.hold_notify(false);
            assert!(closed.is_ok(), "close waited for the routing thread");
            let r = rx
                .recv_timeout(Duration::from_secs(10))
                .expect("the plan returns");
            assert!(matches!(r, Err(NavError::Closed)), "{:?}", r.map(|_| ()));
            n.join_closer();
        });
    }

    #[test]
    fn close_during_plan_returns_error() {
        bounded(|| {
            let gate = Gate::closed();
            let n = Navigator::with_options(
                PackHandle::test_fixture(),
                WorkerOptions {
                    urgent_gate: Some(gate.clone()),
                    ..WorkerOptions::default()
                },
            );
            let (tx, rx) = mpsc::channel();
            let planner = n.clone();
            std::thread::spawn(move || {
                let _ = tx.send(planner.plan_fastest(Some(JAUDE), STATION));
            });
            // Wait until the plan is queued behind the closed gate.
            let start = std::time::Instant::now();
            while n.waiting_plans() == 0 {
                assert!(start.elapsed() < Duration::from_secs(10), "never queued");
                std::thread::yield_now();
            }
            n.close();
            let r = rx
                .recv_timeout(Duration::from_secs(10))
                .expect("the plan returns within 10 s");
            assert!(
                matches!(r, Err(NavError::Closed | NavError::Superseded)),
                "{:?}",
                r.map(|_| ())
            );
            // Later calls are errors or no-ops.
            assert_eq!(
                n.plan_fastest(Some(JAUDE), STATION).err(),
                Some(NavError::Closed)
            );
            n.on_fix(fix_at(JAUDE, 0.0));
            assert!(!n.has_position());
            assert!(n.snapshot().is_none());
            assert!(!n.toggle_tolls());
            n.end_trip();
            n.close();
        });
    }

    #[test]
    fn a_newer_plan_supersedes_a_queued_one() {
        bounded(|| {
            let gate = Gate::closed();
            let n = Navigator::with_options(
                PackHandle::test_fixture(),
                WorkerOptions {
                    urgent_gate: Some(gate.clone()),
                    ..WorkerOptions::default()
                },
            );
            let spawn_plan = |to| {
                let (tx, rx) = mpsc::channel();
                let planner = n.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(planner.plan_fastest(Some(JAUDE), to));
                });
                rx
            };
            let wait_for = |count| {
                let start = std::time::Instant::now();
                while n.waiting_plans() < count {
                    assert!(start.elapsed() < Duration::from_secs(10), "never queued");
                    std::thread::yield_now();
                }
            };
            let first = spawn_plan(STATION);
            wait_for(1);
            let second = spawn_plan(STATION);
            wait_for(2);
            // The first answer comes once the urgent thread notifies.
            gate.open();
            let a = first.recv_timeout(Duration::from_secs(30)).expect("first");
            let b = second
                .recv_timeout(Duration::from_secs(30))
                .expect("second");
            assert_eq!(a.err(), Some(NavError::Superseded));
            assert!(b.is_ok());
            n.close();
        });
    }

    #[test]
    fn toggle_tolls_without_a_trip_sets_the_next_plan() {
        let n = nav();
        assert!(!n.toggle_tolls(), "nothing to switch");
        let route = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        assert!(!route.trip.options.tolls_allowed);
        n.start_trip(route, false).expect("starts");
        assert!(!n.snapshot().expect("a trip").tolls_allowed);
        n.close();
    }

    /// A trip on the fixture, started, and its route's shape.
    fn real_trip(n: &Arc<Navigator>) -> Vec<LonLat> {
        let route = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        n.start_trip(route.clone(), false).expect("starts");
        route.route.shape.clone()
    }

    #[test]
    fn a_trip_without_fixes_has_lost_its_gps() {
        let n = nav();
        let shape = real_trip(&n);
        n.advance_clock_ms(60_000);
        let s = n.snapshot().expect("a trip");
        assert_eq!(s.status, TripStatus::WaitingForFix, "no fix yet: not lost");
        let (p, bearing) = along(&shape, 20.0);
        n.on_fix(fix_at(p, bearing));
        n.advance_clock_ms(4000);
        let s = n.snapshot().expect("a trip");
        assert_eq!((s.status, s.speed_kmh), (TripStatus::OnRoute, Some(36)));
        n.advance_clock_ms(1000);
        let s = n.snapshot().expect("a trip");
        assert_eq!((s.status, s.speed_kmh), (TripStatus::GpsLost, None));
        // The next fix brings everything back.
        let (p, bearing) = along(&shape, 80.0);
        n.on_fix(fix_at(p, bearing));
        let s = n.snapshot().expect("a trip");
        assert_eq!((s.status, s.speed_kmh), (TripStatus::OnRoute, Some(36)));
        assert!(s.turn.is_some());
        n.close();
    }

    /// The driver sees the same frozen numbers as without a fix.
    #[test]
    fn unusable_fixes_do_not_keep_the_gps_alive() {
        let n = nav();
        let shape = real_trip(&n);
        let (p, bearing) = along(&shape, 20.0);
        let vague = GpsFix {
            accuracy_m: Some(80.0),
            ..fix_at(p, bearing)
        };
        n.on_fix(vague);
        let s = n.snapshot().expect("a trip");
        assert_eq!((s.status, s.speed_kmh), (TripStatus::WaitingForFix, None));
        n.on_fix(fix_at(p, bearing));
        assert_eq!(n.snapshot().unwrap().status, TripStatus::OnRoute);
        for _ in 0..4 {
            n.advance_clock_ms(1000);
            n.on_fix(vague);
            assert_eq!(n.snapshot().unwrap().status, TripStatus::OnRoute);
        }
        n.advance_clock_ms(1000);
        n.on_fix(vague);
        let s = n.snapshot().expect("a trip");
        assert_eq!((s.status, s.speed_kmh), (TripStatus::GpsLost, None));
        n.on_fix(fix_at(p, bearing));
        assert_eq!(n.snapshot().unwrap().status, TripStatus::OnRoute);
        n.close();
    }

    #[test]
    fn an_arrived_trip_stays_arrived_without_gps() {
        let n = nav();
        let shape = real_trip(&n);
        let end = GeoPoint::from(*shape.last().unwrap());
        n.on_fix(fix_at(end, 0.0));
        assert_eq!(n.snapshot().unwrap().status, TripStatus::Arrived);
        n.advance_clock_ms(60_000);
        let s = n.snapshot().expect("a trip");
        assert_eq!((s.status, s.speed_kmh), (TripStatus::Arrived, None));
        n.close();
    }

    /// Options of the next plan's route.
    fn next_plan_tolls(n: &Arc<Navigator>) -> bool {
        bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route")
        .trip
        .options
        .tolls_allowed
    }

    /// A trip whose toll alternative never comes: a toggle has to reroute.
    fn trip_without_toll_alternative(fix: impl Fn(&[LonLat]) -> GpsFix) -> Arc<Navigator> {
        let n = Navigator::with_options(
            PackHandle::test_fixture(),
            WorkerOptions {
                bg_gate: Some(Gate::closed()),
                ..WorkerOptions::default()
            },
        );
        let shape = real_trip(&n);
        n.on_fix(fix(&shape));
        n
    }

    fn wait_for_trip(n: &Navigator, done: impl Fn(&TripSnapshot) -> bool) -> TripSnapshot {
        let start = Instant::now();
        loop {
            let s = n.snapshot().expect("a trip");
            if done(&s) {
                return s;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "no answer");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_toll_toggle_that_reroutes_sets_the_next_plan() {
        let n = trip_without_toll_alternative(|shape| {
            let (p, bearing) = along(shape, 20.0);
            fix_at(p, bearing)
        });
        assert!(!n.toggle_tolls(), "not at once");
        let s = wait_for_trip(&n, |s| s.generation == 1);
        assert!(!s.tolls_allowed && s.toll_failures == 0);
        assert!(!next_plan_tolls(&n));
        n.close();
    }

    /// The trip goes back to its old setting: the next plan too.
    #[test]
    fn a_failed_toll_toggle_leaves_the_next_plan_alone() {
        // No road near the car: the reroute has no start.
        let n = trip_without_toll_alternative(|_| fix_at(OUTSIDE, 0.0));
        assert!(!n.toggle_tolls(), "not at once");
        let s = wait_for_trip(&n, |s| s.tolls_allowed);
        assert_eq!(s.generation, 0, "the same route");
        assert!(next_plan_tolls(&n));
        n.close();
    }

    #[test]
    fn failed_toll_switch_is_counted() {
        let n = trip_without_toll_alternative(|_| fix_at(OUTSIDE, 0.0));
        assert_eq!(n.snapshot().expect("a trip").toll_failures, 0);
        for failures in 1..=2 {
            assert!(!n.toggle_tolls(), "not at once");
            spin_until(|| n.snapshot().expect("a trip").toll_failures == failures);
            let s = n.snapshot().expect("a trip");
            assert!(s.tolls_allowed && s.generation == 0, "went back");
            assert!(!s.failed_tolls_allowed, "no route without tolls");
        }
        // Switched again before the app read the failure: still the same one.
        n.toggle_tolls();
        assert!(!n.snapshot().expect("a trip").failed_tolls_allowed);
        // The next trip starts from zero.
        real_trip(&n);
        assert_eq!(n.snapshot().expect("a trip").toll_failures, 0);
        n.close();
    }

    #[test]
    fn a_failed_toll_toggle_keeps_options_set_meanwhile() {
        let n = trip_without_toll_alternative(|_| fix_at(OUTSIDE, 0.0));
        // The answer waits until the options are set.
        n.hold_notify(true);
        assert!(!n.toggle_tolls(), "not at once");
        let set = TripOptions {
            tolls_allowed: false,
            highways_allowed: false,
        };
        n.set_options(set);
        n.hold_notify(false);
        spin_until(|| n.snapshot().expect("a trip").toll_failures == 1);
        assert!(n.snapshot().expect("a trip").tolls_allowed, "went back");
        assert_eq!(n.options(), set);
        n.close();
    }

    #[test]
    fn options_are_for_the_next_plans() {
        let n = nav();
        let all = TripOptions {
            tolls_allowed: true,
            highways_allowed: true,
        };
        let none = TripOptions {
            tolls_allowed: false,
            highways_allowed: false,
        };
        assert_eq!(n.options(), all);
        n.toggle_tolls();
        assert!(!n.options().tolls_allowed, "the same toll choice");
        n.set_options(all);
        real_trip(&n);
        n.set_options(none);
        // Route again: a routing answer for the trip leaves the choice alone.
        for _ in 0..10 {
            n.advance_clock_ms(1000);
            n.on_fix(fix_at(NORTH_OF_JAUDE, 270.0));
        }
        let s = wait_for_trip(&n, |s| s.generation > 0);
        assert!(s.tolls_allowed, "the trip is untouched");
        assert_eq!(n.options(), none);
        let options = planned(&n).trip.options;
        assert!(!options.tolls_allowed && !options.highways_allowed);
        n.close();
    }

    #[test]
    fn position_is_the_latest_fix() {
        let n = nav();
        assert!(n.position().is_none());
        n.on_fix(fix_at(STATION, 0.0));
        n.on_fix(fix_at(JAUDE, 0.0));
        let p = n.position().expect("a position");
        assert!(p.fresh && p.pos == JAUDE.into() && p.accuracy_m == 5.0);
        n.advance_clock_ms(31_000);
        let p = n.position().expect("kept");
        assert!(!p.fresh && p.pos == JAUDE.into());
        n.close();
        assert!(n.position().is_none());
    }

    #[test]
    fn a_route_of_another_pack_does_not_start() {
        let (n, other) = (nav(), nav());
        let route = planned(&other);
        assert_eq!(n.start_trip(route, false), Err(NavError::Closed));
        assert!(n.snapshot().is_none());
        n.close();
        other.close();
    }

    #[cfg(not(feature = "sim-drive"))]
    #[test]
    fn simulated_trip_needs_the_feature() {
        let n = nav();
        let route = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        assert_eq!(
            n.start_trip(route.clone(), true).err(),
            Some(NavError::NotAvailable)
        );
        assert!(n.snapshot().is_none());
        // The simulator's calls are stubs, with or without a trip.
        n.start_trip(route, false).expect("starts");
        assert_eq!(n.sim_set_time_speed(4), Err(NavError::NotAvailable));
        assert_eq!(n.sim_cycle_gps(), Err(NavError::NotAvailable));
        assert_eq!(n.sim_wrong_turn(), Err(NavError::NotAvailable));
        assert!(n.snapshot().expect("a trip").sim.is_none());
        n.close();
    }

    #[test]
    fn debug_hides_positions() {
        let p = GeoPoint {
            lon: 3.0822123,
            lat: 45.7772456,
        };
        let fix = GpsFix {
            lon: p.lon,
            lat: p.lat,
            speed_mps: Some(3.5),
            bearing_deg: None,
            accuracy_m: Some(7.0),
        };
        let position = Position {
            pos: p.into(),
            accuracy_m: 7.0,
            fresh: true,
        };
        let text = format!("{p:?} {fix:?} {position:?}");
        for n in ["3.08", "45.77", "3,08", "45,77"] {
            assert!(!text.contains(n), "a coordinate is printed: {text}");
        }
        assert!(text.contains("<hidden>"));
        let n = nav();
        let route = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        let text = format!("{route:?}");
        assert!(!text.contains("3.0") && !text.contains("45.7"), "{text}");
        n.close();
    }
}
