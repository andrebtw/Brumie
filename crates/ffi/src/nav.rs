// SPDX-License-Identifier: GPL-3.0-or-later
//! Position, planning and trips for the phone apps.
//!
//! One [`Navigator`] per opened pack. It keeps the latest GPS fix (only the
//! latest: no trace), plans a Fastest route on the pack's routing threads,
//! and drives one trip at a time with a [`DriveView`].
//!
//! # Threads and locks
//!
//! * `state` (the navigator lock) holds the fix, the trip, the workers and
//!   the plans waiting for an answer. Everything done under it is bounded
//!   and short: matching a fix, building a frame's overlay, moving routing
//!   results and queueing jobs. No search or routing runs under it. It is
//!   taken after the `MapView` lock (render thread) and never takes one.
//! * The workers' own lock is only ever taken inside the navigator lock
//!   (`submit`, `set_generation`, `try_recv`), never the other way round:
//!   the workers call `notify` without their lock held.
//! * `search` guards the one reused search scratch; a search holds it, not
//!   the navigator lock.
//!
//! `notify` holds a `Weak` to the navigator. It takes the navigator lock and
//! drains every result: plan answers wake the waiting `plan_fastest` (one
//! condvar, answers keyed by job id), navigation results go to the trip.
//! [`Navigator::close`] (and the navigator's drop) never waits for the
//! routing threads: it hands the workers to a short-lived thread,
//! `brumie-nav-close`, whose drop joins them. A running search may take a
//! while, and `close` runs on Kotlin's main thread (or on a routing thread,
//! which must not join itself).
//!
//! Nothing here logs or stores a position (project rule 1): the `Debug` of
//! every type holding one prints `<hidden>`, and errors carry no strings.

use brumie_core::geo::LonLat;
use brumie_core::nav::{Fix, NavStatus, Trip};
use brumie_core::routing::{
    Lane, Maneuver, ManeuverKind, Route, RouteError, RouteOptions, RouteType,
};
use brumie_core::search::SearchScratch;
use brumie_core::view::{Camera, FollowInput};
use brumie_host::{
    DriveView, Job, JobResult, LoadedPack, RerouteTiming, RoutingWorkers, WorkerOptions,
};
use brumie_render_wgpu::MapOverlay;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use crate::pack::PackHandle;
use crate::search::{self, SearchHit};

/// Accuracy given to a fix that has none (m).
const DEFAULT_ACCURACY_M: f32 = 50.0;
/// A fix older than this (s, trip clock) is no position: planning from it
/// would start where the car no longer is. A running trip is unaffected.
pub(crate) const STALE_FIX_S: f64 = 30.0;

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
    pub lanes: Vec<LaneInfo>,
}

/// Road names tell where the route goes: hidden like positions.
impl fmt::Debug for TurnInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnInfo")
            .field("kind", &self.kind)
            .field("roads", &format_args!("<hidden>"))
            .field("roundabout_exit", &self.roundabout_exit)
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
            lanes: m.lanes.iter().map(LaneInfo::from).collect(),
        }
    }
}

/// Where a trip stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TripStatus {
    /// Started, no fix since.
    WaitingForFix,
    OnRoute,
    OffRoute,
    Rerouting,
    Arrived,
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
    /// `None`: unknown.
    pub speed_kmh: Option<u16>,
    pub speed_limit_kmh: Option<u16>,
    pub remaining_m: f64,
    pub remaining_s: f64,
    pub tolls_allowed: bool,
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
    pack: Weak<LoadedPack>,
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
#[cfg_attr(not(test), expect(dead_code, reason = "MapView draws it from Task 8"))]
pub(crate) struct DriveFrame {
    pub overlay: MapOverlay,
    pub follow: Option<FollowInput>,
    /// The next frame may differ: keep drawing.
    pub active: bool,
}

/// The answer to one plan.
enum PlanAnswer {
    Route(Result<Route, RouteError>),
    Superseded,
}

/// A running trip.
struct Running {
    view: DriveView,
    /// A fix came since the trip started.
    got_fix: bool,
    /// The route generation of the last frame drawn.
    #[cfg_attr(not(test), expect(dead_code, reason = "MapView draws it from Task 8"))]
    drawn_generation: Option<u32>,
}

/// Everything behind the navigator lock.
struct State {
    closed: bool,
    /// `None` without routing, and once closed.
    workers: Option<Arc<RoutingWorkers>>,
    /// The latest fix only.
    last_fix: Option<Fix>,
    trip: Option<Running>,
    /// The last toll choice, for the next plan.
    tolls_allowed: bool,
    next_plan: u64,
    /// Plans waiting: job id and, once it came, the answer.
    plans: Vec<(u64, Option<PlanAnswer>)>,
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

    fn forget(&mut self, id: u64) {
        self.plans.retain(|(i, _)| *i != id);
    }
}

/// Navigation on one pack: position, search, planning and the trip.
#[derive(uniffi::Object)]
pub struct Navigator {
    pack: Arc<PackHandle>,
    has_routing: bool,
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
}

/// Locks `m`, carrying on after a panic elsewhere.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Navigator {
    fn build(pack: Arc<PackHandle>, options: WorkerOptions) -> Arc<Navigator> {
        let has_routing = pack.loaded().routing().is_some();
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
                    tolls_allowed: true,
                    next_plan: 1,
                    plans: Vec::new(),
                }),
                plan_cv: Condvar::new(),
                search: Mutex::new(SearchScratch::new()),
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

    /// Test only: plans waiting for an answer.
    #[cfg(test)]
    pub(crate) fn waiting_plans(&self) -> usize {
        lock(&self.state).plans.len()
    }

    /// The latest fix, unless older than [`STALE_FIX_S`].
    fn fresh_fix(&self, s: &State) -> Option<Fix> {
        let now = self.now_ms();
        s.last_fix
            .filter(|f| (now.saturating_sub(f.time_ms) as f64) <= STALE_FIX_S * 1000.0)
    }

    /// Stops `workers` on a short-lived thread of its own: their drop
    /// joins the routing threads, which may be busy with a search (or, on
    /// a routing thread, be the caller). No caller ever waits for that.
    fn stop_workers(&self, workers: Option<Arc<RoutingWorkers>>) {
        let Some(workers) = workers else {
            return;
        };
        // If the thread cannot start, the closure (and the workers) is
        // dropped here instead: blocking, but correct.
        let spawned = std::thread::Builder::new()
            .name("brumie-nav-close".into())
            .spawn(move || drop(workers));
        #[cfg(test)]
        if let Ok(t) = spawned {
            *lock(&self.closer) = Some(t);
        }
        #[cfg(not(test))]
        drop(spawned);
    }

    /// Ms on the trip clock. Read under the navigator lock, so fixes and
    /// frames see it in order.
    fn now_ms(&self) -> u64 {
        let ms = u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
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
        while let Some(result) = workers.try_recv() {
            match result {
                JobResult::Route { id, result, .. } => {
                    answered |= s.answer(id, PlanAnswer::Route(result));
                }
                JobResult::Superseded { id } => {
                    answered |= s.answer(id, PlanAnswer::Superseded);
                }
                nav => {
                    if let Some(t) = s.trip.as_mut() {
                        // Route choices are never asked: nothing comes back.
                        let _ = t.view.accept(nav, &workers);
                    }
                }
            }
        }
        drop(s);
        if answered {
            self.plan_cv.notify_all();
        }
        // Dropped after the lock: if `close` ran meanwhile this may be the
        // last handle; its drop (on this routing thread) joins only the
        // other routing thread.
        drop(workers);
    }

    /// What the map draws for the trip at the trip clock's now, for
    /// `camera`; `None` without a trip. Short: one overlay build.
    #[cfg_attr(not(test), expect(dead_code, reason = "MapView draws it from Task 8"))]
    pub(crate) fn drive_frame(&self, camera: &Camera, night: bool) -> Option<DriveFrame> {
        let mut s = self.lock();
        let now = self.now_ms();
        let t = s.trip.as_mut()?;
        let moving = t.view.state().status != NavStatus::Arrived;
        let (overlay, follow) = t.view.frame(now, camera, night, moving);
        let generation = t.view.state().generation;
        // A route switch is always drawn, whatever `settling` says.
        let switched = t.drawn_generation.replace(generation) != Some(generation);
        Some(DriveFrame {
            overlay,
            follow,
            active: switched || t.view.settling(now),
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
        if let (Some(t), Some(w)) = (trip.as_mut(), workers.as_ref()) {
            t.view.on_fix(&fix, w);
            t.got_fix = true;
        }
    }

    /// True when the latest fix is at most [`STALE_FIX_S`] old.
    pub fn has_position(&self) -> bool {
        let s = self.lock();
        self.fresh_fix(&s).is_some()
    }

    /// Places matching `query`, ranked near `near`; at most `max` (clamped
    /// to 20). Blocking: call it off the UI thread. Empty without a search
    /// index and once closed.
    pub fn search(&self, query: String, near: GeoPoint, max: u32) -> Vec<SearchHit> {
        if self.lock().closed {
            return Vec::new();
        }
        let Some(index) = self.pack.loaded().search() else {
            return Vec::new();
        };
        let mut scratch = lock(&self.search);
        search::hits(&index, &mut scratch, &query, near, max)
    }

    /// The Fastest route from `from` (`None`: the latest fix) to `to`, with
    /// tolls as last chosen (allowed by default). Blocks until the routing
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
            let from = match from {
                Some(p) => LonLat::from(p),
                None => self.fresh_fix(&s).ok_or(NavError::NoPosition)?.pos,
            };
            let id = s.next_plan;
            s.next_plan += 1;
            s.plans.push((id, None));
            let options = RouteOptions {
                tolls_allowed: s.tolls_allowed,
                ..RouteOptions::ALLOW_ALL
            };
            (id, workers, from, options)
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
    /// trip is `NotAvailable` in builds without the simulator. A route
    /// planned on another pack is `NoRoute`.
    pub fn start_trip(&self, route: Arc<PlannedRoute>, simulated: bool) -> Result<(), NavError> {
        if self.lock().closed {
            return Err(NavError::Closed);
        }
        if simulated {
            return Err(NavError::NotAvailable);
        }
        if !Weak::ptr_eq(&route.pack, &Arc::downgrade(&self.pack.shared())) {
            return Err(NavError::NoRoute);
        }
        let planned = route.route.clone();
        let mut s = self.lock();
        if s.closed {
            return Err(NavError::Closed);
        }
        let workers = s.workers.clone().ok_or(NavError::NoRouting)?;
        if let Some(old) = s.trip.take() {
            old.view.stop(&workers);
        }
        s.tolls_allowed = route.trip.options.tolls_allowed;
        s.trip = Some(Running {
            view: DriveView::start(planned, route.trip, &workers),
            got_fix: false,
            drawn_generation: None,
        });
        Ok(())
    }

    /// Ends the running trip, if any.
    pub fn end_trip(&self) {
        let mut s = self.lock();
        let State { trip, workers, .. } = &mut *s;
        if let (Some(t), Some(w)) = (trip.take(), workers.as_ref()) {
            t.view.stop(w);
        }
    }

    /// The running trip as the driving screen shows it; `None` without one.
    pub fn snapshot(&self) -> Option<TripSnapshot> {
        let s = self.lock();
        let t = s.trip.as_ref()?;
        let state = t.view.state();
        let maneuvers = &t.view.route().maneuvers;
        let current = state.maneuver.and_then(|i| maneuvers.get(i as usize));
        let then = state.maneuver.and_then(|i| maneuvers.get(i as usize + 1));
        Some(TripSnapshot {
            status: if t.got_fix {
                state.status.into()
            } else {
                TripStatus::WaitingForFix
            },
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
                .filter(|v| *v >= 0.0)
                .map(|v| (v * 3.6).round().min(f32::from(u16::MAX)) as u16),
            speed_limit_kmh: (state.speed_limit_kmh > 0).then(|| u16::from(state.speed_limit_kmh)),
            remaining_m: state.remaining_m,
            remaining_s: state.remaining_s,
            tolls_allowed: t.view.trip().options.tolls_allowed,
            generation: state.generation,
            last_reroute_ms: t.view.last_reroute().map(|r| match r {
                RerouteTiming::Ready => 0,
                RerouteTiming::Urgent { ms } => ms,
            }),
            sim: None,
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
            tolls_allowed,
            ..
        } = &mut *s;
        match (trip.as_mut(), workers.as_ref()) {
            (Some(t), Some(w)) => {
                let switched = t.view.toggle_tolls(w);
                *tolls_allowed = t.view.trip().options.tolls_allowed;
                switched
            }
            _ => {
                *tolls_allowed = !*tolls_allowed;
                false
            }
        }
    }

    /// Ends the trip, forgets the fix, wakes waiting plans (`Closed`) and
    /// stops the routing threads. Later calls give `Closed` or do nothing.
    ///
    /// Kotlin calls it `shutdown()`: UniFFI's Kotlin objects already have a
    /// `close()` (`AutoCloseable`, which only releases the handle).
    #[uniffi::method(name = "shutdown")]
    pub fn close(&self) {
        let workers = {
            let mut s = self.lock();
            s.closed = true;
            s.last_fix = None;
            s.plans.clear();
            let workers = s.workers.take();
            if let (Some(t), Some(w)) = (s.trip.take(), workers.as_ref()) {
                t.view.stop(w);
            }
            workers
        };
        self.plan_cv.notify_all();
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
        let workers = state.workers.take();
        if let (Some(t), Some(w)) = (state.trip.take(), workers.as_ref()) {
            t.view.stop(w);
        }
        // Never joins the closer here: this may run on a routing thread,
        // which the closer joins.
        self.stop_workers(workers);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::PackHandle;
    use brumie_host::Gate;
    use std::sync::mpsc;
    use std::time::Duration;

    const JAUDE: GeoPoint = GeoPoint {
        lon: 3.0822,
        lat: 45.7772,
    };
    const STATION: GeoPoint = GeoPoint {
        lon: 3.1003,
        lat: 45.7787,
    };
    /// About 5 km east of the fixture's bounds (3.05 to 3.12 E, 45.76 to
    /// 45.80 N).
    const OUTSIDE: GeoPoint = GeoPoint {
        lon: 3.185,
        lat: 45.78,
    };

    fn nav() -> Arc<Navigator> {
        Navigator::new(PackHandle::test_fixture())
    }

    /// Runs `f` on its own thread and fails if it takes over 60 s (a
    /// deadlock would otherwise hang the test run).
    fn bounded<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(Duration::from_secs(60))
            .expect("finishes within 60 s")
    }

    fn fix_at(p: GeoPoint, bearing_deg: f32) -> GpsFix {
        GpsFix {
            lon: p.lon,
            lat: p.lat,
            speed_mps: Some(10.0),
            bearing_deg: Some(bearing_deg),
            accuracy_m: Some(5.0),
        }
    }

    /// The point `d` metres along `shape` and the bearing of its segment.
    fn along(shape: &[LonLat], d: f64) -> (GeoPoint, f32) {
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
        assert!(n.search("jaude".into(), JAUDE, 20).is_empty());
        assert!(n.snapshot().is_none());
        assert!(!n.toggle_tolls());
        n.close();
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
            n.start_trip(route, true).err(),
            Some(NavError::NotAvailable)
        );
        assert!(n.snapshot().is_none());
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
        let hit = SearchHit {
            name: "Place de Jaude".into(),
            context: "Clermont-Ferrand".into(),
            place: p,
            distance_m: 12.5,
        };
        let text = format!("{p:?} {fix:?} {hit:?}");
        for n in ["3.08", "45.77", "3,08", "45,77", "Jaude", "Clermont"] {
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
