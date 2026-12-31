// SPDX-License-Identifier: GPL-3.0-or-later
//! Simulated drives (desktop viewer, phone debug builds): GPS fixes generated along a
//! route, with seeded noise, tunnels and wrong turns, so drive-following can
//! be tested without a car. Fixes are generated one at a time and handed to
//! the caller; nothing here keeps, writes or replays them, and nothing
//! prints.

use brumie_core::geo::LonLat;
use brumie_core::nav::{Fix, NavState, NavStatus, exits_after, is_decision, wrong_exits};
use brumie_core::routing::{Costing, Graph, GraphId, Route, RouteOptions, RouteType};

/// The time-speed choices of the simulator.
pub const TIME_SPEEDS: [u32; 5] = [1, 2, 4, 8, 16];
/// Seconds without fixes in a tunnel.
pub const TUNNEL_S: u64 = 10;

const M_PER_DEG: f64 = 111_194.93;
/// Speed of an edge that has none, and the floor for any segment.
const DEFAULT_SPEED_MPS: f64 = 30.0 / 3.6;
const MIN_SPEED_MPS: f64 = 0.1;
/// `follow` projects on this much of the new path on each side of the
/// match (or on this much of its start, without a match).
const FOLLOW_WINDOW_M: f64 = 300.0;
/// A side exit lies at least this far ahead.
const SIDE_EXIT_MIN_M: f64 = 50.0;
/// Edges followed at most by `off_road`.
const OFF_ROAD_MAX_EDGES: usize = 10_000;
const JUMP_ONE_IN: f64 = 15.0;
const JUMP_M: f64 = 50.0;
/// Simulated seconds a finished path still delivers fixes, for arrival.
const FINISH_GRACE_S: u64 = 5;
/// How far a wrong turn drives before it ends (or a dead end does).
pub const OFF_ROAD_M: f64 = 3000.0;
/// Route edges searched for a wrong exit's junction past the maneuver's.
const EXIT_SEARCH_EDGES: usize = 32;

/// GPS quality; `G` cycles in this order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GpsQuality {
    Clean,
    Normal,
    Poor,
    Tunnel,
}

/// A polyline with a speed (m/s) per segment.
#[derive(Clone)]
pub struct SimPath {
    points: Vec<LonLat>,
    speeds: Vec<f64>,
    lens: Vec<f64>,
}

/// Metres east and north from `a` to `b`.
fn delta_m(a: LonLat, b: LonLat) -> (f64, f64) {
    let k = ((a.lat + b.lat) / 2.0).to_radians().cos();
    ((b.lon - a.lon) * k * M_PER_DEG, (b.lat - a.lat) * M_PER_DEG)
}

/// `p` moved by metres east and north.
pub fn shift(p: LonLat, east_m: f64, north_m: f64) -> LonLat {
    LonLat {
        lon: p.lon + east_m / (M_PER_DEG * p.lat.to_radians().cos()),
        lat: p.lat + north_m / M_PER_DEG,
    }
}

/// Degrees clockwise from north, in [0, 360).
pub fn bearing(a: LonLat, b: LonLat) -> f64 {
    let (e, n) = delta_m(a, b);
    e.atan2(n).to_degrees().rem_euclid(360.0)
}

/// Absolute angle between two bearings, in [0, 180].
fn angle_between(a: f64, b: f64) -> f64 {
    ((a - b + 540.0).rem_euclid(360.0) - 180.0).abs()
}

fn speed_of(g: &mut Graph, e: GraphId) -> f64 {
    match g.edge(e) {
        Some(r) if r.speed_kmh > 0 => f64::from(r.speed_kmh) / 3.6,
        _ => DEFAULT_SPEED_MPS,
    }
}

fn allow_all() -> Costing {
    Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL)
}

impl SimPath {
    /// A path of `points` with one speed per segment (`points.len() - 1`;
    /// missing speeds use the last one given, or 30 km/h).
    pub fn from_points(points: Vec<LonLat>, mut speeds: Vec<f64>) -> SimPath {
        let n = points.len().saturating_sub(1);
        let fill = speeds.last().copied().unwrap_or(DEFAULT_SPEED_MPS);
        speeds.resize(n, fill);
        let lens = points
            .windows(2)
            .map(|w| {
                let (e, n) = delta_m(w[0], w[1]);
                e.hypot(n)
            })
            .collect();
        SimPath {
            points,
            speeds,
            lens,
        }
    }

    /// The route's shape, point for point, at each edge's speed.
    pub fn along_route(g: &mut Graph, route: &Route) -> SimPath {
        let edge_speeds: Vec<f64> = route.edges.iter().map(|&e| speed_of(g, e)).collect();
        let speeds = (0..route.shape.len().saturating_sub(1))
            .map(|i| {
                let k = route
                    .edge_shape_index
                    .partition_point(|&s| s as usize <= i)
                    .saturating_sub(1);
                edge_speeds.get(k).copied().unwrap_or(DEFAULT_SPEED_MPS)
            })
            .collect();
        SimPath::from_points(route.shape.clone(), speeds)
    }

    /// The path may overshoot `max_m` by up to one edge.
    ///
    /// `from_edge`, then at each node the allowed outgoing edge nearest to
    /// straight on (never the U-turn), until `max_m` or a dead end.
    pub fn off_road(g: &mut Graph, from_edge: GraphId, max_m: f64) -> SimPath {
        let car = allow_all();
        let mut points: Vec<LonLat> = Vec::new();
        let mut speeds: Vec<f64> = Vec::new();
        let mut total = 0.0;
        let mut edge = from_edge;
        for _ in 0..OFF_ROAD_MAX_EDGES {
            let (Some(rec), Some(info)) = (g.edge(edge), g.edge_info(edge)) else {
                break;
            };
            let shape: Vec<LonLat> = info.shape().collect();
            if shape.len() < 2 {
                break;
            }
            let speed = speed_of(g, edge);
            let skip = usize::from(!points.is_empty());
            for w in shape.windows(2) {
                let (e, n) = delta_m(w[0], w[1]);
                total += e.hypot(n);
            }
            speeds.extend(std::iter::repeat_n(speed, shape.len() - 1));
            points.extend(shape[skip..].iter().copied());
            if total >= max_m {
                break;
            }
            let heading = bearing(shape[shape.len() - 2], shape[shape.len() - 1]);
            let uturn = rec.opposing.map(usize::from);
            let mut best: Option<(f64, GraphId)> = None;
            for (i, o, _) in exits_after(g, &rec, &car) {
                if Some(i) == uturn {
                    continue;
                }
                let Some(first) = g.edge_info(o).and_then(|inf| {
                    let mut it = inf.shape();
                    Some(bearing(it.next()?, it.next()?))
                }) else {
                    continue;
                };
                let a = angle_between(first, heading);
                if best.is_none_or(|(b, _)| a < b) {
                    best = Some((a, o));
                }
            }
            match best {
                Some((_, o)) => edge = o,
                None => break,
            }
        }
        SimPath::from_points(points, speeds)
    }
}

/// The next node at least 50 m past `after_shape_index` with no maneuver and
/// an allowed outgoing edge off the route (not the U-turn): its shape index
/// and that edge.
pub fn side_exit(g: &mut Graph, route: &Route, after_shape_index: u32) -> Option<(u32, GraphId)> {
    let car = allow_all();
    let from = *route.shape.get(after_shape_index as usize)?;
    for k in 1..route.edges.len() {
        let idx = *route.edge_shape_index.get(k)?;
        if idx <= after_shape_index {
            continue;
        }
        let (e, n) = delta_m(from, *route.shape.get(idx as usize)?);
        let ahead = (after_shape_index as usize..idx as usize)
            .filter_map(|i| Some(delta_m(route.shape[i], *route.shape.get(i + 1)?)))
            .map(|(e, n)| e.hypot(n))
            .sum::<f64>()
            .max(e.hypot(n));
        if ahead < SIDE_EXIT_MIN_M || route.maneuvers.iter().any(|m| m.shape_index == idx) {
            continue;
        }
        let (inc, taken) = (route.edges[k - 1], route.edges[k]);
        let Some(rec) = g.edge(inc) else {
            continue;
        };
        let uturn = rec.opposing.map(usize::from);
        let exit = exits_after(g, &rec, &car)
            .into_iter()
            .find(|&(i, o, _)| o != taken && Some(i) != uturn);
        if let Some((_, o, _)) = exit {
            return Some((idx, o));
        }
    }
    None
}

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Standard normal by Box-Muller.
    fn gauss(&mut self) -> f64 {
        let u1 = 1.0 - self.unit();
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

/// Noise parameters of a quality: position sigma, accuracy, speed sigma,
/// bearing sigma, jumps.
fn noise(q: GpsQuality) -> (f64, f32, f64, f64, bool) {
    match q {
        GpsQuality::Clean | GpsQuality::Tunnel => (0.0, 3.0, 0.0, 3.0, false),
        GpsQuality::Normal => (5.0, 5.0, 0.3, 3.0, false),
        GpsQuality::Poor => (15.0, 15.0, 0.3, 10.0, true),
    }
}

/// A car driving a [`SimPath`], one fix per simulated second.
pub struct SimDrive {
    path: SimPath,
    /// Current segment and metres into it; `seg >= speeds.len()` means done.
    seg: usize,
    off: f64,
    /// Simulated seconds since the start.
    time_s: f64,
    rng: Rng,
    quality: GpsQuality,
    /// The quality to return to when a tunnel ends, and when it ends.
    before_tunnel: GpsQuality,
    tunnel_end_s: f64,
    turn: Option<(usize, SimPath)>,
    /// The whole second of the last fix (or tunnel-dropped fix).
    last_fix_s: u64,
    /// The clock (ms) after the step that ended the path.
    finished_at_ms: Option<u64>,
}

impl SimDrive {
    pub fn new(path: SimPath, seed: u64) -> Self {
        SimDrive {
            path,
            seg: 0,
            off: 0.0,
            time_s: 0.0,
            rng: Rng(seed),
            quality: GpsQuality::Normal,
            before_tunnel: GpsQuality::Normal,
            tunnel_end_s: 0.0,
            turn: None,
            last_fix_s: 0,
            finished_at_ms: None,
        }
    }

    pub fn finished(&self) -> bool {
        self.seg >= self.path.speeds.len()
    }

    /// Lets the clock run `dt_s` seconds without moving the car or giving
    /// fixes (after the drive stopped, so the puck can settle).
    pub fn idle(&mut self, dt_s: f64) {
        self.time_s += dt_s.max(0.0);
    }

    /// The simulator's clock in milliseconds: the same clock as the fixes'
    /// `time_ms`, so time speeds scale it (a monotonic clock, not wall time).
    pub fn now_ms(&self) -> u64 {
        (self.time_s * 1000.0).round() as u64
    }

    /// Index of the path point the car last passed (the first point of
    /// its segment). A turn planned at a later point is still ahead.
    pub fn point_index(&self) -> u32 {
        u32::try_from(self.seg).unwrap_or(u32::MAX)
    }

    pub fn quality(&self) -> GpsQuality {
        self.quality
    }

    /// `Tunnel` starts a [`TUNNEL_S`]-second gap and then returns to the
    /// quality before it (setting it again inside a tunnel changes nothing).
    pub fn set_quality(&mut self, q: GpsQuality) {
        if q == GpsQuality::Tunnel {
            if self.quality != GpsQuality::Tunnel {
                self.before_tunnel = self.quality;
                self.tunnel_end_s = self.time_s + TUNNEL_S as f64;
                self.quality = q;
            }
        } else {
            self.quality = q;
        }
    }

    /// On reaching point `at_point` of the current path, continue on `off`
    /// (which starts at that point).
    pub fn plan_turn(&mut self, at_point: u32, off: SimPath) {
        self.turn = Some((at_point as usize, off));
    }

    /// Continues on `path` from the true position's projection on it:
    /// within 300 m before or after point `near_point` when given (where
    /// the session matched the car; a route switched to mid-drive starts
    /// far behind it), else on its first 300 m.
    pub fn follow(&mut self, path: SimPath, near_point: Option<u32>) {
        let here = self.position();
        let (lo, hi) = match near_point {
            Some(i) => {
                let at: f64 = path.lens.iter().take(i as usize).sum();
                (at - FOLLOW_WINDOW_M, at + FOLLOW_WINDOW_M)
            }
            None => (0.0, FOLLOW_WINDOW_M),
        };
        let (mut best, mut seg, mut off) = (f64::INFINITY, 0, 0.0);
        let mut start = 0.0;
        for (i, w) in path.points.windows(2).enumerate() {
            let end = start + path.lens[i];
            if start > hi {
                break;
            }
            if end < lo {
                start = end;
                continue;
            }
            let (ex, ny) = delta_m(w[0], w[1]);
            let (px, py) = delta_m(w[0], here);
            let len2 = ex * ex + ny * ny;
            let t = if len2 > 0.0 {
                ((px * ex + py * ny) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let d = (px - t * ex).hypot(py - t * ny);
            if d < best {
                (best, seg, off) = (d, i, t * len2.sqrt());
            }
            start = end;
        }
        self.path = path;
        self.seg = seg;
        self.off = off;
        self.turn = None;
        // The car moves again, whatever the old path's end.
        self.finished_at_ms = None;
    }

    /// Moves the car by `dt_sim_s` simulated seconds. Gives at most one fix:
    /// the latest whole simulated second crossed (none inside a tunnel).
    pub fn advance(&mut self, dt_sim_s: f64) -> Option<Fix> {
        let dt = dt_sim_s.max(0.0);
        let target = self.time_s + dt;
        let whole = target.floor() as u64;
        let snap = if whole > self.last_fix_s {
            self.step(whole as f64 - self.time_s);
            // Float sums may land just short of the second: snap to it.
            self.time_s = whole as f64;
            self.last_fix_s = whole;
            let s = (self.position(), self.speed(), self.heading());
            self.step(target - self.time_s);
            Some((whole as f64, s))
        } else {
            self.step(dt);
            None
        };
        if self.finished() && self.finished_at_ms.is_none() {
            self.finished_at_ms = Some(self.now_ms());
        }
        if self.quality == GpsQuality::Tunnel && self.time_s >= self.tunnel_end_s {
            self.quality = self.before_tunnel;
        }
        let (second, (pos, speed, heading)) = snap?;
        if self.quality == GpsQuality::Tunnel && second < self.tunnel_end_s {
            return None;
        }
        Some(self.fix(second, pos, speed, heading))
    }

    fn speed(&self) -> f64 {
        if self.finished() {
            0.0
        } else {
            self.path.speeds[self.seg].max(MIN_SPEED_MPS)
        }
    }

    fn heading(&self) -> f64 {
        let n = self.path.points.len();
        let i = self.seg.min(n.saturating_sub(2));
        match (self.path.points.get(i), self.path.points.get(i + 1)) {
            (Some(&a), Some(&b)) => bearing(a, b),
            _ => 0.0,
        }
    }

    fn position(&self) -> LonLat {
        let pts = &self.path.points;
        let Some(&first) = pts.first() else {
            return LonLat { lon: 0.0, lat: 0.0 };
        };
        if self.finished() {
            return pts.last().copied().unwrap_or(first);
        }
        let (a, b) = (pts[self.seg], pts[self.seg + 1]);
        let len = self.path.lens[self.seg];
        let t = if len > 0.0 {
            (self.off / len).clamp(0.0, 1.0)
        } else {
            0.0
        };
        LonLat {
            lon: a.lon + (b.lon - a.lon) * t,
            lat: a.lat + (b.lat - a.lat) * t,
        }
    }

    /// Drives for `dt` seconds along the path, taking a planned turn on the
    /// way.
    fn step(&mut self, mut dt: f64) {
        while dt > 0.0 {
            if self.finished() {
                self.time_s += dt;
                return;
            }
            let speed = self.speed();
            let left = self.path.lens[self.seg] - self.off;
            let need = left / speed;
            if need > dt {
                self.off += speed * dt;
                self.time_s += dt;
                return;
            }
            self.time_s += need;
            dt -= need;
            self.seg += 1;
            self.off = 0.0;
            if self.turn.as_ref().is_some_and(|(p, _)| *p == self.seg)
                && let Some((_, off)) = self.turn.take()
            {
                self.path = off;
                self.seg = 0;
            }
        }
    }

    /// The noisy fix for the true state at whole second `second`.
    fn fix(&mut self, second: f64, pos: LonLat, speed: f64, heading: f64) -> Fix {
        let (sigma, accuracy, speed_sigma, bearing_sigma, jumps) = noise(self.quality);
        let (ge, gn) = (self.rng.gauss(), self.rng.gauss());
        let (mut e, mut n) = (ge * sigma, gn * sigma);
        let jump = self.rng.unit() < 1.0 / JUMP_ONE_IN;
        let angle = self.rng.unit() * std::f64::consts::TAU;
        if jumps && jump {
            e += JUMP_M * angle.sin();
            n += JUMP_M * angle.cos();
        }
        let (gs, gb) = (self.rng.gauss(), self.rng.gauss());
        let finished = self.finished();
        Fix {
            pos: shift(pos, e, n),
            speed_mps: if finished {
                0.0
            } else {
                (speed + gs * speed_sigma).max(0.0) as f32
            },
            bearing_deg: (heading + gb * bearing_sigma).rem_euclid(360.0) as f32,
            accuracy_m: accuracy,
            time_ms: (second * 1000.0).round() as u64,
        }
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

/// Which wrong turn [`SimCar::turn`] takes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SimTurn {
    /// The next decision maneuver's wrong exit ([`miss_target`]).
    MissNext,
    /// A side road off the route ([`side_exit`]).
    SideExit,
}

/// The simulated car: a [`SimDrive`] and which route generation it drives.
/// It holds a simulated position, so nothing here prints one.
pub struct SimCar {
    sim: SimDrive,
    driven_generation: u32,
    /// True while the car drives the current route point for point with no
    /// turn planned (a turn uses the route's shape indexes).
    on_route_path: bool,
}

impl SimCar {
    /// A car at the start of `route`, driving generation `generation`.
    pub fn start(g: &mut Graph, route: &Route, generation: u32, seed: u64) -> SimCar {
        SimCar {
            sim: SimDrive::new(SimPath::along_route(g, route), seed),
            driven_generation: generation,
            on_route_path: true,
        }
    }

    /// The simulated drive: advance, quality, clock.
    pub fn sim(&mut self) -> &mut SimDrive {
        &mut self.sim
    }

    /// The simulator's clock.
    pub fn now_ms(&self) -> u64 {
        self.sim.now_ms()
    }

    /// The GPS quality now.
    pub fn quality(&self) -> GpsQuality {
        self.sim.quality()
    }

    /// True while the car drives the route point for point (no wrong turn
    /// under way).
    pub fn on_route_path(&self) -> bool {
        self.on_route_path
    }

    /// Whether the car still moves in a trip at `state`. False once arrived,
    /// or once its path ended and its last fixes had [`FINISH_GRACE_S`]
    /// simulated seconds to arrive (a dead end after a wrong turn never
    /// arrives): then only the clock runs, with [`SimDrive::idle`].
    pub fn can_move(&self, state: &NavState) -> bool {
        state.status != NavStatus::Arrived
            && self
                .sim
                .finished_at_ms
                .is_none_or(|t| self.now_ms() < t + FINISH_GRACE_S * 1000)
    }

    /// True when the route changed and the car still drives the old one.
    pub fn needs_follow(&self, state: &NavState) -> bool {
        state.generation != self.driven_generation
    }

    /// True when a wrong road ended with the car still matched to its route:
    /// no new route comes then, so only [`Self::follow`] moves the car on.
    pub fn ended_on_route(&self, state: &NavState) -> bool {
        !self.on_route_path && self.sim.finished() && state.status == NavStatus::OnRoute
    }

    /// After a route switch: the car continues on `route` from where it is,
    /// near the session's match when it has one (a toll switch matches the
    /// car far along a route that starts behind it).
    pub fn follow_if_needed(&mut self, g: &mut Graph, route: &Route, state: &NavState) {
        if self.needs_follow(state) {
            self.follow(g, route, state);
        }
    }

    /// Continues on `route` from the match, switch or not (a car stopped at
    /// the end of a wrong road that stayed on the route).
    pub fn follow(&mut self, g: &mut Graph, route: &Route, state: &NavState) {
        let path = SimPath::along_route(g, route);
        self.sim.follow(path, state.matched.map(|m| m.shape_index));
        self.driven_generation = state.generation;
        self.on_route_path = true;
    }

    /// Takes a wrong turn at the next target past the car. False without a
    /// target, or while the car is off the route path.
    pub fn turn(&mut self, g: &mut Graph, route: &Route, state: &NavState, kind: SimTurn) -> bool {
        if !self.on_route_path {
            return false;
        }
        let here = self.sim.point_index();
        let target = match kind {
            SimTurn::MissNext => miss_target(g, route, state.maneuver.unwrap_or(0), here),
            SimTurn::SideExit => side_exit(g, route, here),
        };
        let Some((at, exit)) = target else {
            return false;
        };
        self.turn_to(g, at, exit);
        true
    }

    /// Plans the wrong turn at route point `at` into edge `exit` (a target
    /// from [`miss_target`] or [`side_exit`]).
    pub fn turn_to(&mut self, g: &mut Graph, at: u32, exit: GraphId) {
        self.sim
            .plan_turn(at, SimPath::off_road(g, exit, OFF_ROAD_M));
        self.on_route_path = false;
    }
}

// ---- tests ----
#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::routing::testgraph::{TestGraph, offset};
    use brumie_core::routing::{ManeuverKind, RouteRequest, RoutingSection, SearchScratch, route};

    fn origin() -> LonLat {
        LonLat {
            lon: 2.1,
            lat: 48.1,
        }
    }

    fn at(east_m: f64, north_m: f64) -> LonLat {
        offset(origin(), east_m, north_m)
    }

    /// A straight eastward path of `len_m` split in 100 m segments, all at
    /// `speed`.
    fn straight(len_m: f64, speed: f64) -> SimPath {
        let n = (len_m / 100.0) as usize;
        let points = (0..=n).map(|i| at(i as f64 * 100.0, 0.0)).collect();
        SimPath::from_points(points, vec![speed; n])
    }

    /// Metres between two points (small distances).
    fn dist(a: LonLat, b: LonLat) -> f64 {
        let k = a.lat.to_radians().cos();
        ((a.lon - b.lon) * k).hypot(a.lat - b.lat) * 111_194.93
    }

    /// Eastward metres of `p` from the test origin.
    fn east(p: LonLat) -> f64 {
        (p.lon - origin().lon) * origin().lat.to_radians().cos() * 111_194.93
    }

    fn north(p: LonLat) -> f64 {
        (p.lat - origin().lat) * 111_194.93
    }

    /// Fixes of `n` one-second advances.
    fn fixes(d: &mut SimDrive, n: usize) -> Vec<Fix> {
        (0..n).filter_map(|_| d.advance(1.0)).collect()
    }

    #[test]
    fn one_fix_per_simulated_second() {
        let mut d = SimDrive::new(straight(5000.0, 10.0), 1);
        let n = (0..8).filter(|_| d.advance(0.25).is_some()).count();
        assert_eq!(n, 2);
        let f = d.advance(3.0);
        assert!(f.is_some(), "a 3 s step gives a fix");
        let mut last = 0;
        let mut d = SimDrive::new(straight(5000.0, 10.0), 1);
        for _ in 0..40 {
            if let Some(f) = d.advance(0.7) {
                assert!(f.time_ms > last, "time goes forward");
                last = f.time_ms;
            }
        }
        assert!(last > 0);
    }

    #[test]
    fn drives_at_road_speed() {
        let points = vec![at(0.0, 0.0), at(50.0, 0.0), at(5000.0, 0.0)];
        let mut d = SimDrive::new(SimPath::from_points(points, vec![10.0, 20.0]), 1);
        d.set_quality(GpsQuality::Clean);
        let f = fixes(&mut d, 10).pop().expect("fixes");
        // 5 s at 10 m/s, then 5 s at 20 m/s.
        let travelled = east(f.pos);
        assert!((travelled - 150.0).abs() < 1.0, "travelled {travelled}");
        let mut d = SimDrive::new(straight(5000.0, 10.0), 1);
        d.set_quality(GpsQuality::Clean);
        let f = fixes(&mut d, 10).pop().expect("fixes");
        assert!((east(f.pos) - 100.0).abs() < 1.0);
        assert!((f.speed_mps - 10.0).abs() < 1e-4);
        assert!(
            (f.bearing_deg - 90.0).abs() < 15.0,
            "bearing {}",
            f.bearing_deg
        );
    }

    #[test]
    fn clean_fixes_lie_on_path() {
        let mut d = SimDrive::new(straight(5000.0, 13.0), 7);
        d.set_quality(GpsQuality::Clean);
        for f in fixes(&mut d, 100) {
            assert!(north(f.pos).abs() < 0.01, "off the path");
            assert!((f.accuracy_m - 3.0).abs() < 1e-6);
        }
    }

    #[test]
    fn noise_is_deterministic() {
        let run = |seed| {
            let mut d = SimDrive::new(straight(5000.0, 10.0), seed);
            d.set_quality(GpsQuality::Poor);
            fixes(&mut d, 50)
        };
        let (a, b, c) = (run(3), run(3), run(4));
        assert!(a == b, "same seed, different fixes");
        assert!(a != c, "different seeds, same fixes");
    }

    #[test]
    fn normal_noise_spread() {
        let mut d2 = SimDrive::new(straight(50_000.0, 10.0), 11);
        d2.set_quality(GpsQuality::Clean);
        let mut d3 = SimDrive::new(straight(50_000.0, 10.0), 11);
        d3.set_quality(GpsQuality::Normal);
        let mut err = 0.0;
        let mut m = 0;
        for _ in 0..1000 {
            let (t, f) = (d2.advance(1.0), d3.advance(1.0));
            err += dist(t.expect("fix").pos, f.expect("fix").pos);
            m += 1;
        }
        let mean = err / f64::from(m);
        assert!((3.0..8.0).contains(&mean), "mean error {mean}");
    }

    #[test]
    fn poor_has_jumps() {
        let mut d = SimDrive::new(straight(50_000.0, 10.0), 5);
        d.set_quality(GpsQuality::Poor);
        let mut t = SimDrive::new(straight(50_000.0, 10.0), 5);
        t.set_quality(GpsQuality::Clean);
        let mut worst: f64 = 0.0;
        for _ in 0..300 {
            let (a, b) = (d.advance(1.0).expect("fix"), t.advance(1.0).expect("fix"));
            worst = worst.max(dist(a.pos, b.pos));
        }
        assert!(worst >= 40.0, "largest error {worst}");
    }

    #[test]
    fn tunnel_gives_no_fix_for_10_s_then_resumes() {
        let mut d = SimDrive::new(straight(50_000.0, 25.0), 2);
        d.set_quality(GpsQuality::Clean);
        let before = fixes(&mut d, 5).pop().expect("fix");
        d.set_quality(GpsQuality::Tunnel);
        assert!(d.quality() == GpsQuality::Tunnel);
        let mut gap = 0;
        let after = loop {
            if let Some(f) = d.advance(1.0) {
                break f;
            }
            gap += 1;
            assert!(gap < 20, "the tunnel never ends");
        };
        assert_eq!(gap, TUNNEL_S as usize - 1, "silent seconds");
        assert_eq!(after.time_ms - before.time_ms, TUNNEL_S * 1000);
        let jump = east(after.pos) - east(before.pos);
        assert!((jump - 250.0).abs() < 1.0, "jump {jump}");
        assert!(d.quality() == GpsQuality::Clean, "quality is back");
    }

    /// West to a junction J at the origin; straight on east (dead end 600 m
    /// on) or a turn north.
    fn t_junction() -> Vec<u8> {
        let mut t = TestGraph::new();
        let w = t.node_at(at(-500.0, 0.0));
        let j = t.node_at(at(0.0, 0.0));
        let e = t.node_at(at(600.0, 0.0));
        let n = t.node_at(at(0.0, 500.0));
        t.way(w, j);
        t.way(j, e);
        t.way(j, n);
        t.build()
    }

    fn run(bytes: &[u8], from: LonLat, to: LonLat) -> Route {
        let sec = RoutingSection::open(bytes).unwrap();
        let req = RouteRequest {
            origin: from,
            destination: to,
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        };
        route(&sec, &req, &mut SearchScratch::new()).expect("a route")
    }

    #[test]
    fn off_road_goes_straight_on() {
        let bytes = t_junction();
        let r = run(&bytes, at(-400.0, 3.0), at(0.0, 400.0));
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let p = SimPath::off_road(&mut g, r.edges[0], 5000.0);
        let end = *p.points.last().expect("points");
        assert!((east(end) - 600.0).abs() < 2.0, "ends east of the junction");
        assert!(north(end).abs() < 2.0, "never turns north");
        assert!(p.points.len() >= 3);
        // A short limit stops early.
        let short = SimPath::off_road(&mut g, r.edges[0], 100.0);
        assert!(short.points.len() <= p.points.len());
        assert!(east(*short.points.last().unwrap()) <= 1.0);
        // Speeds come from the edges (30 km/h test default).
        assert!((p.speeds[0] - 30.0 / 3.6).abs() < 0.01);
        assert_eq!(p.speeds.len(), p.points.len() - 1);
    }

    #[test]
    fn planned_turn_takes_off_path() {
        let main = straight(5000.0, 10.0);
        let off = SimPath::from_points(
            vec![at(300.0, 0.0), at(300.0, 100.0), at(300.0, 5000.0)],
            vec![10.0, 10.0],
        );
        let mut d = SimDrive::new(main, 1);
        d.set_quality(GpsQuality::Clean);
        d.plan_turn(3, off);
        let mut f = None;
        for _ in 0..40 {
            f = d.advance(1.0).or(f);
        }
        let f = f.expect("fix");
        assert!((east(f.pos) - 300.0).abs() < 0.1, "left the main road");
        assert!(north(f.pos) > 50.0, "on the off path");
        assert!(
            f.bearing_deg < 15.0 || f.bearing_deg > 345.0,
            "bearing {}",
            f.bearing_deg
        );
    }

    #[test]
    fn follow_continues_from_true_position() {
        let mut d = SimDrive::new(straight(5000.0, 10.0), 1);
        d.set_quality(GpsQuality::Clean);
        fixes(&mut d, 20);
        // A new path whose line runs 30 m north, the same direction.
        let new = SimPath::from_points(vec![at(0.0, 30.0), at(5000.0, 30.0)], vec![10.0]);
        d.follow(new, None);
        let f = d.advance(1.0).expect("fix");
        assert!((east(f.pos) - 210.0).abs() < 1.0, "east {}", east(f.pos));
        assert!((north(f.pos) - 30.0).abs() < 0.1, "snapped to the new path");
        assert!(!d.finished());
    }

    #[test]
    fn follow_projects_near_the_match() {
        // Out east 2 km and back west on the same road; the car is on the
        // way back at x = 500 m (3.5 km along).
        let mut points: Vec<LonLat> = (0..=20).map(|i| at(f64::from(i) * 100.0, 0.0)).collect();
        points.extend((0..20).rev().map(|i| at(f64::from(i) * 100.0, 0.0)));
        let path = SimPath::from_points(points, vec![10.0]);
        let mut d = SimDrive::new(path.clone(), 1);
        d.set_quality(GpsQuality::Clean);
        fixes(&mut d, 350);
        // The same path with 1 km more at its start, matched at point 36
        // (4.5 km along it); the first pass at x = 500 m is 3 km before.
        let mut longer = vec![at(-1000.0, 0.0)];
        longer.extend(path.points.iter().copied());
        d.follow(SimPath::from_points(longer.clone(), vec![10.0]), Some(36));
        let f = d.advance(1.0).expect("fix");
        assert!((east(f.pos) - 490.0).abs() < 1.0, "east {}", east(f.pos));
        // Without a match: only the segment starting in the first 300 m (the
        // 1 km one), so the car lands at its end.
        d.follow(SimPath::from_points(longer, vec![10.0]), None);
        let f = d.advance(1.0).expect("fix");
        assert!((east(f.pos) - 10.0).abs() < 1.0, "east {}", east(f.pos));
    }

    #[test]
    fn stops_at_the_end() {
        let mut d = SimDrive::new(straight(100.0, 10.0), 1);
        d.set_quality(GpsQuality::Clean);
        fixes(&mut d, 20);
        assert!(d.finished());
        let f = d.advance(1.0).expect("fixes do not stop");
        assert!((east(f.pos) - 100.0).abs() < 0.01);
        assert!(f.speed_mps == 0.0);
    }

    #[test]
    fn side_exit_skips_maneuver_nodes() {
        // West to east, a side road north at A (no maneuver), then a left
        // turn at B (a maneuver), destination up the north road.
        let mut t = TestGraph::new();
        let w = t.node_at(at(-600.0, 0.0));
        let a = t.node_at(at(-300.0, 0.0));
        let b = t.node_at(at(300.0, 0.0));
        let n = t.node_at(at(300.0, 500.0));
        let sa = t.node_at(at(-300.0, 300.0));
        t.way(w, a);
        t.way(a, b);
        t.way(b, n);
        t.way(a, sa);
        let be = t.node_at(at(600.0, 0.0));
        t.way(b, be);
        let bytes = t.build();
        let r = run(&bytes, at(-550.0, 2.0), at(300.0, 450.0));
        let kinds: Vec<_> = r.maneuvers.iter().map(|m| m.kind).collect();
        assert!(kinds.contains(&ManeuverKind::Left), "{kinds:?}");
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let (idx, edge) = side_exit(&mut g, &r, 0).expect("a side exit at A");
        let p = r.shape[idx as usize];
        assert!((east(p) + 300.0).abs() < 2.0, "at A, not at B");
        assert!(!r.edges.contains(&edge), "not a route edge");
        assert!(
            r.maneuvers.iter().all(|m| m.shape_index != idx),
            "no maneuver there"
        );
        // From A on, the only node ahead is B, which has a maneuver.
        assert!(side_exit(&mut g, &r, idx).is_none());
    }

    #[test]
    fn along_route_keeps_shape_points() {
        let bytes = t_junction();
        let r = run(&bytes, at(-400.0, 3.0), at(0.0, 400.0));
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let p = SimPath::along_route(&mut g, &r);
        assert_eq!(p.points.len(), r.shape.len());
        assert_eq!(p.speeds.len(), r.shape.len() - 1);
        assert!(p.speeds.iter().all(|&s| (s - 30.0 / 3.6).abs() < 0.01));
    }

    #[test]
    fn fix_clock_survives_irregular_steps() {
        let lens = [7.3, 11.9, 3.1];
        let speeds = [3.7, 13.1, 8.9, 21.3];
        let mut points = vec![at(0.0, 0.0)];
        let mut x = 0.0;
        for i in 0..200 {
            x += lens[i % lens.len()];
            points.push(at(x, 0.0));
        }
        let sp = (0..200).map(|i| speeds[i % speeds.len()]).collect();
        let mut d = SimDrive::new(SimPath::from_points(points, sp), 9);
        let dts = [0.013, 0.37, 0.0166, 1.9];
        let (mut last, mut t, mut i) = (0, 0.0, 0);
        while t < 400.0 {
            let dt = dts[i % dts.len()];
            i += 1;
            t += dt;
            if let Some(f) = d.advance(dt) {
                assert!(f.time_ms > last, "time_ms did not increase");
                assert!(f.time_ms % 1000 == 0, "not a whole second");
                last = f.time_ms;
            }
        }
        assert!(last >= 390_000, "fixes kept coming");
    }

    #[test]
    fn miss_target_is_a_wrong_exit_at_the_junction() {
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
        let r = route(&sec, &req, &mut SearchScratch::new()).expect("a route");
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

    // ---- SimCar on the Clermont fixture ----
    use brumie_core::geo::LonLat as Ll;
    use brumie_core::nav::{MatchedPos, NavState, NavStatus};
    use brumie_core::routing::{RouteOptions as Opts, route_choices};

    const JAUDE: Ll = Ll {
        lon: 3.0822,
        lat: 45.7772,
    };
    const STATION: Ll = Ll {
        lon: 3.1003,
        lat: 45.7787,
    };

    fn clermont() -> crate::LoadedPack {
        let testdata = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let key = (
            0,
            crate::read_public_key(&testdata.join("dev.pub")).unwrap(),
        );
        crate::load_pack(&testdata.join("clermont.brumiepack"), &[key]).expect("loads")
    }

    fn state(generation: u32, maneuver: u32, shape_index: Option<u32>) -> NavState {
        NavState {
            status: NavStatus::OnRoute,
            matched: shape_index.map(|i| MatchedPos {
                pos: JAUDE,
                shape_index: i,
                along_m: 0.0,
            }),
            maneuver: Some(maneuver),
            distance_to_maneuver_m: 0.0,
            speed_limit_kmh: 0,
            remaining_m: 0.0,
            remaining_s: 0.0,
            generation,
            ready_routes: 0,
        }
    }

    /// Metres from `p` to the nearest segment of `route`.
    fn off_route_m(route: &Route, p: Ll) -> f64 {
        route
            .shape
            .windows(2)
            .map(|w| {
                let (ex, ny) = delta_m(w[0], w[1]);
                let (px, py) = delta_m(w[0], p);
                let len2 = ex * ex + ny * ny;
                let t = if len2 > 0.0 {
                    ((px * ex + py * ny) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (px - t * ex).hypot(py - t * ny)
            })
            .fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn car_follows_a_new_route_from_the_match() {
        let pack = clermont();
        let src = pack.routing().expect("routing");
        let cards = route_choices(
            &src,
            JAUDE,
            STATION,
            Opts::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("choices");
        // The last card is the alternative: it leaves the fastest route.
        let first = &cards[cards.len() - 1].route;
        let mut g = Graph::new(&src);
        let mut car = SimCar::start(&mut g, first, 0, 1);
        car.sim().set_quality(GpsQuality::Clean);
        let mut before = None;
        for _ in 0..40 {
            before = car.sim().advance(1.0).or(before);
        }
        let before = before.expect("a fix").pos;
        // A reroute from the car to the station, which parts from the old path
        // somewhere ahead: a car that kept the old path would be off it.
        let second = &route_choices(
            &src,
            before,
            STATION,
            Opts::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("choices")[0]
            .route;
        // Same generation: nothing to follow.
        let same = state(0, 0, Some(0));
        assert!(!car.needs_follow(&same));
        car.follow_if_needed(&mut g, second, &same);
        assert!(car.on_route_path());
        // A new generation: the car moves onto the new path from the match.
        car.follow_if_needed(&mut g, second, &state(1, 0, Some(0)));
        assert!(!car.needs_follow(&state(1, 0, Some(0))));
        let mut last = before;
        for _ in 0..60 {
            if let Some(fix) = car.sim().advance(1.0) {
                let (e, n) = delta_m(last, fix.pos);
                assert!(e.hypot(n) < 30.0, "the car jumped {:.0} m", e.hypot(n));
                last = fix.pos;
                assert!(
                    off_route_m(second, last) < 15.0,
                    "the car is not on the new route"
                );
            }
        }
        let (e, n) = delta_m(before, last);
        assert!(e.hypot(n) > 5.0, "the car did not move");
    }

    #[test]
    fn miss_turn_leaves_the_route() {
        let pack = clermont();
        let src = pack.routing().expect("routing");
        let cards = route_choices(
            &src,
            JAUDE,
            STATION,
            Opts::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("choices");
        let route = &cards[0].route;
        let mut g = Graph::new(&src);
        let mut car = SimCar::start(&mut g, route, 0, 1);
        car.sim().set_quality(GpsQuality::Clean);
        assert!(car.turn(&mut g, route, &state(0, 3, None), SimTurn::MissNext));
        let mut farthest = 0.0_f64;
        for _ in 0..600 {
            if let Some(fix) = car.sim().advance(1.0) {
                farthest = farthest.max(off_route_m(route, fix.pos));
            }
        }
        // 600 s: the turn lies far enough along the route that 60 s of a
        // slow first road does not reach it.
        assert!(farthest > 40.0, "only {farthest:.0} m off the route");
    }

    #[test]
    fn turn_off_route_path_is_refused() {
        let pack = clermont();
        let src = pack.routing().expect("routing");
        let cards = route_choices(
            &src,
            JAUDE,
            STATION,
            Opts::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("choices");
        let route = &cards[0].route;
        let mut g = Graph::new(&src);
        let mut car = SimCar::start(&mut g, route, 0, 1);
        assert!(car.turn(&mut g, route, &state(0, 0, None), SimTurn::MissNext));
        assert!(!car.turn(&mut g, route, &state(0, 0, None), SimTurn::MissNext));
        assert!(!car.turn(&mut g, route, &state(0, 0, None), SimTurn::SideExit));
        // After following a route again the car may turn.
        car.follow_if_needed(&mut g, route, &state(1, 0, None));
        assert!(car.turn(&mut g, route, &state(1, 0, None), SimTurn::SideExit));
    }

    #[test]
    fn the_car_moves_until_arrival_or_its_path_ended() {
        let pack = clermont();
        let src = pack.routing().expect("routing");
        let cards = route_choices(
            &src,
            JAUDE,
            STATION,
            Opts::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("choices");
        let route = &cards[0].route;
        let mut g = Graph::new(&src);
        let mut car = SimCar::start(&mut g, route, 0, 1);
        let on_route = state(0, 0, Some(0));
        let arrived = NavState {
            status: NavStatus::Arrived,
            ..on_route
        };
        assert!(car.can_move(&on_route) && !car.can_move(&arrived));
        // A path of 6 s.
        let end = shift(JAUDE, 60.0, 0.0);
        *car.sim() = SimDrive::new(SimPath::from_points(vec![JAUDE, end], vec![10.0]), 1);
        let mut stopped = None;
        for _ in 0..200 {
            car.sim().advance(0.1);
            if !car.can_move(&on_route) {
                stopped = Some(car.now_ms());
                break;
            }
        }
        // 5 s later, for the last fixes.
        let stopped = stopped.expect("the car stops");
        assert!((10_900..=11_200).contains(&stopped), "after {stopped} ms");
        // A new path moves it again.
        car.follow(&mut g, route, &on_route);
        assert!(car.can_move(&on_route));
    }
}
