// SPDX-License-Identifier: GPL-3.0-or-later
//! Glue between a core [`NavSession`] and the [`RoutingWorkers`].
//!
//! After every session call, [`NavDriver`] takes the session's jobs, turns
//! them into [`Job`]s, makes the session's generation current on the
//! workers and submits them. Results go back through [`NavDriver::accept`].
//!
//! The workers see `base + generation`, where `base` is one past the
//! workers' generation when the driver started: results of an earlier
//! driver's jobs (an earlier trip) never match this driver's, even though
//! both sessions count generations and `seq` from 0. Drive one trip per
//! workers at a time, and end it with [`NavDriver::stop`] so its queued
//! jobs never start.
use brumie_core::nav::{Fix, NavJob, NavJobKind, NavSession, NavState, Trip};
use brumie_core::routing::Route;
use std::sync::Arc;
use std::time::Instant;

use crate::routing::{Job, JobResult, RoutingWorkers};

/// How the last route switch while driving came about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RerouteTiming {
    /// An instant switch to a route computed in advance (a wrong exit).
    Ready,
    /// A reroute's result: `ms` from submitting its job to accepting it
    /// (wall clock).
    Urgent { ms: u32 },
}

/// Drives a [`NavSession`] with the routing threads.
pub struct NavDriver {
    session: NavSession,
    /// Added to the session's generation on the workers (see the module docs).
    base: u32,
    /// The current route for junction jobs: (generation, route). Built
    /// when a junction job of a new generation is first submitted.
    shared_route: Option<(u32, Arc<Route>)>,
    /// Reused buffer for the session's jobs.
    jobs: Vec<NavJob>,
    /// The last reroute submitted: its `seq` and when.
    reroute_sent: Option<(u32, Instant)>,
    last_reroute: Option<RerouteTiming>,
}

impl NavDriver {
    /// Starts following `route` and submits the session's first jobs.
    pub fn start(route: Route, trip: Trip, workers: &RoutingWorkers) -> Self {
        let mut d = Self {
            session: NavSession::new(route, trip),
            base: workers.generation().wrapping_add(1),
            shared_route: None,
            jobs: Vec::new(),
            reroute_sent: None,
            last_reroute: None,
        };
        d.flush(workers);
        d
    }

    /// Matches `fix` (see [`NavSession::update`]). An instant switch to a
    /// ready route sets [`Self::last_reroute`] to [`RerouteTiming::Ready`].
    pub fn update(&mut self, fix: &Fix, workers: &RoutingWorkers) -> NavState {
        let before = self.session.generation();
        let state = self.session.update(fix);
        if self.session.generation() != before {
            self.last_reroute = Some(RerouteTiming::Ready);
        }
        self.flush(workers);
        state
    }

    /// Hands a navigation result to the session and returns `None`, kept or
    /// not; a `Choice`, `ChoicesDone`, `Route` or `Superseded` result is not
    /// the driver's and is handed back.
    pub fn accept(&mut self, result: JobResult, workers: &RoutingWorkers) -> Option<JobResult> {
        match result {
            JobResult::Choice { .. }
            | JobResult::ChoicesDone { .. }
            | JobResult::Route { .. }
            | JobResult::Superseded { .. } => {
                return Some(result);
            }
            JobResult::Reroute {
                generation,
                seq,
                result,
                ..
            } => {
                let generation = generation.wrapping_sub(self.base);
                if self.session.accept_reroute(generation, seq, result) {
                    let ms = self
                        .reroute_sent
                        .filter(|(s, _)| *s == seq)
                        .map_or(0, |(_, at)| {
                            u32::try_from(at.elapsed().as_millis()).unwrap_or(u32::MAX)
                        });
                    self.last_reroute = Some(RerouteTiming::Urgent { ms });
                }
            }
            JobResult::TollAlternative {
                generation,
                seq,
                result,
            } => {
                let generation = generation.wrapping_sub(self.base);
                self.session
                    .accept_toll_alternative(generation, seq, result);
            }
            JobResult::Ready {
                generation,
                maneuver,
                exit,
                result,
                ..
            } => {
                let generation = generation.wrapping_sub(self.base);
                self.session
                    .accept_ready(generation, maneuver, exit, result);
            }
        }
        self.flush(workers);
        None
    }

    /// Flips the toll toggle (see [`NavSession::toggle_tolls`]). Leaves
    /// [`Self::last_reroute`] as it is.
    pub fn toggle_tolls(&mut self, workers: &RoutingWorkers) -> bool {
        let switched = self.session.toggle_tolls();
        self.flush(workers);
        switched
    }

    pub fn route(&self) -> &Route {
        self.session.route()
    }

    pub fn state(&self) -> NavState {
        self.session.state()
    }

    /// The trip with its current options (the toll toggle included).
    pub fn trip(&self) -> Trip {
        *self.session.trip()
    }

    /// Ends the drive: makes a generation above every one this driver used
    /// current, so its queued jobs never start and the results of its
    /// running ones are not sent. Dropping a driver cannot do this (it does
    /// not hold the workers): call this instead.
    pub fn stop(self, workers: &RoutingWorkers) {
        let last = self.base.wrapping_add(self.session.generation());
        workers.set_generation(last.wrapping_add(1));
    }

    /// How the last route switch by a fix or a reroute came about; `None`
    /// before the first.
    pub fn last_reroute(&self) -> Option<RerouteTiming> {
        self.last_reroute
    }

    /// Makes the session's generation current and submits its jobs.
    fn flush(&mut self, workers: &RoutingWorkers) {
        let generation = self.session.generation();
        // Before submitting: the new jobs must not look stale.
        workers.set_generation(self.base.wrapping_add(generation));
        self.session.take_jobs(&mut self.jobs);
        let trip = *self.session.trip();
        for i in 0..self.jobs.len() {
            let NavJob {
                generation,
                seq,
                kind,
            } = self.jobs[i];
            let wg = self.base.wrapping_add(generation);
            let job = match kind {
                NavJobKind::Reroute {
                    from,
                    bearing_deg,
                    options,
                } => {
                    self.reroute_sent = Some((seq, Instant::now()));
                    Job::Reroute {
                        generation: wg,
                        seq,
                        from,
                        bearing_deg,
                        trip: Trip { options, ..trip },
                    }
                }
                NavJobKind::TollAlternative {
                    from,
                    bearing_deg,
                    options,
                } => Job::TollAlternative {
                    generation: wg,
                    seq,
                    from,
                    bearing_deg,
                    trip: Trip { options, ..trip },
                },
                NavJobKind::Junction { maneuver } => Job::Junction {
                    generation: wg,
                    seq,
                    route: self.route_of(generation),
                    maneuver,
                    trip: Trip {
                        options: self.session.options(),
                        ..trip
                    },
                },
            };
            workers.submit(job);
        }
        self.jobs.clear();
    }

    /// The current route, shared with the workers; `generation` is the
    /// session's (jobs taken are always of the current generation).
    fn route_of(&mut self, generation: u32) -> Arc<Route> {
        match &self.shared_route {
            Some((g, r)) if *g == generation => Arc::clone(r),
            _ => {
                let r = Arc::new(self.session.route().clone());
                self.shared_route = Some((generation, Arc::clone(&r)));
                r
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::tests::{
        STATION, first_junction, fixture, jaude_route, next, spawn_counted, trip,
    };
    use crate::routing::{Gate, WorkerOptions};
    use brumie_core::geo::LonLat;
    use brumie_core::nav::{Fix, NavStatus};
    use brumie_core::routing::{Route, RouteOptions, RouteType, SearchScratch, route_from_edge};

    const M_PER_DEG: f64 = 111_194.93;

    /// Moves `p` by metres east and north (small distances only).
    fn offset(p: LonLat, east_m: f64, north_m: f64) -> LonLat {
        LonLat {
            lon: p.lon + east_m / (M_PER_DEG * p.lat.to_radians().cos()),
            lat: p.lat + north_m / M_PER_DEG,
        }
    }

    /// Metres east and north from `a` to `b`.
    fn delta(a: LonLat, b: LonLat) -> (f64, f64) {
        let k = ((a.lat + b.lat) / 2.0).to_radians().cos();
        ((b.lon - a.lon) * k * M_PER_DEG, (b.lat - a.lat) * M_PER_DEG)
    }

    /// The point `along_m` metres along `r`'s shape and the bearing there.
    fn along_shape(r: &Route, along_m: f64) -> (LonLat, f32) {
        let mut left = along_m;
        let n = r.shape.len();
        for i in 0..n - 1 {
            let (a, b) = (r.shape[i], r.shape[i + 1]);
            let (dx, dy) = delta(a, b);
            let len = dx.hypot(dy);
            if left <= len || i == n - 2 {
                let f = if len > 0.0 { left / len } else { 0.0 };
                let bearing = dx.atan2(dy).to_degrees() as f32;
                return (offset(a, dx * f, dy * f), bearing);
            }
            left -= len;
        }
        unreachable!("a route has at least two shape points")
    }

    /// Metres from the start of `r` to shape point `index`.
    fn along_of_index(r: &Route, index: u32) -> f64 {
        let end = (index as usize).min(r.shape.len() - 1);
        r.shape[..=end]
            .windows(2)
            .map(|w| {
                let (dx, dy) = delta(w[0], w[1]);
                dx.hypot(dy)
            })
            .sum()
    }

    /// Metres from `p` to the nearest point of `r`'s shape.
    fn distance_to_shape(r: &Route, p: LonLat) -> f64 {
        r.shape
            .windows(2)
            .map(|w| {
                let (bx, by) = delta(w[0], w[1]);
                let (px, py) = delta(w[0], p);
                let len2 = bx * bx + by * by;
                let t = if len2 > 0.0 {
                    ((px * bx + py * by) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (px - t * bx).hypot(py - t * by)
            })
            .fold(f64::INFINITY, f64::min)
    }

    /// `p` moved `d` metres toward `bearing_deg`.
    fn toward(p: LonLat, bearing_deg: f32, d: f64) -> LonLat {
        let b = f64::from(bearing_deg).to_radians();
        offset(p, d * b.sin(), d * b.cos())
    }

    fn fix(pos: LonLat, speed_mps: f32, bearing_deg: f32, time_ms: u64) -> Fix {
        Fix {
            pos,
            speed_mps,
            bearing_deg,
            accuracy_m: 5.0,
            time_ms,
        }
    }

    /// Hands every result waiting now to the driver.
    fn drain(d: &mut NavDriver, w: &RoutingWorkers) {
        while let Some(r) = w.try_recv() {
            assert!(d.accept(r, w).is_none(), "nav results are consumed");
        }
    }

    #[test]
    fn driver_reroutes_after_wrong_turn() {
        let pack = fixture();
        let (w, n) = spawn_counted(WorkerOptions::default());
        let r = jaude_route(&pack);
        let mut d = NavDriver::start(r.clone(), trip(), &w);
        let g0 = d.state().generation;
        let mut t = 0;
        for i in 0..=10 {
            let (p, b) = along_shape(&r, f64::from(i) * 20.0);
            d.update(&fix(p, 20.0, b, t), &w);
            drain(&mut d, &w);
            t += 1000;
        }
        let (p, b) = along_shape(&r, 200.0);
        // Turn off to the side farther from the route.
        let side = [b + 90.0, b - 90.0]
            .into_iter()
            .max_by(|x, y| {
                let dx = distance_to_shape(&r, toward(p, *x, 100.0));
                let dy = distance_to_shape(&r, toward(p, *y, 100.0));
                dx.total_cmp(&dy)
            })
            .unwrap();
        let off = distance_to_shape(&r, toward(p, side, 100.0));
        assert!(off > 60.0, "the turn-off is {off:.0} m from the route");
        let mut status = NavStatus::OnRoute;
        for k in 0..3 {
            let q = toward(p, side, 100.0 + 10.0 * f64::from(k));
            status = d.update(&fix(q, 10.0, side, t), &w).status;
            t += 1000;
        }
        assert_eq!(status, NavStatus::Rerouting);
        while d.state().generation == g0 {
            let res = next(&w, &n);
            assert!(d.accept(res, &w).is_none(), "nav results are consumed");
        }
        assert_eq!(d.state().generation, g0 + 1);
        let new = d.route().clone();
        let (p, b) = along_shape(&new, 20.0);
        let st = d.update(&fix(p, 10.0, b, t), &w);
        assert_eq!(st.status, NavStatus::OnRoute);
        assert!(
            matches!(d.last_reroute(), Some(RerouteTiming::Urgent { .. })),
            "last_reroute: {:?}",
            d.last_reroute()
        );
    }

    #[test]
    fn stop_drops_the_drivers_queued_jobs() {
        let gate = Gate::closed();
        let (w, n) = spawn_counted(WorkerOptions {
            bg_gate: Some(Arc::clone(&gate)),
            ..WorkerOptions::default()
        });
        let pack = fixture();
        let r = Arc::new(jaude_route(&pack));
        let (m, _) = first_junction(&pack, &r);
        // Queues the toll alternative, held by the gate.
        let d = NavDriver::start((*r).clone(), trip(), &w);
        d.stop(&w);
        gate.open();
        // A junction job of the generation now current goes behind it: the
        // stopped driver's job, still queued, would start first.
        let g = w.generation();
        w.submit(Job::Junction {
            generation: g,
            seq: 0,
            route: Arc::clone(&r),
            maneuver: m,
            trip: trip(),
        });
        match next(&w, &n) {
            JobResult::Ready { generation, .. } => assert_eq!(generation, g),
            other => panic!("a stopped driver's job ran: {other:?}"),
        }
        assert_eq!(w.bg_started(), 1, "only the junction job started");
    }

    #[test]
    fn driver_switches_to_ready_route() {
        let pack = fixture();
        let (w, n) = spawn_counted(WorkerOptions::default());
        let r = jaude_route(&pack);
        let (m, exits) = first_junction(&pack, &r);
        let junction_m = along_of_index(&r, r.maneuvers[m as usize].shape_index);
        let mut d = NavDriver::start(r.clone(), trip(), &w);
        // 12 m/s: 10 m every 833 ms, up to 50 m before the junction.
        let stop = (junction_m - 50.0).max(0.0);
        let mut along = 0.0;
        let mut t = 0;
        loop {
            let (p, b) = along_shape(&r, along);
            d.update(&fix(p, 12.0, b, t), &w);
            drain(&mut d, &w);
            if along >= stop {
                break;
            }
            along = (along + 10.0).min(stop);
            t += 833;
        }
        while d.state().ready_routes == 0 {
            let res = next(&w, &n);
            assert!(d.accept(res, &w).is_none(), "nav results are consumed");
        }
        let g = d.state().generation;
        let section = pack.routing().unwrap();
        let exit_route = route_from_edge(
            &section,
            exits[0],
            STATION,
            RouteType::Fastest,
            RouteOptions::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("a route from the wrong exit");
        let (p, b) = along_shape(&exit_route, 30.0);
        // From 50 m before the junction to 30 m down the exit at 12 m/s:
        // the first fix on the exit does not switch yet.
        t += ((junction_m - along + 30.0) / 12.0 * 1000.0) as u64;
        let st = d.update(&fix(p, 12.0, b, t), &w);
        assert_eq!(st.generation, g, "switched on the first fix");
        // One second later, 12 m farther down it: switches.
        let (p, b) = along_shape(&exit_route, 42.0);
        let st = d.update(&fix(p, 12.0, b, t + 1000), &w);
        assert_eq!(st.generation, g + 1);
        assert_eq!(d.last_reroute(), Some(RerouteTiming::Ready));
    }
}
