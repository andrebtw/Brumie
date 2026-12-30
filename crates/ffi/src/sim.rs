// SPDX-License-Identifier: GPL-3.0-or-later
//! The simulated drive of debug builds (feature `sim-drive`, which Gradle
//! enables for debug APKs only, with `dev-key`). Release builds hold none
//! of this: the `sim_*` calls of [`Navigator`] are `NotAvailable` stubs.
//!
//! A simulated trip drives a host [`SimCar`] along the trip's route. A
//! `brumie-sim` thread wakes every [`TICK`], advances the car to the
//! simulated clock and feeds its fix (at most one, generated in memory and
//! handed straight to the trip: nothing records or replays fixes) to the
//! trip's `DriveView`. After a route switch the car first follows the new
//! route. Real GPS fixes never reach a simulated trip.
//!
//! The simulated clock is `sim_ms = base_sim + wall_elapsed × time_speed`
//! (wall: the navigator's trip clock), rebased when the speed changes. The
//! fixes and the trip's frames are both stamped with it, so the puck
//! glides at the simulated speed.
//!
//! # Threads
//!
//! The thread holds a `Weak` to the navigator and does each tick under the
//! navigator lock (bounded: one fix matched, a route path rebuilt after a
//! switch). It is stopped by `end_trip`, `start_trip` and `close` (and the
//! navigator's drop): its stop flag is set under the navigator lock, so no
//! tick runs after that, and it is joined after the lock is released. It
//! never joins itself: if the thread drops the last handle, the
//! navigator's drop runs on it and only sets the flag.

use brumie_core::nav::Fix;
use brumie_core::routing::Graph;
use brumie_host::sim::{GpsQuality, SimCar, SimTurn, TIME_SPEEDS};
use brumie_host::{DriveView, LoadedPack, RoutingWorkers};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::nav::{NavError, Navigator, SimGps, SimInfo};

/// How often the thread advances the car.
pub(crate) const TICK: Duration = Duration::from_millis(50);
/// Simulated seconds a finished path still delivers fixes, for arrival.
const FINISH_GRACE_S: u64 = 5;
/// A tick moves the car by at most this much wall time (× the time speed):
/// after a stall the simulated clock skips the gap instead of the car
/// leaping ahead.
const MAX_STEP_MS: u64 = 500;
/// The simulator's noise seed: every simulated drive of a route is alike.
const SEED: u64 = 0x5EED_B2A1_E000_0001;

/// `sim_ms = base_sim_ms + (wall_ms - base_wall_ms) × speed`.
struct SimClock {
    base_sim_ms: u64,
    base_wall_ms: u64,
    speed: u32,
}

impl SimClock {
    fn at(&self, wall_ms: u64) -> u64 {
        let elapsed = wall_ms.saturating_sub(self.base_wall_ms);
        self.base_sim_ms
            .saturating_add(elapsed.saturating_mul(u64::from(self.speed)))
    }

    /// From `wall_ms` on, the clock reads `sim_ms` and runs at `speed`.
    fn rebase(&mut self, wall_ms: u64, sim_ms: u64, speed: u32) {
        *self = SimClock {
            base_sim_ms: sim_ms,
            base_wall_ms: wall_ms,
            speed,
        };
    }
}

fn sim_gps(q: GpsQuality) -> SimGps {
    match q {
        GpsQuality::Clean => SimGps::Clean,
        GpsQuality::Normal => SimGps::Normal,
        GpsQuality::Poor => SimGps::Poor,
        GpsQuality::Tunnel => SimGps::Tunnel,
    }
}

/// The simulated part of a trip: the car and its clock. It holds a
/// simulated position: nothing here prints.
pub(crate) struct SimTrip {
    car: SimCar,
    clock: SimClock,
    /// The simulator's clock when its path ended.
    finished_at_ms: Option<u64>,
}

impl SimTrip {
    /// A car at the start of `view`'s route, time speed 1, Normal GPS; the
    /// simulated clock starts at 0 at `wall_ms`. `None` without routing.
    pub(crate) fn start(pack: &LoadedPack, view: &DriveView, wall_ms: u64) -> Option<SimTrip> {
        let src = pack.routing()?;
        let car = SimCar::start(
            &mut Graph::new(&src),
            view.route(),
            view.state().generation,
            SEED,
        );
        Some(SimTrip {
            car,
            clock: SimClock {
                base_sim_ms: 0,
                base_wall_ms: wall_ms,
                speed: TIME_SPEEDS[0],
            },
            finished_at_ms: None,
        })
    }

    /// The simulated clock at `wall_ms`.
    pub(crate) fn now_ms(&self, wall_ms: u64) -> u64 {
        self.clock.at(wall_ms)
    }

    /// The simulated time the car was driven up to: behind [`Self::now_ms`]
    /// until the next tick.
    pub(crate) fn driven_ms(&self) -> u64 {
        self.car.now_ms()
    }

    /// False once arrived, or once the path ended and its last fixes had
    /// [`FINISH_GRACE_S`] simulated seconds to arrive (a dead end after a
    /// wrong turn never arrives): the car stops, only the clock runs.
    pub(crate) fn moving(&self, view: &DriveView) -> bool {
        view.state().status != brumie_core::nav::NavStatus::Arrived
            && self
                .finished_at_ms
                .is_none_or(|t| self.car.now_ms() < t + FINISH_GRACE_S * 1000)
    }

    pub(crate) fn info(&self) -> SimInfo {
        SimInfo {
            time_speed: self.clock.speed,
            gps: sim_gps(self.car.quality()),
        }
    }

    /// One tick at `wall_ms`: follows a new route (or its own again after a
    /// wrong road that ended on it), advances the car to the
    /// simulated clock and feeds its fix to `view`. The fix, when one came.
    pub(crate) fn tick(
        &mut self,
        pack: &LoadedPack,
        view: &mut DriveView,
        workers: &RoutingWorkers,
        wall_ms: u64,
    ) -> Option<Fix> {
        let state = view.state();
        // Without a new route, a wrong road that came back onto the route
        // still gets its last fixes first: a new route may follow from them.
        let resume = !self.moving(view) && self.car.ended_on_route(&state);
        if (self.car.needs_follow(&state) || resume)
            && let Some(src) = pack.routing()
        {
            self.car.follow(&mut Graph::new(&src), view.route(), &state);
            // A new path: the car moves again, whatever the old one's end.
            self.finished_at_ms = None;
        }
        let car_ms = self.car.now_ms();
        let limit = car_ms.saturating_add(MAX_STEP_MS * u64::from(self.clock.speed));
        let mut target = self.clock.at(wall_ms);
        if target > limit {
            self.clock.rebase(wall_ms, limit, self.clock.speed);
            target = limit;
        }
        let dt_s = target.saturating_sub(car_ms) as f64 / 1000.0;
        if !self.moving(view) {
            self.car.sim().idle(dt_s);
            return None;
        }
        let fix = self.car.sim().advance(dt_s);
        if self.car.sim().finished() && self.finished_at_ms.is_none() {
            self.finished_at_ms = Some(self.car.now_ms());
        }
        let fix = fix?;
        view.on_fix(&fix, workers);
        Some(fix)
    }

    /// The time speed nearest `speed` among [`TIME_SPEEDS`] (the lower on
    /// a tie), from `wall_ms` on.
    pub(crate) fn set_speed(&mut self, wall_ms: u64, speed: u32) {
        let speed = TIME_SPEEDS
            .iter()
            .copied()
            .min_by_key(|s| s.abs_diff(speed))
            .unwrap_or(1);
        let now = self.clock.at(wall_ms);
        self.clock.rebase(wall_ms, now, speed);
    }

    /// Clean → Normal → Poor → Tunnel → Clean; the new quality.
    pub(crate) fn cycle_gps(&mut self) -> SimGps {
        let next = match self.car.quality() {
            GpsQuality::Clean => GpsQuality::Normal,
            GpsQuality::Normal => GpsQuality::Poor,
            GpsQuality::Poor => GpsQuality::Tunnel,
            GpsQuality::Tunnel => GpsQuality::Clean,
        };
        self.car.sim().set_quality(next);
        sim_gps(next)
    }

    /// Misses the next decision maneuver. False without a target, while
    /// a wrong turn is under way, or once the car stopped.
    pub(crate) fn wrong_turn(&mut self, pack: &LoadedPack, view: &DriveView) -> bool {
        if !self.moving(view) {
            return false;
        }
        let Some(src) = pack.routing() else {
            return false;
        };
        self.car.turn(
            &mut Graph::new(&src),
            view.route(),
            &view.state(),
            SimTurn::MissNext,
        )
    }
}

/// The `brumie-sim` thread of one simulated trip.
pub(crate) struct SimThread {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl SimThread {
    /// Starts ticking `nav`'s simulated trip.
    pub(crate) fn spawn(nav: Weak<Navigator>) -> Result<SimThread, NavError> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = thread::Builder::new()
            .name("brumie-sim".into())
            .spawn(move || run(&nav, &flag))
            .map_err(|_| NavError::NotAvailable)?;
        Ok(SimThread { stop, handle })
    }

    /// No tick starts after this. Call it under the navigator lock.
    pub(crate) fn signal(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.thread().unpark();
    }

    /// Stops the thread and waits for it, unless it is the caller (the
    /// navigator dropped on it): then it ends after this tick on its own.
    /// Call it without the navigator lock.
    pub(crate) fn stop(self) {
        self.signal();
        if self.handle.thread().id() != thread::current().id() {
            let _ = self.handle.join();
        }
    }
}

fn run(nav: &Weak<Navigator>, stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        thread::park_timeout(TICK);
        let Some(nav) = nav.upgrade() else {
            return;
        };
        nav.sim_tick(stop);
        // May be the last handle: the navigator's drop then runs here and
        // only signals this thread.
        drop(nav);
    }
}

#[cfg(test)]
mod tests {
    use crate::nav::tests::{JAUDE, OUTSIDE, STATION, bounded, fix_at, nav};
    use crate::nav::{Navigator, PlannedRoute, SimGps, SimInfo, TripStatus};
    use brumie_core::geo::project;
    use brumie_core::view::Camera;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn planned(n: &Arc<Navigator>) -> Arc<PlannedRoute> {
        bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route")
    }

    /// A simulated trip stepped by hand (no thread), driven until on route.
    fn manual_trip() -> Arc<Navigator> {
        let n = nav();
        n.sim_manual();
        n.start_trip(planned(&n), true).expect("starts");
        for _ in 0..200 {
            n.sim_advance_ms(50);
            if n.snapshot().expect("a trip").status == TripStatus::OnRoute {
                return n;
            }
        }
        panic!("never on route");
    }

    #[test]
    fn simulated_trip_arrives() {
        let n = nav();
        n.sim_manual();
        let route = planned(&n);
        let len = route.length_m();
        assert!((1000.0..4000.0).contains(&len), "{len} m");
        n.start_trip(route, true).expect("starts");
        let s = n.snapshot().expect("a trip");
        assert_eq!(s.status, TripStatus::WaitingForFix);
        assert_eq!(
            s.sim,
            Some(SimInfo {
                time_speed: 1,
                gps: SimGps::Normal
            })
        );
        n.sim_set_time_speed(100).expect("simulated");
        assert_eq!(n.snapshot().unwrap().sim.unwrap().time_speed, 16);
        n.sim_set_time_speed(5).expect("simulated");
        assert_eq!(n.snapshot().unwrap().sim.unwrap().time_speed, 4);
        n.sim_set_time_speed(16).expect("simulated");
        let mut on_route = false;
        loop {
            n.sim_advance_ms(50);
            let s = n.snapshot().expect("a trip");
            on_route |= s.status == TripStatus::OnRoute;
            if s.status == TripStatus::Arrived {
                break;
            }
            let t = n.sim_now_ms().expect("simulated");
            assert!(t <= 600_000, "not arrived within 10 simulated min");
        }
        assert!(on_route);
        n.close();
    }

    /// The simulated clock runs at the time speed and is rebased when it
    /// changes.
    #[test]
    fn sim_clock_follows_the_time_speed() {
        let n = nav();
        n.sim_manual();
        n.start_trip(planned(&n), true).expect("starts");
        assert_eq!(n.sim_now_ms(), Some(0));
        n.sim_set_time_speed(4).expect("simulated");
        for _ in 0..20 {
            n.sim_advance_ms(50);
        }
        assert_eq!(n.sim_now_ms(), Some(4000));
        n.sim_set_time_speed(1).expect("simulated");
        for _ in 0..20 {
            n.sim_advance_ms(50);
        }
        assert_eq!(n.sim_now_ms(), Some(5000));
        n.close();
    }

    fn camera() -> Camera {
        Camera {
            center: project(STATION.into()),
            zoom: 16.0,
            width: 400,
            height: 600,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        }
    }

    /// Once arrived and the puck has settled, the map stops drawing.
    #[test]
    fn simulated_frames_settle_after_arrival() {
        let n = nav();
        n.sim_manual();
        n.start_trip(planned(&n), true).expect("starts");
        n.sim_set_time_speed(16).expect("simulated");
        let camera = camera();
        let mut active = 0;
        for _ in 0..20_000 {
            n.sim_advance_ms(50);
            let f = n.drive_frame(&camera, true).expect("a frame");
            if f.active {
                active += 1;
            } else if n.snapshot().unwrap().status == TripStatus::Arrived {
                assert!(active > 10, "frames were drawn while driving");
                n.close();
                return;
            }
        }
        panic!("frames never settled after arrival");
    }

    /// Metres between two world points near Clermont.
    fn world_m(a: brumie_core::geo::WorldPoint, b: brumie_core::geo::WorldPoint) -> f64 {
        let k = STATION.lat.to_radians().cos();
        (a.x - b.x).hypot(a.y - b.y) * 40_075_017.0 * k
    }

    /// Frames run on the simulated clock: at time speed 16 the puck keeps
    /// up with the car. On the trip clock, which this test keeps 16 times
    /// slower, it would lag far behind the fixes.
    #[test]
    fn simulated_frames_use_the_simulated_clock() {
        let n = nav();
        n.sim_manual();
        let route = planned(&n);
        let start = project(route.route.shape[0]);
        let len = route.length_m();
        n.start_trip(route, true).expect("starts");
        n.sim_set_time_speed(16).expect("simulated");
        let camera = camera();
        // 2 s of wall time: 32 simulated s.
        let mut last = None;
        for _ in 0..40 {
            n.sim_advance_ms(50);
            let f = n.drive_frame(&camera, true).expect("a frame");
            assert!(f.active);
            last = f.overlay.puck.map(|p| p.pos);
        }
        let s = n.snapshot().unwrap();
        let driven = len - s.remaining_m;
        let moved = world_m(start, last.expect("a puck"));
        assert!(driven > 100.0, "the car drove {driven} m");
        assert!(
            moved > driven * 0.8,
            "the puck moved {moved} m, the car {driven} m"
        );
        n.close();
    }

    #[test]
    fn wrong_turn_reroutes() {
        let n = manual_trip();
        let before = n.snapshot().unwrap();
        assert!(before.last_reroute_ms.is_none());
        assert!(n.sim_wrong_turn().expect("simulated"), "a target");
        let start = n.sim_now_ms().unwrap();
        let after = loop {
            n.sim_advance_ms(50);
            let mut s = n.snapshot().unwrap();
            if s.status == TripStatus::Rerouting {
                // The routing thread answers in real time.
                let wait = Instant::now();
                while s.generation == before.generation && wait.elapsed() < Duration::from_secs(10)
                {
                    std::thread::sleep(Duration::from_millis(2));
                    s = n.snapshot().unwrap();
                }
            }
            if s.generation > before.generation {
                break s;
            }
            let t = n.sim_now_ms().unwrap() - start;
            assert!(t <= 90_000, "no reroute within 90 simulated s");
        };
        assert!(after.last_reroute_ms.is_some());
        // The car follows the new route to the destination (without it,
        // it would drive the wrong road to its end and stop there).
        n.sim_set_time_speed(16).expect("simulated");
        let start = n.sim_now_ms().unwrap();
        loop {
            n.sim_advance_ms(50);
            let s = n.snapshot().unwrap();
            if s.status == TripStatus::Rerouting {
                let wait = Instant::now();
                while n.snapshot().unwrap().status == TripStatus::Rerouting
                    && wait.elapsed() < Duration::from_secs(10)
                {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            if s.status == TripStatus::Arrived {
                break;
            }
            let t = n.sim_now_ms().unwrap() - start;
            assert!(t <= 600_000, "not arrived after the reroute");
        }
        n.close();
    }

    /// A wrong road that ends back on the route gives no new route: the car
    /// goes on along the route it still has.
    #[test]
    fn a_wrong_road_back_on_the_route_does_not_stop_the_car() {
        use brumie_core::nav::Trip;
        use brumie_core::routing::{Graph, RouteOptions, RouteType, SearchScratch, route_choices};
        use brumie_host::sim::SimPath;
        use brumie_host::{DriveView, RoutingWorkers, load_pack, read_public_key};

        let testdata = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let key = (0, read_public_key(&testdata.join("dev.pub")).unwrap());
        let pack =
            Arc::new(load_pack(&testdata.join("clermont.brumiepack"), &[key]).expect("loads"));
        let workers = RoutingWorkers::spawn(pack.clone(), Arc::new(|| {}));
        let src = pack.routing().expect("routing");
        let options = RouteOptions::ALLOW_ALL;
        let (from, destination) = (JAUDE.into(), STATION.into());
        let cards = route_choices(&src, from, destination, options, &mut SearchScratch::new())
            .expect("choices");
        let route = cards[0].route.clone();
        let trip = Trip {
            destination,
            route_type: RouteType::Fastest,
            options,
        };
        let mut view = DriveView::start(route.clone(), trip, &workers);
        let mut sim = super::SimTrip::start(&pack, &view, 0).expect("routing");
        while sim.cycle_gps() != SimGps::Clean {}
        // The "wrong road" from point 1 is a stretch of the route itself,
        // which ends about halfway.
        let mid = route.shape.len() / 2;
        sim.car.turn_to(&mut Graph::new(&src), 1, route.edges[0]);
        let road = SimPath::from_points(route.shape[1..=mid].to_vec(), vec![10.0]);
        sim.car.sim().plan_turn(1, road);
        assert!(!sim.car.on_route_path());

        for tick in 1..=12_000_u64 {
            sim.tick(&pack, &mut view, &workers, tick * 50);
            if view.state().status == brumie_core::nav::NavStatus::Arrived {
                assert_eq!(view.state().generation, 0, "no new route came");
                return;
            }
        }
        panic!("the car stopped before the destination");
    }

    #[test]
    fn real_fixes_are_ignored_in_simulation() {
        let n = manual_trip();
        for _ in 0..15 {
            n.on_fix(fix_at(OUTSIDE, 90.0));
            n.sim_advance_ms(1000);
            assert_eq!(n.snapshot().unwrap().status, TripStatus::OnRoute);
        }
        n.close();
    }

    /// The tunnel's silence shows, in simulated time, and ends with it.
    #[test]
    fn a_tunnel_loses_the_gps_at_every_time_speed() {
        for speed in [1, 2, 4, 8, 16] {
            let n = manual_trip();
            n.sim_set_time_speed(speed).expect("simulated");
            for _ in 0..200 / speed {
                n.sim_advance_ms(50);
                let s = n.snapshot().unwrap();
                assert_ne!(s.status, TripStatus::GpsLost, "x{speed}, no tunnel");
            }
            while n.sim_cycle_gps().expect("simulated") != SimGps::Tunnel {}
            let start = n.sim_now_ms().unwrap();
            let step = |until: TripStatus| {
                loop {
                    n.sim_advance_ms(50);
                    let s = n.snapshot().unwrap();
                    let t = n.sim_now_ms().unwrap() - start;
                    if (s.status == TripStatus::GpsLost) == (until == TripStatus::GpsLost) {
                        return (t, s);
                    }
                    assert!(t <= 20_000, "x{speed}: never {until:?}");
                }
            };
            let (t, s) = step(TripStatus::GpsLost);
            assert_eq!(s.speed_kmh, None);
            assert!((4000..=6000).contains(&t), "x{speed}: lost after {t} ms");
            let (t, s) = step(TripStatus::OnRoute);
            assert!(s.speed_kmh.is_some());
            assert!((9000..=12_000).contains(&t), "x{speed}: back after {t} ms");
            n.close();
        }
    }

    /// A stalled simulator thread is not a tunnel: its car did not move.
    #[test]
    fn a_stalled_simulator_has_not_lost_its_gps() {
        let n = manual_trip();
        n.sim_set_time_speed(16).expect("simulated");
        n.advance_clock_ms(60_000);
        assert_eq!(n.snapshot().unwrap().status, TripStatus::OnRoute);
        n.close();
    }

    #[test]
    fn cycle_gps_goes_round() {
        let n = manual_trip();
        let got: Vec<SimGps> = (0..4).map(|_| n.sim_cycle_gps().unwrap()).collect();
        assert_eq!(
            got,
            [SimGps::Poor, SimGps::Tunnel, SimGps::Clean, SimGps::Normal]
        );
        n.close();
    }

    /// Waits up to 10 s for `f`.
    fn wait_for(mut f: impl FnMut() -> bool) {
        let start = Instant::now();
        while !f() {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The thread drives the trip, and stops (joined) on `end_trip`.
    #[test]
    fn end_trip_stops_the_thread() {
        bounded(|| {
            let n = nav();
            n.start_trip(planned(&n), true).expect("starts");
            n.sim_set_time_speed(16).expect("simulated");
            wait_for(|| n.snapshot().unwrap().status != TripStatus::WaitingForFix);
            assert!(n.sim_ticks() > 0);
            let start = Instant::now();
            n.end_trip();
            assert!(start.elapsed() < Duration::from_secs(1));
            assert!(n.snapshot().is_none());
            let ticks = n.sim_ticks();
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(n.sim_ticks(), ticks, "the thread still runs");
            assert!(n.snapshot().is_none());
            n.close();
        });
    }

    #[test]
    fn close_and_new_trips_stop_the_thread() {
        bounded(|| {
            let n = nav();
            let route = planned(&n);
            n.start_trip(route.clone(), true).expect("starts");
            wait_for(|| n.sim_ticks() > 0);
            // A real trip replaces it: no simulated fixes come any more.
            n.start_trip(route.clone(), false).expect("starts");
            let ticks = n.sim_ticks();
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(n.sim_ticks(), ticks);
            let s = n.snapshot().unwrap();
            assert_eq!(s.status, TripStatus::WaitingForFix);
            assert!(s.sim.is_none());
            assert_eq!(
                n.sim_wrong_turn().err(),
                Some(crate::NavError::NotAvailable)
            );
            n.start_trip(route, true).expect("starts");
            wait_for(|| n.sim_ticks() > ticks);
            let start = Instant::now();
            n.close();
            assert!(start.elapsed() < Duration::from_secs(1));
            let ticks = n.sim_ticks();
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(n.sim_ticks(), ticks);
            n.join_closer();
        });
    }
}
