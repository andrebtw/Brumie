// SPDX-License-Identifier: GPL-3.0-or-later
//! Plan 4.2 measurements with simulated GPS on the real Puy-de-Dôme pack:
//! false off-route events per GPS quality, missed turns (was a ready route
//! there, instant switch or urgent reroute), urgent reroute times and the
//! routing threads' scratch size.
//!
//! Run: `cargo test -p brumie-viewer --release -- --ignored
//! measure_simulated_drives --nocapture`. It prints one table to stderr
//! with counts, ms, km and percentages only: never a position, a street
//! name or a route shape. It writes nothing to disk and keeps no fix.
//!
//! The drive is the viewer's ([`NavDriver`], [`SimDrive`], [`SimPath`],
//! [`miss_target`], [`side_exit`], the real [`RoutingWorkers`]); `w` and `W`
//! do what [`Drive::key`](crate::drive_ui::Drive::key) does, except that
//! each press takes an exit no earlier press took (a reroute often leads
//! back through the junction just missed). [`Drive`](crate::drive_ui::Drive)
//! itself is not used: it moves by wall-clock frames and prints each
//! reroute.
//!
//! Per drive: simulated seconds to arrive, entries into Rerouting or
//! OffRoute, route switches (and how many were instant switches to a ready
//! route), and the longest single wait on a worker result. The scratch
//! figures are what [`RoutingWorkers::scratch_label_capacities`] reports:
//! the labels kept after a job, not the peak inside a search.
//!
//! **Clock.** Simulated time moves in 1 s steps (one fix each) and worker
//! results are drained after every step. Two waits keep the wall-clock
//! side honest, both on worker results with a bounded timeout, never a
//! plain sleep:
//! * a reroute outstanding for more than [`REROUTE_FREE_S`] simulated
//!   seconds stops the car's clock until its result comes (at most
//!   [`REROUTE_WAIT`]): the car drives on the wrong road for a few seconds,
//!   as in the viewer, and the urgent time is the worker's, not the
//!   simulator's;
//! * while background work the next junction needs is outstanding (the
//!   toll alternative queued at the start and after each switch, which goes
//!   first, then the pending junction's wrong exits once within
//!   `max(150 m, 15 s)`), each simulated second lasts at least one wall
//!   second, so a ready route is there at the junction only if the
//!   background thread would have made it in a real drive.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use brumie_core::geo::LonLat;
use brumie_core::nav::{
    NavState, NavStatus, PRECOMPUTE_LEAD_S, PRECOMPUTE_MIN_M, Trip, is_decision,
};
use brumie_core::routing::{
    Graph, GraphId, Route, RouteOptions, RouteType, RoutingSection, SearchScratch, route_choices,
};
use brumie_host::{JobResult, NavDriver, RerouteTiming, RoutingWorkers, load_pack};

use crate::drive_ui::{OFF_ROAD_M, miss_target};
use crate::sim::{GpsQuality, SimDrive, SimPath, side_exit};

/// Place de Jaude, Clermont-Ferrand.
const JAUDE: LonLat = LonLat {
    lon: 3.0822,
    lat: 45.7772,
};
/// Montferrand, Clermont-Ferrand.
const MONTFERRAND: LonLat = LonLat {
    lon: 3.1139,
    lat: 45.7946,
};
/// Le Mont-Dore, town centre.
const MONT_DORE: LonLat = LonLat {
    lon: 2.8094,
    lat: 45.5756,
};

/// A reroute may stay outstanding this many simulated seconds before the
/// car's clock waits for it.
const REROUTE_FREE_S: u32 = 3;
/// Longest wait for a reroute's result.
const REROUTE_WAIT: Duration = Duration::from_secs(30);
/// Missed turns per route at most.
const MAX_MISSES: usize = 10;
/// Turn-offs per route.
const TURN_OFFS: usize = 5;
/// Simulated seconds on the route between two turn-offs.
const TURN_OFF_GAP_S: u32 = 30;
/// A car stopped this long at the end of a wrong road still matched on the
/// route goes back to following the route.
const STUCK_S: u32 = 10;
/// Simulated seconds before a drive gives up.
const MAX_DRIVE_S: u32 = 6 * 3600;
const M_PER_DEG: f64 = 111_194.93;

#[derive(Clone, Copy, PartialEq)]
enum Induce {
    Nothing,
    /// `w` at the next decision junction, [`MAX_MISSES`] times.
    Miss,
    /// `W` [`TURN_OFFS`] times, [`TURN_OFF_GAP_S`] apart.
    TurnOff,
}

/// How a `w` or `W` ended.
#[derive(Clone, Copy)]
struct Induced {
    /// The pending junction had a ready route when last matched before it.
    ready: bool,
    /// `None`: the car came back on the route, no switch.
    timing: Option<RerouteTiming>,
}

#[derive(Default)]
struct Outcome {
    arrived: bool,
    arrive_s: u64,
    /// Entries into Rerouting or OffRoute.
    off_events: u32,
    /// Route switches.
    reroutes: u32,
    /// Of them, instant switches to a ready route.
    instant: u32,
    induced: Vec<Induced>,
    /// The longest a single wait on a worker result lasted.
    longest_wait_ms: u128,
}

/// What the workers answered, by the session's generation (a result's
/// generation minus the drive's offset, see [`Ctx::drain`]).
#[derive(Default)]
struct Answers {
    offset: Option<u32>,
    /// The generation whose toll alternative came back.
    toll: Option<u32>,
    /// The last junction answered: (generation, maneuver).
    junction: Option<(u32, u32)>,
}

/// A press waiting for its switch.
struct Pending {
    at_point: u32,
    generation: u32,
    ready: u8,
}

struct Ctx<'a> {
    src: &'a RoutingSection<'a>,
    workers: &'a RoutingWorkers,
    notified: &'a Receiver<()>,
    peak: (usize, usize),
}

/// Metres between two close points.
fn seg_m(a: LonLat, b: LonLat) -> f64 {
    let k = ((a.lat + b.lat) / 2.0).to_radians().cos();
    ((b.lon - a.lon) * k * M_PER_DEG).hypot((b.lat - a.lat) * M_PER_DEG)
}

/// Metres from the route's start to each shape point.
fn cumulative(route: &Route) -> Vec<f64> {
    let mut out = Vec::with_capacity(route.shape.len());
    let mut acc = 0.0;
    out.push(0.0);
    for w in route.shape.windows(2) {
        acc += seg_m(w[0], w[1]);
        out.push(acc);
    }
    out
}

/// The pending junction (first decision maneuver ahead of the match) when
/// it lies within the precompute lead: its maneuver index.
fn junction_in_lead(route: &Route, along: &[f64], state: &NavState, speed: f64) -> Option<u32> {
    let m = state.matched?;
    let from = usize::try_from(state.maneuver?).ok()?;
    let (i, man) = route
        .maneuvers
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, x)| {
            is_decision(x.kind)
                && along
                    .get(x.shape_index as usize)
                    .is_some_and(|&a| a > m.along_m)
        })?;
    let ahead = along[man.shape_index as usize] - m.along_m;
    let lead = PRECOMPUTE_MIN_M.max(speed * PRECOMPUTE_LEAD_S);
    (ahead <= lead).then(|| u32::try_from(i).unwrap_or(u32::MAX))
}

impl Ctx<'_> {
    /// Waits for one worker notification until `deadline`; false on
    /// timeout.
    fn wait_until(&self, deadline: Instant, out: &mut Outcome) -> bool {
        let start = Instant::now();
        let left = deadline.saturating_duration_since(start);
        let got = self.notified.recv_timeout(left).is_ok();
        out.longest_wait_ms = out.longest_wait_ms.max(start.elapsed().as_millis());
        got
    }

    fn drive(
        &mut self,
        route: &Route,
        trip: Trip,
        quality: GpsQuality,
        induce: Induce,
        seed: u64,
    ) -> Outcome {
        let (src, workers) = (self.src, self.workers);
        let mut out = Outcome::default();
        let mut driver = NavDriver::start(route.clone(), trip, workers);
        let mut sim = SimDrive::new(SimPath::along_route(&mut Graph::new(src), route), seed);
        sim.set_quality(quality);
        let mut state = driver.state();
        let mut driven = state.generation;
        let mut along = cumulative(route);
        let mut on_route_path = true;
        let mut ans = Answers::default();
        let mut rerouting_s = 0;
        let mut since_switch_s = 0;
        let mut stuck_s = 0;
        let mut pending: Option<Pending> = None;
        // Exits taken by `w` or `W` so far (at most MAX_MISSES).
        let mut used: Vec<GraphId> = Vec::new();
        let mut presses = 0;
        let mut done_inducing = induce == Induce::Nothing;
        let mut speed = 0.0;
        let mut was_off = false;

        for t in 1..=MAX_DRIVE_S {
            let step_start = Instant::now();
            if let Some(fix) = sim.advance(1.0) {
                speed = f64::from(fix.speed_mps.max(0.0));
                driver.update(&fix, workers);
            }
            self.drain(&mut driver, &mut ans);
            state = driver.state();

            // Waits (see the module docs).
            if state.status == NavStatus::Rerouting {
                rerouting_s += 1;
                if rerouting_s > REROUTE_FREE_S {
                    let deadline = Instant::now() + REROUTE_WAIT;
                    while driver.state().status == NavStatus::Rerouting
                        && self.wait_until(deadline, &mut out)
                    {
                        self.drain(&mut driver, &mut ans);
                    }
                    state = driver.state();
                }
            } else {
                rerouting_s = 0;
            }
            let deadline = step_start + Duration::from_secs(1);
            loop {
                let lead = junction_in_lead(driver.route(), &along, &state, speed);
                let g = state.generation;
                let toll_pending = ans.toll != Some(g);
                let busy = toll_pending
                    || (state.status == NavStatus::OnRoute
                        && lead.is_some_and(|j| ans.junction != Some((g, j))));
                if !busy || !self.wait_until(deadline, &mut out) {
                    break;
                }
                self.drain(&mut driver, &mut ans);
                state = driver.state();
            }

            let off = matches!(state.status, NavStatus::Rerouting | NavStatus::OffRoute);
            if off && !was_off {
                out.off_events += 1;
            }
            was_off = off;
            if let Some(p) = &mut pending
                && state.status == NavStatus::OnRoute
                && state.generation == p.generation
                && state.matched.is_some_and(|m| m.shape_index < p.at_point)
            {
                p.ready = state.ready_routes;
            }

            // A route switch: the car continues on the new route.
            if state.generation != driven {
                out.reroutes += 1;
                if driver.last_reroute() == Some(RerouteTiming::Ready) {
                    out.instant += 1;
                }
                let path = SimPath::along_route(&mut Graph::new(src), driver.route());
                sim.follow(path, state.matched.map(|m| m.shape_index));
                driven = state.generation;
                along = cumulative(driver.route());
                on_route_path = true;
                since_switch_s = 0;
                if let Some(p) = pending.take() {
                    out.induced.push(Induced {
                        ready: p.ready > 0,
                        timing: driver.last_reroute(),
                    });
                }
            }
            if state.status == NavStatus::Arrived {
                out.arrived = true;
                out.arrive_s = u64::from(t);
                break;
            }
            // Stopped at the end of a wrong road that stayed on the route.
            stuck_s = if sim.finished() && state.status == NavStatus::OnRoute {
                stuck_s + 1
            } else {
                0
            };
            if stuck_s > STUCK_S && !on_route_path {
                let path = SimPath::along_route(&mut Graph::new(src), driver.route());
                sim.follow(path, state.matched.map(|m| m.shape_index));
                on_route_path = true;
                if pending.take().is_some() {
                    out.induced.push(Induced {
                        ready: false,
                        timing: None,
                    });
                }
            }

            since_switch_s += 1;
            let gap = if induce == Induce::TurnOff {
                TURN_OFF_GAP_S
            } else {
                0
            };
            if !done_inducing
                && on_route_path
                && state.status == NavStatus::OnRoute
                && since_switch_s > gap
            {
                let mut g = Graph::new(src);
                let r = driver.route();
                // A reroute often leads back through the junction just
                // missed: each press takes an exit not taken before.
                let mut after = sim.point_index();
                let mut target = None;
                for _ in 0..=MAX_MISSES {
                    let t = if induce == Induce::Miss {
                        miss_target(&mut g, r, state.maneuver.unwrap_or(0), after)
                    } else {
                        side_exit(&mut g, r, after)
                    };
                    match t {
                        Some((at, exit)) if used.contains(&exit) => after = at,
                        _ => {
                            target = t;
                            break;
                        }
                    }
                }
                if let Some((at, exit)) = target {
                    sim.plan_turn(at, SimPath::off_road(&mut g, exit, OFF_ROAD_M));
                    on_route_path = false;
                    used.push(exit);
                    pending = Some(Pending {
                        at_point: at,
                        generation: state.generation,
                        ready: 0,
                    });
                    presses += 1;
                }
                let cap = if induce == Induce::Miss {
                    MAX_MISSES
                } else {
                    TURN_OFFS
                };
                done_inducing = target.is_none() || presses >= cap;
            }
        }
        driver.stop(workers);
        // Results of the stopped drive are stale: drop them.
        while self.notified.try_recv().is_ok() {}
        while workers.try_recv().is_some() {}
        out
    }

    /// Hands every waiting result to the driver; notes the toll
    /// alternative's and the pending junction's answers.
    fn drain(&mut self, driver: &mut NavDriver, ans: &mut Answers) {
        while self.notified.try_recv().is_ok() {}
        while let Some(r) = self.workers.try_recv() {
            let wg = match &r {
                JobResult::Choices { .. } => None,
                JobResult::Reroute { generation, .. }
                | JobResult::TollAlternative { generation, .. }
                | JobResult::Ready { generation, .. } => Some(*generation),
            };
            if let Some(wg) = wg {
                // The first result of a drive is of the session's first
                // route: a switch needs a result before it.
                let offset = *ans.offset.get_or_insert(wg);
                let g = wg.wrapping_sub(offset);
                match &r {
                    JobResult::TollAlternative { .. } => ans.toll = Some(g),
                    JobResult::Ready { maneuver, .. } => ans.junction = Some((g, *maneuver)),
                    _ => {}
                }
            }
            let _ = driver.accept(r, self.workers);
        }
        let (u, b) = self.workers.scratch_label_capacities();
        self.peak = (self.peak.0.max(u), self.peak.1.max(b));
    }
}

fn quality_name(q: GpsQuality) -> &'static str {
    match q {
        GpsQuality::Clean => "Clean",
        GpsQuality::Normal => "Normal",
        GpsQuality::Poor => "Poor",
        GpsQuality::Tunnel => "Tunnel",
    }
}

/// `n / median / max` of `ms`, or `-`.
fn ms_summary(ms: &mut [u32]) -> String {
    if ms.is_empty() {
        return "-".into();
    }
    ms.sort_unstable();
    format!("{} / {} / {}", ms[0], ms[ms.len() / 2], ms[ms.len() - 1])
}

#[test]
#[ignore = "measurement on the real pack: run in release with --ignored"]
fn measure_simulated_drives() {
    use brumie_host::read_public_key;
    use std::path::Path;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pack_path = root.join("data/puy-de-dome.brumiepack");
    if !pack_path.exists() {
        eprintln!("pack missing, skipped");
        return;
    }
    let key = (
        0,
        read_public_key(&root.join("testdata/dev.pub")).expect("dev key"),
    );
    let pack = Arc::new(load_pack(&pack_path, &[key]).expect("pack loads"));
    let (tx, rx) = channel::<()>();
    let workers = RoutingWorkers::spawn(
        pack.clone(),
        Arc::new(move || {
            let _ = tx.send(());
        }),
    );
    let src = pack.routing().expect("routing section");
    let mut ctx = Ctx {
        src: &src,
        workers: &workers,
        notified: &rx,
        peak: (0, 0),
    };

    let options = RouteOptions::ALLOW_ALL;
    let mut lines = Vec::new();
    let mut summary = Vec::new();
    for (name, from, to, seed) in [
        ("town", JAUDE, MONTFERRAND, 11_u64),
        ("long", JAUDE, MONT_DORE, 21),
    ] {
        let cards = route_choices(&src, from, to, options, &mut SearchScratch::new())
            .expect("route choices");
        let route = &cards[0].route;
        let trip = Trip {
            destination: to,
            route_type: RouteType::Fastest,
            options,
        };
        let km = route.length_m / 1000.0;
        for (i, q) in [GpsQuality::Clean, GpsQuality::Normal, GpsQuality::Poor]
            .into_iter()
            .enumerate()
        {
            let o = ctx.drive(route, trip, q, Induce::Nothing, seed + i as u64);
            assert!(o.arrived, "{name} {} did not arrive", quality_name(q));
            lines.push(format!(
                "{name:<5} {km:>6.1} km  {:<6}  arrive {:>5} s  false off-route {:>2}  switches {:>2} (instant {})  longest wait {} ms",
                quality_name(q),
                o.arrive_s,
                o.off_events,
                o.reroutes,
                o.instant,
                o.longest_wait_ms,
            ));
        }

        let o = ctx.drive(route, trip, GpsQuality::Normal, Induce::Miss, seed + 10);
        assert!(o.arrived, "{name} missed turns did not arrive");
        let n = o.induced.len();
        let ready = o.induced.iter().filter(|m| m.ready).count();
        let instant = o
            .induced
            .iter()
            .filter(|m| m.timing == Some(RerouteTiming::Ready))
            .count();
        let back = o.induced.iter().filter(|m| m.timing.is_none()).count();
        let mut urgent: Vec<u32> = o
            .induced
            .iter()
            .filter_map(|m| match m.timing {
                Some(RerouteTiming::Urgent { ms }) => Some(ms),
                _ => None,
            })
            .collect();
        let urgent_ready = o
            .induced
            .iter()
            .filter(|m| m.ready && matches!(m.timing, Some(RerouteTiming::Urgent { .. })))
            .count();
        let pct = |k: usize| {
            if n == 0 {
                0.0
            } else {
                100.0 * k as f64 / n as f64
            }
        };
        summary.push(format!(
            "{name:<5} w ×{n}: ready at junction {ready} ({:.0} %), instant switch {instant} ({:.0} %), urgent {} (with a ready route {urgent_ready}), back on route {back}; urgent ms min/median/max {}; arrive {} s",
            pct(ready),
            pct(instant),
            urgent.len(),
            ms_summary(&mut urgent),
            o.arrive_s,
        ));

        let o = ctx.drive(route, trip, GpsQuality::Normal, Induce::TurnOff, seed + 20);
        assert!(o.arrived, "{name} turn-offs did not arrive");
        let mut urgent: Vec<u32> = o
            .induced
            .iter()
            .filter_map(|m| match m.timing {
                Some(RerouteTiming::Urgent { ms }) => Some(ms),
                _ => None,
            })
            .collect();
        let instant = o
            .induced
            .iter()
            .filter(|m| m.timing == Some(RerouteTiming::Ready))
            .count();
        let back = o.induced.iter().filter(|m| m.timing.is_none()).count();
        summary.push(format!(
            "{name:<5} W ×{}: urgent {}, instant switch {instant}, back on route {back}; urgent ms min/median/max {}; arrive {} s",
            o.induced.len(),
            urgent.len(),
            ms_summary(&mut urgent),
            o.arrive_s,
        ));
    }
    eprintln!("--- Plan 4.2 simulated drives (no induced turns) ---");
    for l in &lines {
        eprintln!("{l}");
    }
    eprintln!("--- missed turns (w) and turn-offs (W), Normal GPS ---");
    for l in &summary {
        eprintln!("{l}");
    }
    eprintln!(
        "--- scratch labels kept after a job, peak: urgent {}, background {} ---",
        ctx.peak.0, ctx.peak.1
    );
}
