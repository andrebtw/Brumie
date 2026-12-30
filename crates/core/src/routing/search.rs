// SPDX-License-Identifier: GPL-3.0-or-later
//! Edge-based A* search.
//!
//! A label is a directed edge, so turn costs, turn restrictions and the U-turn
//! rule apply between consecutive edges. A label's cost covers its whole edge;
//! the priority adds [`Costing::heuristic`] of a lower bound of the
//! straight-line distance from the edge's end node to the nearest destination
//! point.
//!
//! * **Seeds.** Each origin candidate costs `(1 - fraction) * edge_cost`.
//! * **Arrival.** Reaching a destination candidate's edge pushes a separate
//!   arrival entry costing `fraction * edge_cost` for that edge (instead of
//!   the full edge), plus [`Costing::snap_penalty`] of the candidate's
//!   `penalty_m`. The penalty only ranks destination candidates (it is
//!   never negative and only arrival entries carry it, so every other
//!   priority stays a lower bound); route assembly leaves it out. An origin and destination on the same edge with the
//!   destination ahead push a one-edge arrival costing the part in between.
//!   The search ends when an arrival entry is popped: every other entry's
//!   priority is a lower bound, so that arrival is the cheapest.
//! * **Moves.** From an edge into node `n`, every outgoing edge of `n` across
//!   its level copies (transitions cost 0) is tried, unless the costing
//!   forbids it, a restriction bit of the incoming edge forbids it, or it is
//!   the opposing edge (a U-turn) while `n` has another usable edge. A move
//!   into a missing tile (its end node cannot be read: the pack ends there)
//!   is not a usable edge for that rule, so the U-turn stays possible at a
//!   pack border.
//! * **Escaping a forbidden origin road.** An origin candidate on an edge the
//!   costing forbids (the car is on a toll road with tolls off) seeds an
//!   *escaping* label. From an escaping label, forbidden moves are allowed
//!   and stay escaping; an allowed move gives a normal label; a normal label
//!   never takes a forbidden edge. So a forbidden edge is only ever reached
//!   by an escaping label and one label per edge still suffices. Forbidden
//!   edges cost [`ESCAPE_COST_FACTOR`] times their cost, so the route leaves
//!   the forbidden road early, staying on it only when that is much cheaper
//!   than any way off it, rather than following it because it is fast.
//!   Destinations are only arrived at by allowed moves.
//! * **Hierarchy limits.** Level 2 edges are expanded only when their start
//!   node is within 5 km (straight line) of an origin or destination point
//!   (measured to the disc holding that end's points, see `Disc`),
//!   level 1 edges within 100 km, level 0 always. Destination edges are never
//!   limited. If the limited pass prunes an edge and finds nothing, the search
//!   runs once more without limits.
//! * **Memory.** At most `MAX_LABELS` labels (one per directed edge reached)
//!   and four heap entries per label. Going over gives
//!   [`RouteError::SearchLimit`].
//!
//! Distances are haversine (the same formula and radius the graph builder uses
//! for edge lengths, so the heuristic stays a lower bound). Missing or corrupt
//! tiles make the affected edges unusable; the search never panics on them.
use alloc::collections::{BTreeMap, BinaryHeap};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use super::costing::{Costing, Turn, classify_turn};
use super::snap::PathLocation;
use super::source::Graph;
use super::tile::{EdgeInfo, EdgeRec, GraphId, NodeRec};
use crate::geo::LonLat;

/// Most labels (directed edges) one search may hold.
pub const MAX_LABELS: usize = 1 << 20;
/// Heap entries allowed per label (improved labels and arrivals add entries).
const HEAP_PER_LABEL: usize = 4;
const LEVEL2_RADIUS_M: f64 = 5_000.0;
const LEVEL1_RADIUS_M: f64 = 100_000.0;
const EARTH_RADIUS_M: f64 = 6_371_008.8;
const NO_PRED: u32 = u32::MAX;
/// Cost factor of a forbidden edge driven while escaping a forbidden origin
/// road. Large enough that leaving at the first exit wins unless the free
/// roads from it are about ten times slower than staying on.
const ESCAPE_COST_FACTOR: f32 = 10.0;

/// A route as directed edges. The first edge is driven from `start_fraction`,
/// the last up to `end_fraction` (the same edge when the path has one edge).
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    pub edges: Vec<GraphId>,
    pub start_fraction: f32,
    pub end_fraction: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteError {
    /// The origin candidate list is empty.
    NoRoadNearOrigin,
    /// The destination candidate list is empty.
    NoRoadNearDestination,
    NoRoute,
    /// The search went over its label or heap cap.
    SearchLimit,
}

struct Label {
    edge: GraphId,
    /// Label index of the previous edge, `NO_PRED` for a seed.
    pred: u32,
    cost: f32,
    /// Seed labels only: where on the edge the route starts.
    start_fraction: f32,
    /// On a forbidden edge, escaping a forbidden origin road (see the module
    /// docs). Always `!costing.allowed(edge)`.
    escaping: bool,
    settled: bool,
}

#[derive(Clone, Copy)]
enum Step {
    /// Expand this label.
    Expand(u32),
    /// The path of label `from`, then destination candidate `dest`.
    Arrive { from: u32, dest: u32 },
    /// Origin candidate `origin` straight to destination candidate `dest` on
    /// the same edge.
    Direct { origin: u32, dest: u32 },
}

struct Entry {
    prio: f32,
    cost: f32,
    step: Step,
}

impl Ord for Entry {
    // Reversed: `BinaryHeap` is a max-heap and the cheapest entry goes first.
    fn cmp(&self, other: &Self) -> Ordering {
        other.prio.total_cmp(&self.prio)
    }
}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Entry {}

/// Reusable search memory: labels, the edge-to-label map and the priority
/// queue. Keeps its allocations between searches; grows up to [`MAX_LABELS`].
pub struct SearchScratch {
    labels: Vec<Label>,
    index: BTreeMap<u64, u32>,
    heap: BinaryHeap<Entry>,
    cap: usize,
    retried: bool,
}

impl Default for SearchScratch {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchScratch {
    pub fn new() -> Self {
        SearchScratch {
            labels: Vec::new(),
            index: BTreeMap::new(),
            heap: BinaryHeap::new(),
            cap: MAX_LABELS,
            retried: false,
        }
    }

    /// A scratch with a smaller label cap (host workers use it).
    pub fn with_cap(cap: usize) -> Self {
        SearchScratch {
            cap: cap.min(MAX_LABELS),
            ..Self::new()
        }
    }

    /// Clears the scratch, then releases memory: labels down to `max_labels`
    /// and the heap down to `HEAP_PER_LABEL * max_labels` entries.
    pub fn shrink_to(&mut self, max_labels: usize) {
        self.clear();
        self.labels.shrink_to(max_labels);
        self.heap
            .shrink_to(max_labels.saturating_mul(HEAP_PER_LABEL));
    }

    /// Labels the scratch can hold without growing.
    pub fn label_capacity(&self) -> usize {
        self.labels.capacity()
    }

    /// Whether the last [`find_path`] needed the retry without hierarchy
    /// limits (the limited pass found nothing).
    pub fn retried(&self) -> bool {
        self.retried
    }

    fn clear(&mut self) {
        self.labels.clear();
        self.index.clear();
        self.heap.clear();
    }

    fn push(&mut self, e: Entry) -> Result<(), RouteError> {
        if self.heap.len() >= self.cap.saturating_mul(HEAP_PER_LABEL) {
            return Err(RouteError::SearchLimit);
        }
        self.heap.push(e);
        Ok(())
    }

    /// Records `cost` for `edge` if it is new or cheaper, and queues it.
    /// `escaping` is the same for every label of one edge (whether the
    /// costing forbids it), so keying labels by edge stays sound.
    fn relax(
        &mut self,
        edge: GraphId,
        pred: u32,
        cost: f32,
        start_fraction: f32,
        escaping: bool,
        prio: f32,
    ) -> Result<(), RouteError> {
        let idx = match self.index.get(&edge.to_u64()) {
            Some(&i) => {
                let Some(l) = self.labels.get_mut(i as usize) else {
                    return Ok(());
                };
                if l.settled || l.cost <= cost {
                    return Ok(());
                }
                l.cost = cost;
                l.pred = pred;
                l.start_fraction = start_fraction;
                l.escaping = escaping;
                i
            }
            None => {
                if self.labels.len() >= self.cap {
                    return Err(RouteError::SearchLimit);
                }
                let i = self.labels.len() as u32;
                self.labels.push(Label {
                    edge,
                    pred,
                    cost,
                    start_fraction,
                    escaping,
                    settled: false,
                });
                self.index.insert(edge.to_u64(), i);
                i
            }
        };
        self.push(Entry {
            prio,
            cost,
            step: Step::Expand(idx),
        })
    }

    /// Edges from the seed to label `last`, in driving order.
    fn chain(&self, last: u32) -> (Vec<GraphId>, f32) {
        let mut edges = Vec::new();
        let mut start = 0.0;
        let mut i = last;
        while let Some(l) = self.labels.get(i as usize) {
            if edges.len() > self.labels.len() {
                break; // cannot happen: preds are settled, cheaper labels
            }
            edges.push(l.edge);
            start = l.start_fraction;
            i = l.pred;
        }
        edges.reverse();
        (edges, start)
    }
}

/// The smallest disc around the first of some points that holds them all.
/// The distance to it is a lower bound of the distance to the nearest
/// point, for one haversine whatever the number of candidates.
struct Disc {
    centre: LonLat,
    radius: f64,
}

impl Disc {
    fn around(pts: &[LonLat]) -> Option<Disc> {
        let centre = *pts.first()?;
        let radius = pts
            .iter()
            .map(|q| haversine_m(centre, *q))
            .fold(0.0, f64::max);
        Some(Disc { centre, radius })
    }

    fn dist(&self, p: LonLat) -> f64 {
        (haversine_m(self.centre, p) - self.radius).max(0.0)
    }
}

/// Origin and destination points, for the heuristic and hierarchy limits.
struct Ends {
    origin: Disc,
    dest: Disc,
}

impl Ends {
    fn to_dest(&self, p: LonLat) -> f64 {
        self.dest.dist(p)
    }

    fn to_nearest_end(&self, p: LonLat) -> f64 {
        self.origin.dist(p).min(self.to_dest(p))
    }
}

enum Outcome {
    Found(Path),
    Exhausted { pruned: bool },
}

/// Finds the cheapest path from any origin candidate to any destination
/// candidate. Origin candidates whose tiles are missing are ignored. An
/// origin candidate on an edge `costing` forbids is escaped to the first
/// allowed exit (see the module docs); destination candidates on forbidden
/// edges are never arrived at.
pub fn find_path(
    g: &mut Graph,
    origin: &[PathLocation],
    dest: &[PathLocation],
    costing: &Costing,
    scratch: &mut SearchScratch,
) -> Result<Path, RouteError> {
    if origin.is_empty() {
        return Err(RouteError::NoRoadNearOrigin);
    }
    if dest.is_empty() {
        return Err(RouteError::NoRoadNearDestination);
    }
    scratch.retried = false;
    let points = |g: &mut Graph, locs: &[PathLocation]| -> Vec<LonLat> {
        locs.iter()
            .filter_map(|l| point_at(&g.edge_info(l.edge)?, frac(l.fraction)))
            .collect()
    };
    let (Some(o), Some(d)) = (
        Disc::around(&points(g, origin)),
        Disc::around(&points(g, dest)),
    ) else {
        return Err(RouteError::NoRoute);
    };
    let ends = Ends { origin: o, dest: d };
    let result = match search(g, &ends, origin, dest, costing, scratch, true)? {
        Outcome::Found(p) => Ok(p),
        Outcome::Exhausted { pruned: false } => Err(RouteError::NoRoute),
        Outcome::Exhausted { pruned: true } => {
            scratch.retried = true;
            match search(g, &ends, origin, dest, costing, scratch, false)? {
                Outcome::Found(p) => Ok(p),
                Outcome::Exhausted { .. } => Err(RouteError::NoRoute),
            }
        }
    };
    scratch.clear();
    result
}

fn search(
    g: &mut Graph,
    ends: &Ends,
    origin: &[PathLocation],
    dest: &[PathLocation],
    costing: &Costing,
    s: &mut SearchScratch,
    limited: bool,
) -> Result<Outcome, RouteError> {
    s.clear();
    for (oi, o) in origin.iter().enumerate() {
        let Some(rec) = g.edge(o.edge) else {
            continue;
        };
        // A forbidden origin edge starts an escaping label.
        let escaping = !costing.allowed(&rec);
        let f = frac(o.fraction);
        let ec = edge_cost(costing, &rec, escaping);
        for (di, d) in dest.iter().enumerate() {
            let fd = frac(d.fraction);
            // Destinations are allowed-only: never arrive on a forbidden edge.
            if d.edge == o.edge && fd >= f && !escaping {
                let c = (fd - f) * ec + costing.snap_penalty(d.penalty_m);
                s.push(Entry {
                    prio: c,
                    cost: c,
                    step: Step::Direct {
                        origin: oi as u32,
                        dest: di as u32,
                    },
                })?;
            }
        }
        let Some(end) = g.node(rec.end) else {
            continue;
        };
        let cost = (1.0 - f) * ec;
        let prio = cost + costing.heuristic(ends.to_dest(end.pos) as f32);
        s.relax(o.edge, NO_PRED, cost, f, escaping, prio)?;
    }

    let mut pruned = false;
    while let Some(entry) = s.heap.pop() {
        match entry.step {
            Step::Direct {
                origin: oi,
                dest: di,
            } => {
                let (o, d) = (origin[oi as usize], dest[di as usize]);
                return Ok(Outcome::Found(Path {
                    edges: vec![o.edge],
                    start_fraction: frac(o.fraction),
                    end_fraction: frac(d.fraction),
                }));
            }
            Step::Arrive { from, dest: di } => {
                let d = dest[di as usize];
                let (mut edges, start_fraction) = s.chain(from);
                edges.push(d.edge);
                return Ok(Outcome::Found(Path {
                    edges,
                    start_fraction,
                    end_fraction: frac(d.fraction),
                }));
            }
            Step::Expand(li) => {
                let Some(l) = s.labels.get_mut(li as usize) else {
                    continue;
                };
                if l.settled || l.cost != entry.cost {
                    continue; // stale entry
                }
                l.settled = true;
                let (edge, cost, escaping) = (l.edge, l.cost, l.escaping);
                let ctx = Expansion {
                    ends,
                    dest,
                    costing,
                    limited,
                    escaping,
                };
                ctx.expand(g, s, li, edge, cost, &mut pruned)?;
            }
        }
    }
    Ok(Outcome::Exhausted { pruned })
}

struct Expansion<'a> {
    ends: &'a Ends,
    dest: &'a [PathLocation],
    costing: &'a Costing,
    limited: bool,
    /// The label being expanded is escaping a forbidden origin road.
    escaping: bool,
}

/// A move out of a node: the edge, its record, whether the costing allows
/// it, and its end node (`None` when its tile is missing).
struct Move {
    id: GraphId,
    rec: EdgeRec,
    allowed: bool,
    end: Option<NodeRec>,
}

impl Expansion<'_> {
    /// Queues every allowed move from the end of `edge` (label `li`). From an
    /// escaping label, forbidden moves are allowed too and stay escaping.
    fn expand(
        &self,
        g: &mut Graph,
        s: &mut SearchScratch,
        li: u32,
        edge: GraphId,
        cost: f32,
        pruned: &mut bool,
    ) -> Result<(), RouteError> {
        let (costing, escaping) = (self.costing, self.escaping);
        let Some(rec) = g.edge(edge) else {
            return Ok(());
        };
        let Some(node) = g.node(rec.end) else {
            return Ok(());
        };
        let Some(in_bearing) = g.edge_info(edge).and_then(|i| last_bearing(&i)) else {
            return Ok(());
        };
        let outs = g.outgoing(rec.end);
        let uturn = rec.opposing.and_then(|o| outs.get(usize::from(o)).copied());
        let mut moves = Vec::with_capacity(outs.len());
        for (i, &o) in outs.iter().enumerate() {
            if i < 64 && rec.restrictions >> i & 1 == 1 {
                continue;
            }
            let Some(orec) = g.edge(o) else {
                continue;
            };
            let allowed = costing.allowed(&orec);
            if allowed || escaping {
                moves.push(Move {
                    id: o,
                    rec: orec,
                    allowed,
                    end: g.node(orec.end),
                });
            }
        }
        // A move into a missing tile cannot be followed: it does not stop
        // the U-turn (the pack border case).
        let dead_end = moves
            .iter()
            .filter(|m| m.end.is_some())
            .all(|m| Some(m.id) == uturn);
        let near = if self.limited {
            self.ends.to_nearest_end(node.pos)
        } else {
            0.0
        };
        for m in moves {
            let (o, orec) = (m.id, m.rec);
            let is_uturn = Some(o) == uturn;
            if is_uturn && !dead_end {
                continue;
            }
            let Some(out_bearing) = g.edge_info(o).and_then(|i| first_bearing(&i)) else {
                continue;
            };
            let turn = if is_uturn {
                Turn::UTurn
            } else {
                classify_turn(in_bearing, out_bearing)
            };
            let entering_roundabout = orec.roundabout && !rec.roundabout;
            let base =
                cost + costing.transition_cost(turn, node.traffic_signals, entering_roundabout);
            let ec = edge_cost(costing, &orec, !m.allowed);
            let mut is_dest = false;
            for (di, d) in self.dest.iter().enumerate() {
                // Destinations are allowed-only.
                if d.edge == o && m.allowed {
                    is_dest = true;
                    let c = base + frac(d.fraction) * ec + costing.snap_penalty(d.penalty_m);
                    if c.is_finite() {
                        s.push(Entry {
                            prio: c,
                            cost: c,
                            step: Step::Arrive {
                                from: li,
                                dest: di as u32,
                            },
                        })?;
                    }
                }
            }
            if self.limited && !is_dest {
                let radius = match o.level {
                    2 => LEVEL2_RADIUS_M,
                    1 => LEVEL1_RADIUS_M,
                    _ => f64::INFINITY,
                };
                if near > radius {
                    *pruned = true;
                    continue;
                }
            }
            let Some(end) = m.end else {
                continue; // edge into a missing tile
            };
            let new_cost = base + ec;
            if !new_cost.is_finite() {
                continue;
            }
            let prio = new_cost + costing.heuristic(self.ends.to_dest(end.pos) as f32);
            s.relax(o, li, new_cost, 0.0, !m.allowed, prio)?;
        }
        Ok(())
    }
}

/// The search cost of driving `rec`: [`ESCAPE_COST_FACTOR`] times its cost
/// when it is a forbidden edge driven while escaping. Never below the plain
/// cost, so every priority stays a lower bound.
fn edge_cost(costing: &Costing, rec: &EdgeRec, escaping: bool) -> f32 {
    let c = costing.edge_cost(rec);
    if escaping { c * ESCAPE_COST_FACTOR } else { c }
}

/// Clamps a fraction to `0..=1` (NaN becomes 0).
pub(super) fn frac(f: f32) -> f32 {
    if f.is_nan() { 0.0 } else { f.clamp(0.0, 1.0) }
}

pub(super) fn haversine_m(a: LonLat, b: LonLat) -> f64 {
    let (la, lb) = (a.lat.to_radians(), b.lat.to_radians());
    let dlat = lb - la;
    let dlon = (b.lon - a.lon).to_radians();
    let (sa, so) = (libm::sin(dlat / 2.0), libm::sin(dlon / 2.0));
    let h = sa * sa + libm::cos(la) * libm::cos(lb) * so * so;
    2.0 * EARTH_RADIUS_M * libm::asin(libm::sqrt(h.min(1.0)))
}

/// Bearing from `a` to `b` in degrees clockwise from north (local flat
/// approximation, fine for one shape segment).
pub(super) fn bearing(a: LonLat, b: LonLat) -> f32 {
    let k = libm::cos(((a.lat + b.lat) / 2.0).to_radians());
    let (dx, dy) = ((b.lon - a.lon) * k, b.lat - a.lat);
    libm::atan2(dx, dy).to_degrees() as f32
}

pub(crate) fn first_bearing(info: &EdgeInfo) -> Option<f32> {
    let mut it = info.shape();
    let (a, b) = (it.next()?, it.next()?);
    Some(bearing(a, b))
}

pub(super) fn last_bearing(info: &EdgeInfo) -> Option<f32> {
    let mut prev = None;
    let mut last = None;
    for p in info.shape() {
        prev = last;
        last = Some(p);
    }
    Some(bearing(prev?, last?))
}

/// The point at `f` of the edge's length along its shape.
fn point_at(info: &EdgeInfo, f: f32) -> Option<LonLat> {
    let total: f64 = segments(info).map(|(a, b)| haversine_m(a, b)).sum();
    let target = total * f64::from(f);
    let mut acc = 0.0;
    let mut last = None;
    for (a, b) in segments(info) {
        let d = haversine_m(a, b);
        if d > 0.0 && acc + d >= target {
            let t = ((target - acc) / d).clamp(0.0, 1.0);
            return Some(LonLat {
                lon: a.lon + (b.lon - a.lon) * t,
                lat: a.lat + (b.lat - a.lat) * t,
            });
        }
        acc += d;
        last = Some(b);
    }
    last.or_else(|| info.shape().next())
}

pub(super) fn segments<'a>(
    info: &EdgeInfo<'a>,
) -> impl Iterator<Item = (LonLat, LonLat)> + use<'a> {
    let mut prev: Option<LonLat> = None;
    info.shape().filter_map(move |p| {
        let seg = prev.map(|q| (q, p));
        prev = Some(p);
        seg
    })
}

#[cfg(all(test, feature = "test-util"))]
mod tests {
    use super::*;
    use crate::geo::LonLat;
    use crate::routing::RouteOptions;
    use crate::routing::testgraph::{TestGraph, offset};
    use crate::routing::{
        Costing, Graph, GraphId, Oneway, PathLocation, RoadClass, RouteType, RoutingSection,
        RoutingSource, snap, tile_for,
    };
    use alloc::vec;
    use alloc::vec::Vec;

    fn base() -> LonLat {
        LonLat {
            lon: 2.1,
            lat: 48.1,
        }
    }

    fn at(east_m: f64, north_m: f64) -> LonLat {
        offset(base(), east_m, north_m)
    }

    fn near(a: LonLat, b: LonLat) -> bool {
        (a.lon - b.lon).abs() < 1e-6 && (a.lat - b.lat).abs() < 1e-6
    }

    /// The directed edge from `a` to `b` (positions of its end nodes).
    fn directed(g: &mut Graph, a: LonLat, b: LonLat) -> GraphId {
        let mid = LonLat {
            lon: (a.lon + b.lon) / 2.0,
            lat: (a.lat + b.lat) / 2.0,
        };
        let r = snap(g, mid).expect("an edge near the midpoint");
        for c in r.candidates {
            let rec = g.edge(c.edge).expect("edge record");
            if near(g.node(rec.end).expect("end node").pos, b) {
                return c.edge;
            }
        }
        panic!("no directed edge between the two test nodes");
    }

    fn loc(g: &mut Graph, a: LonLat, b: LonLat, fraction: f32) -> PathLocation {
        PathLocation {
            edge: directed(g, a, b),
            fraction,
            penalty_m: 0.0,
        }
    }

    fn has_pair(edges: &[GraphId], a: GraphId, b: GraphId) -> bool {
        edges.windows(2).any(|w| w[0] == a && w[1] == b)
    }

    fn fastest() -> Costing {
        Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL)
    }

    #[test]
    fn grid_fastest_takes_primary() {
        // 5x5 grid, 200 m spacing; the south row is a 90 km/h primary road.
        let mut t = TestGraph::new();
        let mut n = [[0usize; 5]; 5];
        for (x, col) in n.iter_mut().enumerate() {
            for (y, id) in col.iter_mut().enumerate() {
                *id = t.node_at(at(200.0 * x as f64, 200.0 * y as f64));
            }
        }
        for x in 0..5 {
            for y in 0..5 {
                if x + 1 < 5 {
                    if y == 0 {
                        let e = t.way_class(n[x][y], n[x + 1][y], RoadClass::Primary);
                        t.edge_mut(e).speed_kmh = [90, 90];
                    } else {
                        t.way(n[x][y], n[x + 1][y]);
                    }
                }
                if y + 1 < 5 {
                    t.way(n[x][y], n[x][y + 1]);
                }
            }
        }
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        // Start and end 140 m north of the south row, on the west and east sides.
        let origin = snap(&mut g, at(0.0, 140.0)).unwrap().candidates;
        let dest = snap(&mut g, at(800.0, 140.0)).unwrap().candidates;
        let mut s = SearchScratch::new();

        let p = find_path(&mut g, &origin, &dest, &fastest(), &mut s).unwrap();
        let classes: Vec<RoadClass> = p.edges.iter().map(|e| g.edge(*e).unwrap().class).collect();
        assert!(
            classes.contains(&RoadClass::Primary),
            "fastest uses primary"
        );
        assert!(!s.retried());

        let shortest = Costing::new(RouteType::Shortest, RouteOptions::ALLOW_ALL);
        let p = find_path(&mut g, &origin, &dest, &shortest, &mut s).unwrap();
        // North to row 1, four blocks east, south to the end: 920 m.
        assert_eq!(p.edges.len(), 6);
        assert!(
            p.edges
                .iter()
                .all(|e| g.edge(*e).unwrap().class == RoadClass::Residential)
        );
        assert_eq!(
            p.edges[1],
            directed(&mut g, at(0.0, 200.0), at(200.0, 200.0))
        );
        assert!((p.start_fraction - 0.7).abs() < 0.01);
        assert!((p.end_fraction - 0.3).abs() < 0.01);
    }

    #[test]
    fn oneway_forces_detour() {
        let (a, b, c, d) = (
            at(0.0, 0.0),
            at(200.0, 0.0),
            at(200.0, 200.0),
            at(0.0, 200.0),
        );
        let mut t = TestGraph::new();
        let (na, nb, nc, nd) = (t.node_at(a), t.node_at(b), t.node_at(c), t.node_at(d));
        let ab = t.way(na, nb);
        t.edge_mut(ab).oneway = Oneway::Forward;
        t.way(nb, nc);
        t.way(nc, nd);
        t.way(nd, na);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let origin = snap(&mut g, at(140.0, 0.0)).unwrap().candidates;
        let dest = snap(&mut g, at(60.0, 0.0)).unwrap().candidates;
        assert_eq!(origin.len(), 1);
        let mut s = SearchScratch::new();
        let p = find_path(&mut g, &origin, &dest, &fastest(), &mut s).unwrap();
        let e_ab = directed(&mut g, a, b);
        assert_eq!(
            p.edges,
            vec![
                e_ab,
                directed(&mut g, b, c),
                directed(&mut g, c, d),
                directed(&mut g, d, a),
                e_ab
            ]
        );
        assert!((p.start_fraction - 0.7).abs() < 0.01);
        assert!((p.end_fraction - 0.3).abs() < 0.01);
    }

    #[test]
    fn same_edge_ahead_is_partial() {
        let mut t = TestGraph::new();
        let na = t.node_at(at(0.0, 0.0));
        let nb = t.node_at(at(200.0, 0.0));
        let nc = t.node_at(at(400.0, 0.0));
        t.way(na, nb);
        t.way(nb, nc);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let origin = snap(&mut g, at(60.0, 0.0)).unwrap().candidates;
        let dest = snap(&mut g, at(140.0, 0.0)).unwrap().candidates;
        let mut s = SearchScratch::new();
        let p = find_path(&mut g, &origin, &dest, &fastest(), &mut s).unwrap();
        assert_eq!(
            p.edges,
            vec![directed(&mut g, at(0.0, 0.0), at(200.0, 0.0))]
        );
        assert!(p.start_fraction < p.end_fraction);
        assert!((p.start_fraction - 0.3).abs() < 0.01);
        assert!((p.end_fraction - 0.7).abs() < 0.01);
    }

    /// Crossroads at X with dead-end arms N, S, E, W of 200 m.
    fn crossroads(restriction: Option<(bool, char)>) -> Vec<u8> {
        let mut t = TestGraph::new();
        let x = t.node_at(at(0.0, 0.0));
        let n = t.node_at(at(0.0, 200.0));
        let s = t.node_at(at(0.0, -200.0));
        let e = t.node_at(at(200.0, 0.0));
        let w = t.node_at(at(-200.0, 0.0));
        let sx = t.way(s, x);
        let xn = t.way(x, n);
        t.way(x, e);
        let xw = t.way(x, w);
        match restriction {
            Some((only, 'n')) => t.restrict(sx, x, xn, only),
            Some((only, _)) => t.restrict(sx, x, xw, only),
            None => {}
        }
        t.build()
    }

    fn cross_route(bytes: &[u8]) -> (Vec<GraphId>, [GraphId; 4]) {
        let sec = RoutingSection::open(bytes).unwrap();
        let mut g = Graph::new(&sec);
        let (x, n, s, w) = (
            at(0.0, 0.0),
            at(0.0, 200.0),
            at(0.0, -200.0),
            at(-200.0, 0.0),
        );
        let origin = [loc(&mut g, s, x, 0.5)];
        let dest = [loc(&mut g, x, w, 0.5)];
        let mut sc = SearchScratch::new();
        let p = find_path(&mut g, &origin, &dest, &fastest(), &mut sc).unwrap();
        let ids = [
            directed(&mut g, s, x),
            directed(&mut g, x, w),
            directed(&mut g, x, n),
            directed(&mut g, x, s),
        ];
        (p.edges, ids)
    }

    #[test]
    fn obeys_no_left_turn() {
        let (free, [sx, xw, _, _]) = cross_route(&crossroads(None));
        assert_eq!(free, vec![sx, xw]);

        let (p, [sx, xw, _, xs]) = cross_route(&crossroads(Some((false, 'w'))));
        assert!(!has_pair(&p, sx, xw), "no left turn ignored");
        assert!(!has_pair(&p, sx, xs), "U-turn at a through node");
        assert_eq!(p.first(), Some(&sx));
        assert_eq!(p.last(), Some(&xw));
        assert_eq!(p.len(), 4);
    }

    #[test]
    fn obeys_only_straight_on() {
        let (p, [sx, xw, xn, _]) = cross_route(&crossroads(Some((true, 'n'))));
        // Straight on to the north dead end, turn there, then right to the west.
        assert_eq!(p.len(), 4);
        assert_eq!(p[0], sx);
        assert_eq!(p[1], xn);
        assert_eq!(p[3], xw);
    }

    #[test]
    fn no_u_turn_mid_street() {
        // A - B - C with a loop C - D - B: turning back at B needs the loop.
        let (a, b, c, d) = (
            at(0.0, 0.0),
            at(200.0, 0.0),
            at(400.0, 0.0),
            at(300.0, 200.0),
        );
        let mut t = TestGraph::new();
        let (na, nb, nc, nd) = (t.node_at(a), t.node_at(b), t.node_at(c), t.node_at(d));
        t.way(na, nb);
        t.way(nb, nc);
        t.way(nc, nd);
        t.way(nd, nb);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let ab = directed(&mut g, a, b);
        let ba = directed(&mut g, b, a);
        let origin = [loc(&mut g, a, b, 0.5)];
        let dest = [loc(&mut g, b, a, 0.6)];
        let mut s = SearchScratch::new();
        let p = find_path(&mut g, &origin, &dest, &fastest(), &mut s).unwrap();
        assert!(!has_pair(&p.edges, ab, ba), "U-turn at a through node");
        assert_eq!(p.edges.len(), 5);
        assert_eq!(p.edges.first(), Some(&ab));
        assert_eq!(p.edges.last(), Some(&ba));

        // Without the loop, B is a dead end and the U-turn is used.
        let mut t = TestGraph::new();
        let (na, nb) = (t.node_at(a), t.node_at(b));
        t.way(na, nb);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let ab = directed(&mut g, a, b);
        let ba = directed(&mut g, b, a);
        let origin = [PathLocation {
            edge: ab,
            fraction: 0.5,
            penalty_m: 0.0,
        }];
        let dest = [PathLocation {
            edge: ba,
            fraction: 0.6,
            penalty_m: 0.0,
        }];
        let p = find_path(&mut g, &origin, &dest, &fastest(), &mut s).unwrap();
        assert_eq!(p.edges, vec![ab, ba]);
    }

    fn toll_bridge(detour: bool) -> Vec<u8> {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(200.0, 0.0));
        let c = t.node_at(at(400.0, 0.0));
        let f = t.node_at(at(600.0, 0.0));
        t.way(a, b);
        let bc = t.way(b, c);
        t.edge_mut(bc).toll = true;
        t.way(c, f);
        if detour {
            let d = t.node_at(at(200.0, 300.0));
            let e = t.node_at(at(400.0, 300.0));
            t.way(b, d);
            t.way(d, e);
            t.way(e, c);
        }
        t.build()
    }

    fn toll_route(bytes: &[u8], costing: &Costing) -> Result<(usize, bool), RouteError> {
        let sec = RoutingSection::open(bytes).unwrap();
        let mut g = Graph::new(&sec);
        let origin = [loc(&mut g, at(0.0, 0.0), at(200.0, 0.0), 0.5)];
        let dest = [loc(&mut g, at(400.0, 0.0), at(600.0, 0.0), 0.5)];
        let mut s = SearchScratch::new();
        let p = find_path(&mut g, &origin, &dest, costing, &mut s)?;
        let toll = p.edges.iter().any(|e| g.edge(*e).unwrap().toll);
        Ok((p.edges.len(), toll))
    }

    #[test]
    fn no_tolls_avoids_toll_bridge() {
        let no_tolls = Costing::new(
            RouteType::Fastest,
            RouteOptions {
                tolls_allowed: false,
                highways_allowed: true,
            },
        );
        assert_eq!(toll_route(&toll_bridge(true), &fastest()), Ok((3, true)));
        assert_eq!(toll_route(&toll_bridge(true), &no_tolls), Ok((5, false)));
        assert_eq!(
            toll_route(&toll_bridge(false), &no_tolls),
            Err(RouteError::NoRoute)
        );
    }

    /// A straight residential street of `nodes` nodes, 1 km apart; route from
    /// the middle of the first edge to the middle of the last.
    fn street(nodes: usize, s: &mut SearchScratch) -> Result<Path, RouteError> {
        let mut t = TestGraph::new();
        let ids: Vec<usize> = (0..nodes)
            .map(|i| t.node_at(at(1000.0 * i as f64, 0.0)))
            .collect();
        for w in ids.windows(2) {
            t.way(w[0], w[1]);
        }
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let last = (nodes - 1) as f64 * 1000.0;
        let origin = [loc(&mut g, at(0.0, 0.0), at(1000.0, 0.0), 0.5)];
        let dest = [loc(&mut g, at(last - 1000.0, 0.0), at(last, 0.0), 0.5)];
        find_path(&mut g, &origin, &dest, &fastest(), s)
    }

    #[test]
    fn hierarchy_fallback() {
        // Ends 6 km apart: every node is within 5 km of one end, no retry.
        let mut s = SearchScratch::new();
        let p = street(8, &mut s).unwrap();
        assert_eq!(p.edges.len(), 7);
        assert!(!s.retried());
        // Ends 12 km apart: the middle nodes are more than 5 km from both
        // ends, so the limited pass finds nothing and the retry finds it.
        let p = street(14, &mut s).unwrap();
        assert_eq!(p.edges.len(), 13);
        assert!(s.retried(), "limited pass should fail and retry");
    }

    #[test]
    fn label_cap_gives_search_limit() {
        let mut t = TestGraph::new();
        let mut n = [[0usize; 20]; 20];
        for (x, col) in n.iter_mut().enumerate() {
            for (y, id) in col.iter_mut().enumerate() {
                *id = t.node_at(at(100.0 * x as f64, 100.0 * y as f64));
            }
        }
        for x in 0..20 {
            for y in 0..20 {
                if x + 1 < 20 {
                    t.way(n[x][y], n[x + 1][y]);
                }
                if y + 1 < 20 {
                    t.way(n[x][y], n[x][y + 1]);
                }
            }
        }
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let origin = snap(&mut g, at(50.0, 0.0)).unwrap().candidates;
        let dest = snap(&mut g, at(1850.0, 1900.0)).unwrap().candidates;
        let mut small = SearchScratch::with_cap(50);
        assert_eq!(
            find_path(&mut g, &origin, &dest, &fastest(), &mut small),
            Err(RouteError::SearchLimit)
        );
        let mut full = SearchScratch::new();
        assert!(find_path(&mut g, &origin, &dest, &fastest(), &mut full).is_ok());
    }

    fn grid30() -> Vec<u8> {
        let mut t = TestGraph::new();
        let mut n = [[0usize; 30]; 30];
        for (x, col) in n.iter_mut().enumerate() {
            for (y, id) in col.iter_mut().enumerate() {
                *id = t.node_at(at(100.0 * x as f64, 100.0 * y as f64));
            }
        }
        for x in 0..30 {
            for y in 0..30 {
                if x + 1 < 30 {
                    t.way(n[x][y], n[x + 1][y]);
                }
                if y + 1 < 30 {
                    t.way(n[x][y], n[x][y + 1]);
                }
            }
        }
        t.build()
    }

    #[test]
    fn shrink_to_releases_capacity() {
        let bytes = grid30();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let origin = snap(&mut g, at(50.0, 0.0)).unwrap().candidates;
        let dest = snap(&mut g, at(2850.0, 2900.0)).unwrap().candidates;
        let mut s = SearchScratch::new();
        assert!(find_path(&mut g, &origin, &dest, &fastest(), &mut s).is_ok());
        let before = s.label_capacity();
        assert!(before > 16);
        s.shrink_to(16);
        assert!(
            s.label_capacity() < before,
            "{} vs {before}",
            s.label_capacity()
        );
    }

    #[test]
    fn scratch_works_after_shrink() {
        let bytes = grid30();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let origin = snap(&mut g, at(50.0, 0.0)).unwrap().candidates;
        let dest = snap(&mut g, at(2850.0, 2900.0)).unwrap().candidates;
        let mut s = SearchScratch::new();
        let a = find_path(&mut g, &origin, &dest, &fastest(), &mut s).unwrap();
        s.shrink_to(16);
        let b = find_path(&mut g, &origin, &dest, &fastest(), &mut s).unwrap();
        assert_eq!(a.edges, b.edges);
    }

    struct Hide<'a> {
        inner: RoutingSection<'a>,
        tile: u32,
    }

    impl RoutingSource for Hide<'_> {
        fn tile(&self, level: u8, tile: u32) -> Option<&[u8]> {
            if (level, tile) == (2, self.tile) {
                None
            } else {
                self.inner.tile(level, tile)
            }
        }
    }

    #[test]
    fn missing_tile_no_panic() {
        // A level-2 tile line at lon 2.25. The short way runs east of it
        // (A - X - Y - B), the long way west (A - L1 - L2 - B).
        let border = LonLat {
            lon: 2.25,
            lat: 48.1,
        };
        let p = |e: f64, n: f64| offset(border, e, n);
        let east_tile = tile_for(2, p(100.0, 0.0));
        assert_ne!(east_tile, tile_for(2, p(-100.0, 0.0)));
        let build = |west: bool| {
            let mut t = TestGraph::new();
            let s = t.node_at(p(-100.0, -300.0));
            let a = t.node_at(p(-100.0, 0.0));
            let x = t.node_at(p(100.0, 0.0));
            let y = t.node_at(p(100.0, 400.0));
            let b = t.node_at(p(-100.0, 400.0));
            let e = t.node_at(p(-100.0, 700.0));
            t.way(s, a);
            t.way(a, x);
            t.way(x, y);
            t.way(y, b);
            t.way(b, e);
            if west {
                let l1 = t.node_at(p(-900.0, 0.0));
                let l2 = t.node_at(p(-900.0, 400.0));
                t.way(a, l1);
                t.way(l1, l2);
                t.way(l2, b);
            }
            t.build()
        };
        let route = |bytes: &[u8], hide: bool| {
            let sec = RoutingSection::open(bytes).unwrap();
            let src = Hide {
                inner: sec,
                tile: if hide { east_tile } else { u32::MAX },
            };
            let mut g = Graph::new(&src);
            let origin = [loc(&mut g, p(-100.0, -300.0), p(-100.0, 0.0), 0.5)];
            let dest = [loc(&mut g, p(-100.0, 400.0), p(-100.0, 700.0), 0.5)];
            let mut s = SearchScratch::new();
            find_path(&mut g, &origin, &dest, &fastest(), &mut s)
        };
        let both = build(true);
        let full = route(&both, false).unwrap();
        assert_eq!(full.edges.len(), 5);
        assert!(full.edges.iter().any(|e| e.tile == east_tile));
        let hidden = route(&both, true).unwrap();
        assert_eq!(hidden.edges.len(), 5);
        assert!(hidden.edges.iter().all(|e| e.tile != east_tile));
        assert_eq!(route(&build(false), true), Err(RouteError::NoRoute));
    }

    #[test]
    fn uturn_allowed_at_pack_border() {
        // Road A - B - C, C just east of a level-2 tile line, its tile
        // missing (the pack ends there). B -> C cannot be followed, so B is
        // a dead end for the search and the U-turn there must stay possible.
        let border = LonLat {
            lon: 2.25,
            lat: 48.1,
        };
        let p = |e: f64| offset(border, e, 0.0);
        let east_tile = tile_for(2, p(100.0));
        assert_ne!(east_tile, tile_for(2, p(-100.0)));
        let mut t = TestGraph::new();
        let (na, nb, nc) = (
            t.node_at(p(-500.0)),
            t.node_at(p(-100.0)),
            t.node_at(p(100.0)),
        );
        t.way(na, nb);
        t.way(nb, nc);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let src = Hide {
            inner: sec,
            tile: east_tile,
        };
        let mut g = Graph::new(&src);
        let ab = directed(&mut g, p(-500.0), p(-100.0));
        let ba = directed(&mut g, p(-100.0), p(-500.0));
        let origin = [loc(&mut g, p(-500.0), p(-100.0), 0.5)];
        let dest = [loc(&mut g, p(-100.0), p(-500.0), 0.9)];
        let mut s = SearchScratch::new();
        let path = find_path(&mut g, &origin, &dest, &fastest(), &mut s);
        assert_eq!(path.map(|p| p.edges), Ok(vec![ab, ba]));
    }

    #[test]
    fn empty_ends_are_errors() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(200.0, 0.0));
        t.way(a, b);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let c = snap(&mut g, at(100.0, 0.0)).unwrap().candidates;
        let mut s = SearchScratch::new();
        let f = fastest();
        assert_eq!(
            find_path(&mut g, &[], &c, &f, &mut s),
            Err(RouteError::NoRoadNearOrigin)
        );
        assert_eq!(
            find_path(&mut g, &c, &[], &f, &mut s),
            Err(RouteError::NoRoadNearDestination)
        );
    }

    // ---- Corrupt data: patched tiles must never make the search panic. ----

    /// S -> A (oneway), then a short way A - X - B and a long way
    /// A - L1 - L2 - B, then B -> T (oneway).
    fn two_ways() -> Vec<u8> {
        let mut t = TestGraph::new();
        let s = t.node_at(at(0.0, -300.0));
        let a = t.node_at(at(0.0, 0.0));
        let x = t.node_at(at(200.0, 200.0));
        let b = t.node_at(at(0.0, 400.0));
        let e = t.node_at(at(0.0, 700.0));
        let l1 = t.node_at(at(-800.0, 0.0));
        let l2 = t.node_at(at(-800.0, 400.0));
        let sa = t.way(s, a);
        t.edge_mut(sa).oneway = Oneway::Forward;
        t.way(a, x);
        t.way(x, b);
        let bt = t.way(b, e);
        t.edge_mut(bt).oneway = Oneway::Forward;
        t.way(a, l1);
        t.way(l1, l2);
        t.way(l2, b);
        t.build()
    }

    fn u32_le(b: &[u8], o: usize) -> usize {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize
    }

    /// Byte offsets in the section of an edge record and of its info entry.
    fn offsets(bytes: &[u8], id: GraphId) -> (usize, usize) {
        let sec = RoutingSection::open(bytes).unwrap();
        let tile = sec.tile(id.level, id.tile).unwrap();
        let t = tile.as_ptr() as usize - bytes.as_ptr() as usize;
        let (nodes, edges, trans) = (
            u32_le(bytes, t + 8),
            u32_le(bytes, t + 12),
            u32_le(bytes, t + 16),
        );
        let edge = t + 32 + nodes * 20 + id.index as usize * 32;
        let info = t + 32 + nodes * 20 + edges * 32 + trans * 8 + u32_le(bytes, edge + 16);
        (edge, info)
    }

    /// Offset of the u16 shape count in the info entry at `info`.
    fn shape_count_at(bytes: &[u8], info: usize) -> usize {
        let mut p = info;
        p += 1 + usize::from(bytes[p]); // name
        p += 1 + usize::from(bytes[p]); // ref
        p += 1 + 2 * usize::from(bytes[p]); // forward lanes
        p += 1 + 2 * usize::from(bytes[p]); // backward lanes
        p
    }

    struct Ids {
        sa: GraphId,
        ax: GraphId,
        origin: PathLocation,
        dest: PathLocation,
    }

    fn ids(bytes: &[u8]) -> Ids {
        let sec = RoutingSection::open(bytes).unwrap();
        let mut g = Graph::new(&sec);
        Ids {
            sa: directed(&mut g, at(0.0, -300.0), at(0.0, 0.0)),
            ax: directed(&mut g, at(0.0, 0.0), at(200.0, 200.0)),
            origin: loc(&mut g, at(0.0, -300.0), at(0.0, 0.0), 0.5),
            dest: loc(&mut g, at(0.0, 400.0), at(0.0, 700.0), 0.5),
        }
    }

    fn route_on(bytes: &[u8], ids: &Ids) -> Result<Path, RouteError> {
        let sec = RoutingSection::open(bytes).unwrap();
        let mut g = Graph::new(&sec);
        let mut s = SearchScratch::new();
        find_path(&mut g, &[ids.origin], &[ids.dest], &fastest(), &mut s)
    }

    /// Patches `bytes` with `f(bytes, edge offset, info offset)` for `edge`.
    fn patched(edge: GraphId, f: impl Fn(&mut [u8], usize, usize)) -> Vec<u8> {
        let mut bytes = two_ways();
        let (e, i) = offsets(&bytes, edge);
        f(&mut bytes, e, i);
        bytes
    }

    #[test]
    fn corrupt_control_uses_short_way() {
        let bytes = two_ways();
        let ids = ids(&bytes);
        let p = route_on(&bytes, &ids).unwrap();
        assert_eq!(p.edges.len(), 4);
        assert!(p.edges.contains(&ids.ax));
    }

    #[test]
    fn corrupt_length_nan_edge_is_avoided() {
        let ids = ids(&two_ways());
        let bytes = patched(ids.ax, |b, e, _| {
            b[e + 20..e + 24].copy_from_slice(&f32::NAN.to_le_bytes())
        });
        let p = route_on(&bytes, &ids).unwrap();
        assert!(!p.edges.contains(&ids.ax));
        assert_eq!(p.edges.len(), 5, "long way");
    }

    #[test]
    fn corrupt_length_zero_is_harmless() {
        let ids = ids(&two_ways());
        let bytes = patched(ids.ax, |b, e, _| {
            b[e + 20..e + 24].copy_from_slice(&0f32.to_le_bytes())
        });
        let p = route_on(&bytes, &ids).unwrap();
        assert!(p.edges.contains(&ids.ax), "a free edge is still usable");
        // A zero-length origin edge: seed cost 0, still routes.
        let bytes = patched(ids.sa, |b, e, _| {
            b[e + 20..e + 24].copy_from_slice(&0f32.to_le_bytes())
        });
        assert!(route_on(&bytes, &ids).is_ok());
    }

    #[test]
    fn corrupt_opposing_out_of_range() {
        let ids = ids(&two_ways());
        // Below 64 the reader accepts it, but it points past the outgoing list.
        let bytes = patched(ids.ax, |b, e, _| b[e + 24] = 63);
        let p = route_on(&bytes, &ids).unwrap();
        assert!(p.edges.contains(&ids.ax));
        // At 64 and above (but not 0xFF) the reader rejects the edge.
        let bytes = patched(ids.ax, |b, e, _| b[e + 24] = 200);
        let p = route_on(&bytes, &ids).unwrap();
        assert!(!p.edges.contains(&ids.ax));
        // The origin edge pointing its opposing at a real, unrelated edge.
        let bytes = patched(ids.sa, |b, e, _| b[e + 24] = 0);
        assert!(route_on(&bytes, &ids).is_ok());
    }

    #[test]
    fn corrupt_restrictions_all_set() {
        let ids = ids(&two_ways());
        // Every move out of the origin edge is forbidden: nothing reachable.
        let bytes = patched(ids.sa, |b, e, _| {
            b[e + 8..e + 16].copy_from_slice(&u64::MAX.to_le_bytes())
        });
        assert_eq!(route_on(&bytes, &ids), Err(RouteError::NoRoute));
        // On A -> X: X is a through node; every move out of it is forbidden.
        let bytes = patched(ids.ax, |b, e, _| {
            b[e + 8..e + 16].copy_from_slice(&u64::MAX.to_le_bytes())
        });
        let p = route_on(&bytes, &ids).unwrap();
        assert!(!p.edges.contains(&ids.ax));
    }

    #[test]
    fn corrupt_short_shape() {
        let ids = ids(&two_ways());
        for count in [0u16, 1] {
            // A -> X has no first segment: it cannot be entered.
            let bytes = patched(ids.ax, |b, _, i| {
                let p = shape_count_at(b, i);
                b[p..p + 2].copy_from_slice(&count.to_le_bytes());
            });
            let p = route_on(&bytes, &ids).unwrap();
            assert!(!p.edges.contains(&ids.ax));
            // The origin edge has no last segment: it cannot be left.
            let bytes = patched(ids.sa, |b, _, i| {
                let p = shape_count_at(b, i);
                b[p..p + 2].copy_from_slice(&count.to_le_bytes());
            });
            assert_eq!(route_on(&bytes, &ids), Err(RouteError::NoRoute));
        }
    }

    #[test]
    fn corrupt_random_bytes_never_panic() {
        let clean = two_ways();
        let ids = ids(&clean);
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize
        };
        let fractions = [0.0, 0.5, 1.0, -3.0, 7.0, f32::NAN, f32::INFINITY];
        let (mut searched, mut found, mut failed) = (0, 0, 0);
        for round in 0..3000 {
            let mut bytes = clean.clone();
            for _ in 0..1 + next() % 8 {
                let at = next() % bytes.len();
                bytes[at] = next() as u8;
            }
            let Ok(sec) = RoutingSection::open(&bytes) else {
                continue;
            };
            let mut g = Graph::new(&sec);
            let mut o = ids.origin;
            let mut d = ids.dest;
            if round % 4 == 0 {
                o.fraction = fractions[next() % fractions.len()];
                d.fraction = fractions[next() % fractions.len()];
            }
            let mut s = SearchScratch::new();
            for t in [RouteType::Fastest, RouteType::Shortest, RouteType::Simplest] {
                let c = Costing::new(t, RouteOptions::ALLOW_ALL);
                searched += 1;
                match find_path(&mut g, &[o, ids.origin], &[d], &c, &mut s) {
                    Ok(p) => {
                        found += 1;
                        assert!(!p.edges.is_empty());
                        assert!((0.0..=1.0).contains(&p.start_fraction));
                        assert!((0.0..=1.0).contains(&p.end_fraction));
                    }
                    Err(_) => failed += 1,
                }
            }
        }
        // The loop must reach the search often, with both outcomes.
        assert!(searched > 6000 && found > 0 && failed > 0);
    }
}
