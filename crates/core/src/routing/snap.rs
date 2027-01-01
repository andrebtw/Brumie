// SPDX-License-Identifier: GPL-3.0-or-later
//! Snapping a position onto the routing graph.
//!
//! The graph holds car-accessible edges only (the packer filters), so every
//! edge found is a valid candidate; a oneway has no opposing edge.
//!
//! [`nearby`] finds the edges near a point once; [`Nearby::origin`] and
//! [`Nearby::destination`] then pick the candidates a route type may use
//! (ruling R14). [`snap`] and [`snap_origin`] pick without a costing.
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use super::costing::Costing;
use super::search::{bearing, haversine_m, segments};
use super::source::Graph;
use super::tile::{EdgeInfo, EdgeRec, GraphId, LEVEL_TILE_DEG, RoadClass, tile_for};
use crate::geo::LonLat;

/// Farthest an edge may be from the probe point, in metres.
pub const SNAP_RADIUS_M: f32 = 500.0;

const M_PER_DEG: f64 = 111_194.93;

/// A position on a directed edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathLocation {
    pub edge: GraphId,
    /// 0 = edge start, 1 = edge end.
    pub fraction: f32,
    /// Destinations only: how much farther this road is from the
    /// destination than the nearest candidate road, in metres. The search
    /// adds [`Costing::snap_penalty`] of it to arriving here. 0 for origins.
    pub penalty_m: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SnapResult {
    /// The chosen edge (the nearest one, see [`snap_origin`]) and, for a
    /// two-way road, its opposing edge.
    pub candidates: Vec<PathLocation>,
    pub distance_m: f32,
}

/// How many of the nearest roads [`nearby`] keeps to choose from. The two
/// edges of a two-way road count once.
const NEAREST_KEPT: usize = 16;
/// An edge leads out when this many real nodes can be reached after it.
const MIN_REACH_NODES: usize = 50;
/// Destination candidates: roads up to this much farther than the nearest
/// allowed one.
pub const DEST_WINDOW_M: f32 = 40.0;
/// Most roads a destination keeps (each gives one or two candidates).
const MAX_DEST_ROADS: usize = 4;
/// [`Nearby::origin_heading`]: edge directions farther than this from the
/// bearing are not candidates.
const HEADING_MAX_DEG: f32 = 90.0;
/// [`Nearby::origin_heading`]: metres of distance one degree of heading
/// difference is worth.
const HEADING_M_PER_DEG: f32 = 0.5;

/// One edge near the probe point.
#[derive(Clone, Copy, Debug)]
struct Near {
    edge: GraphId,
    start: GraphId,
    rec: EdgeRec,
    /// Along the edge's own direction.
    fraction: f64,
    dist: f64,
}

/// The roads nearest a point within [`SNAP_RADIUS_M`], nearest first, at most
/// 16 (a two-way road counts once). Routing picks its candidates from these.
#[derive(Clone, Debug, Default)]
pub struct Nearby {
    near: Vec<Near>,
}

/// True when at least [`MIN_REACH_NODES`] real nodes can be reached from
/// `start` (turn restrictions ignored) without passing through `behind`. A
/// node with copies on several levels counts once: `outgoing` already
/// gathers the edges of every copy, and the count is keyed by position.
/// Bounded: stops at that count.
///
/// With `behind` set to the start of the edge the car is on, this asks
/// whether the road ahead leads out without turning back: a two-way
/// cul-de-sac does not (without `behind`, its U-turn back leads out).
fn leads_out(g: &mut Graph, start: GraphId, behind: Option<GraphId>) -> bool {
    let key = |p: crate::geo::LonLat| (p.lon.to_bits(), p.lat.to_bits());
    let mut seen: BTreeSet<(u64, u64)> = BTreeSet::new();
    if let Some(b) = behind.and_then(|b| g.node(b)) {
        seen.insert(key(b.pos));
    }
    let blocked = seen.len();
    let mut stack = alloc::vec![start];
    while let Some(n) = stack.pop() {
        let Some(rec) = g.node(n) else {
            continue;
        };
        if !seen.insert(key(rec.pos)) {
            continue;
        }
        if seen.len() - blocked >= MIN_REACH_NODES {
            return true;
        }
        for e in g.outgoing(n) {
            if let Some(r) = g.edge(e) {
                stack.push(r.end);
            }
        }
    }
    false
}

/// Snaps `p` to the nearest edge within [`SNAP_RADIUS_M`]. A dead-end edge
/// can be arrived at.
pub fn snap(g: &mut Graph, p: LonLat) -> Option<SnapResult> {
    let n = nearby(g, p);
    let b = n.near.first()?;
    Some(result(g, b))
}

/// Like [`snap`], for a route origin: among the nearest edges, one that leads
/// into a trap (a one-way service road into a car park, say) is passed over.
/// Without any other, the nearest edge is used. Only forward reach is
/// checked.
pub fn snap_origin(g: &mut Graph, p: LonLat) -> Option<SnapResult> {
    let n = nearby(g, p);
    let all: Vec<&Near> = n.near.iter().collect();
    let b = all.get(pick_origin(g, &all))?;
    Some(result(g, b))
}

fn result(g: &mut Graph, b: &Near) -> SnapResult {
    let mut candidates = Vec::with_capacity(2);
    push_with_opposing(g, b, None, 0.0, &mut candidates);
    SnapResult {
        candidates,
        distance_m: b.dist as f32,
    }
}

/// The first of `near` (nearest first) whose edge leads out, else 0.
fn pick_origin(g: &mut Graph, near: &[&Near]) -> usize {
    near.iter()
        .position(|b| leads_out(g, b.rec.end, None))
        .unwrap_or(0)
}

/// Pushes `b` and, for a two-way road, its opposing edge (if `costing` allows
/// it), both with `penalty_m`.
fn push_with_opposing(
    g: &mut Graph,
    b: &Near,
    costing: Option<&Costing>,
    penalty_m: f32,
    out: &mut Vec<PathLocation>,
) {
    out.push(PathLocation {
        edge: b.edge,
        fraction: b.fraction as f32,
        penalty_m,
    });
    if let Some(o) = b.rec.opposing
        && let Some(opp) = g.outgoing(b.rec.end).get(usize::from(o)).copied()
        && g.edge(opp)
            .is_some_and(|r| r.end == b.start && costing.is_none_or(|c| c.allowed(&r)))
    {
        out.push(PathLocation {
            edge: opp,
            fraction: (1.0 - b.fraction) as f32,
            penalty_m,
        });
    }
}

/// One direction of a nearby road: [`Nearby::origin_heading`].
#[derive(Clone, Copy)]
struct Dir {
    edge: GraphId,
    start: GraphId,
    rec: EdgeRec,
    /// Along this direction.
    fraction: f64,
}

impl Dir {
    fn forward(b: &Near) -> Dir {
        Dir {
            edge: b.edge,
            start: b.start,
            rec: b.rec,
            fraction: b.fraction,
        }
    }
}

/// The opposing direction of `b`, when the road is two-way.
fn opposing_dir(g: &mut Graph, b: &Near) -> Option<Dir> {
    let o = b.rec.opposing?;
    let edge = g.outgoing(b.rec.end).get(usize::from(o)).copied()?;
    let rec = g.edge(edge).filter(|r| r.end == b.start)?;
    Some(Dir {
        edge,
        start: b.rec.end,
        rec,
        fraction: 1.0 - b.fraction,
    })
}

/// Bearing (degrees clockwise from north) of the shape segment holding
/// `fraction` of the edge's length, in the edge's direction. The opposing
/// direction is this plus 180°. `None` without a segment of non-zero length.
fn bearing_at(info: &EdgeInfo, fraction: f64) -> Option<f32> {
    let total: f64 = segments(info).map(|(a, b)| haversine_m(a, b)).sum();
    let target = total * fraction.clamp(0.0, 1.0);
    let (mut acc, mut last) = (0.0, None);
    for (a, b) in segments(info) {
        let d = haversine_m(a, b);
        if d > 0.0 {
            last = Some(bearing(a, b));
            if acc + d >= target {
                break;
            }
        }
        acc += d;
    }
    last
}

/// The angle between two bearings, 0 to 180 degrees (NaN if either is).
fn angle_between(a: f32, b: f32) -> f32 {
    let d = libm::fabsf(libm::fmodf(a - b, 360.0));
    if d > 180.0 { 360.0 - d } else { d }
}

impl Nearby {
    /// No edge within [`SNAP_RADIUS_M`].
    pub fn is_empty(&self) -> bool {
        self.near.is_empty()
    }

    /// Origin candidates for `costing`: the nearest edge it allows that leads
    /// out (see [`snap_origin`]), or the nearest it allows, with its opposing
    /// edge. When the nearest it allows is passed over as a trap, it comes
    /// too, last: a trip that ends in the trap need not drive around to get
    /// there, and no other trip can use it.
    ///
    /// When `costing` forbids the nearest edge (the car is on a toll road
    /// with tolls off, say), only roads within [`DEST_WINDOW_M`] of it may
    /// stand in: a road farther away is not where the car is. Without one,
    /// the nearest road itself is the origin, both directions: the search
    /// escapes it to its first allowed exit (ruling R9, reversed in Plan
    /// 4.2; see [`find_path`](super::search::find_path)). Empty only when
    /// there is no road nearby.
    pub fn origin(&self, g: &mut Graph, costing: &Costing) -> Vec<PathLocation> {
        let Some(nearest) = self.near.first() else {
            return Vec::new();
        };
        let limit = if costing.allowed(&nearest.rec) {
            f64::INFINITY
        } else {
            nearest.dist + f64::from(DEST_WINDOW_M)
        };
        let allowed: Vec<&Near> = self
            .near
            .iter()
            .take_while(|b| b.dist <= limit)
            .filter(|b| costing.allowed(&b.rec))
            .collect();
        let mut out = Vec::with_capacity(4);
        let picked = pick_origin(g, &allowed);
        match allowed.get(picked) {
            Some(b) => push_with_opposing(g, b, Some(costing), 0.0, &mut out),
            None => push_with_opposing(g, nearest, None, 0.0, &mut out),
        }
        if picked > 0
            && let Some(trap) = allowed.first()
        {
            push_with_opposing(g, trap, Some(costing), 0.0, &mut out);
        }
        out
    }

    /// Origin candidates preferring the direction of travel `bearing_deg`
    /// (degrees clockwise from north), for a reroute.
    ///
    /// Among the roads within [`DEST_WINDOW_M`] of the nearest usable one
    /// (one `costing` allows; or, when none is within [`DEST_WINDOW_M`] of
    /// the nearest road, the forbidden roads there, to escape as in
    /// [`Self::origin`]), takes the edge direction with the lowest
    /// `distance_m + 0.5 × angle_deg` among those within 90° of the bearing.
    /// It comes alone (no U-turn start), unless the road ahead does not lead
    /// out without turning back (a cul-de-sac): then its opposing edge too.
    /// No direction within 90° (or a bearing that is not a number): same as
    /// [`Self::origin`].
    pub fn origin_heading(
        &self,
        g: &mut Graph,
        costing: &Costing,
        bearing_deg: f32,
    ) -> Vec<PathLocation> {
        let Some(nearest) = self.near.first() else {
            return Vec::new();
        };
        let window = f64::from(DEST_WINDOW_M);
        let first_allowed = self
            .near
            .iter()
            .take_while(|b| b.dist <= nearest.dist + window)
            .find(|b| costing.allowed(&b.rec));
        // Usable roads, and whether the search escapes from them.
        let (base, escape) = match first_allowed {
            Some(b) => (b.dist, false),
            None => (nearest.dist, true),
        };
        let usable = self
            .near
            .iter()
            .take_while(|b| b.dist <= base + window)
            .filter(|b| escape || costing.allowed(&b.rec));
        let mut best: Option<(f32, Dir)> = None;
        for b in usable {
            let Some(fwd) = g.edge_info(b.edge).and_then(|i| bearing_at(&i, b.fraction)) else {
                continue;
            };
            let opp = opposing_dir(g, b).filter(|d| escape || costing.allowed(&d.rec));
            for (d, bear) in [(Some(Dir::forward(b)), fwd), (opp, fwd + 180.0)] {
                let Some(d) = d else {
                    continue;
                };
                let angle = angle_between(bear, bearing_deg);
                if angle.is_nan() || angle > HEADING_MAX_DEG {
                    continue;
                }
                let score = b.dist as f32 + HEADING_M_PER_DEG * angle;
                if best.as_ref().is_none_or(|(s, _)| score < *s) {
                    best = Some((score, d));
                }
            }
        }
        let Some((_, d)) = best else {
            return self.origin(g, costing);
        };
        let mut out = Vec::with_capacity(2);
        out.push(PathLocation {
            edge: d.edge,
            fraction: d.fraction as f32,
            penalty_m: 0.0,
        });
        if !leads_out(g, d.rec.end, Some(d.start))
            && let Some(o) = d.rec.opposing
            && let Some(opp) = g.outgoing(d.rec.end).get(usize::from(o)).copied()
            && g.edge(opp)
                .is_some_and(|r| r.end == d.start && (escape || costing.allowed(&r)))
        {
            out.push(PathLocation {
                edge: opp,
                fraction: (1.0 - d.fraction) as f32,
                penalty_m: 0.0,
            });
        }
        out
    }

    /// Destination candidates for `costing`: the roads it allows within
    /// [`DEST_WINDOW_M`] of the nearest one it allows, both directions, at
    /// most four roads. Motorways and links are dropped when another road
    /// is among them, so a house near a motorway is reached by its street.
    /// Each candidate carries its distance beyond the nearest kept road as
    /// `penalty_m`, so the search arrives on a farther road only when that
    /// saves more than [`Costing::snap_penalty`] of the difference (an edge
    /// that can be left but not entered, say), not merely because the route
    /// already drives along it. Empty when it allows none of the nearby
    /// edges.
    pub fn destination(&self, g: &mut Graph, costing: &Costing) -> Vec<PathLocation> {
        let mut allowed = self.near.iter().filter(|b| costing.allowed(&b.rec));
        let Some(first) = allowed.next() else {
            return Vec::new();
        };
        let limit = first.dist + f64::from(DEST_WINDOW_M);
        let mut window: Vec<&Near> = core::iter::once(first)
            .chain(allowed.take_while(|b| b.dist <= limit))
            .collect();
        let minor = |b: &&Near| b.rec.class != RoadClass::Motorway && !b.rec.link;
        if window.iter().any(minor) {
            window.retain(minor);
        }
        let base = window.first().map_or(0.0, |b| b.dist);
        let mut out = Vec::with_capacity(2 * MAX_DEST_ROADS);
        for b in window.into_iter().take(MAX_DEST_ROADS) {
            let penalty_m = (b.dist - base).max(0.0) as f32;
            push_with_opposing(g, b, Some(costing), penalty_m, &mut out);
        }
        out
    }
}

/// The roads nearest `p`: see [`Nearby`].
///
/// Scans the tile containing `p` at each level, plus its 8 neighbours.
/// Distances use an equirectangular projection around `p`.
pub fn nearby(g: &mut Graph, p: LonLat) -> Nearby {
    let k = libm::cos(p.lat.to_radians());
    let mut near: Vec<Near> = Vec::with_capacity(NEAREST_KEPT + 1);
    for level in 0..3u8 {
        scan_neighbourhood(g, level, p, k, &mut near);
    }
    Nearby { near }
}

/// Scans the tile containing `p` at `level` and its 8 neighbours. An edge lives
/// in its start node's tile, so edges next to a tile line can be in either tile.
fn scan_neighbourhood(g: &mut Graph, level: u8, p: LonLat, k: f64, best: &mut Vec<Near>) {
    let deg = LEVEL_TILE_DEG[usize::from(level)];
    let cols = libm::round(360.0 / deg) as i64;
    let rows = libm::round(180.0 / deg) as i64;
    let centre = i64::from(tile_for(level, p));
    let (row, col) = (centre / cols, centre % cols);
    for dr in -1..=1 {
        for dc in -1..=1 {
            let (r, c) = (row + dr, col + dc);
            if (0..rows).contains(&r) && (0..cols).contains(&c) {
                scan_tile(g, level, (r * cols + c) as u32, p, k, best);
            }
        }
    }
}

/// Lower bound of the distance from `p` to any point of an edge whose start
/// is `d_start` (haversine) from `p` and whose length is `length_m` (the
/// haversine length of its shape): every shape point is within `length_m` of
/// the start along the shape, so the triangle inequality bounds it exactly.
/// The 1 m of slack covers the equirectangular distances `scan_tile`
/// compares it with (they differ from haversine by centimetres within
/// [`SNAP_RADIUS_M`]). A corrupt length (NaN, negative) gives 0: the edge is
/// never skipped.
fn lower_bound(d_start: f64, length_m: f32) -> f64 {
    let len = f64::from(length_m);
    if len >= 0.0 {
        (d_start - len - 1.0).max(0.0)
    } else {
        0.0
    }
}

fn scan_tile(g: &mut Graph, level: u8, tile: u32, p: LonLat, k: f64, best: &mut Vec<Near>) {
    let Some(view) = g.view(level, tile) else {
        return;
    };
    let local = |q: LonLat| ((q.lon - p.lon) * k * M_PER_DEG, (q.lat - p.lat) * M_PER_DEG);
    for ni in 0..view.node_count() {
        let (Some(node), Some(edges)) = (view.node(ni), view.node_edges(ni)) else {
            continue;
        };
        // The latitude gap alone is a lower bound of the haversine distance
        // (M_PER_DEG is just below the haversine radius per degree), so most
        // far nodes are passed over without computing the haversine.
        let lat_gap = libm::fabs(node.pos.lat - p.lat) * M_PER_DEG;
        let mut d_start: Option<f64> = None;
        for ei in edges {
            let Some(rec) = view.edge(ei) else {
                continue;
            };
            // Skip without decoding the shape when no point can be close
            // enough (Important 2 of the final review).
            let worst = if best.len() >= NEAREST_KEPT {
                best.last().map_or(f64::INFINITY, |b| b.dist)
            } else {
                f64::INFINITY
            };
            let limit = f64::from(SNAP_RADIUS_M).min(worst);
            if lower_bound(lat_gap, rec.length_m) > limit {
                continue;
            }
            let d = *d_start.get_or_insert_with(|| haversine_m(p, node.pos));
            if lower_bound(d, rec.length_m) > limit {
                continue;
            }
            let Some(shape) = view.edge_shape(ei) else {
                continue;
            };
            // Nearest point on the polyline in stored order, how far along it
            // that is, and how many points came out (all of them, or the
            // shape is malformed).
            let (mut d_min, mut along_min) = (f64::INFINITY, 0.0);
            let (mut cum, mut prev): (f64, Option<(f64, f64)>) = (0.0, None);
            let mut count = 0usize;
            for q in shape.points() {
                count += 1;
                let cur = local(q);
                match prev {
                    None => {
                        let d = libm::hypot(cur.0, cur.1);
                        if d < d_min {
                            (d_min, along_min) = (d, 0.0);
                        }
                    }
                    Some(pv) => {
                        let (sx, sy) = (cur.0 - pv.0, cur.1 - pv.1);
                        let len2 = sx * sx + sy * sy;
                        let t = if len2 > 0.0 {
                            ((-pv.0 * sx - pv.1 * sy) / len2).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let d = libm::hypot(pv.0 + t * sx, pv.1 + t * sy);
                        let seg = libm::sqrt(len2);
                        if d < d_min {
                            (d_min, along_min) = (d, cum + t * seg);
                        }
                        cum += seg;
                    }
                }
                prev = Some(cur);
            }
            if count != usize::from(shape.count) || d_min > limit {
                continue;
            }
            if best.len() >= NEAREST_KEPT && worst <= d_min {
                continue;
            }
            let start = GraphId {
                level,
                tile,
                index: ni,
            };
            // The other edge of a two-way road found already: keep one.
            if rec.opposing.is_some()
                && best.iter().any(|b| {
                    b.start == rec.end && b.rec.end == start && libm::fabs(b.dist - d_min) < 0.01
                })
            {
                continue;
            }
            let stored = if cum > 1e-9 {
                (along_min / cum).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let at = best.partition_point(|b| b.dist <= d_min);
            best.insert(
                at,
                Near {
                    edge: GraphId {
                        level,
                        tile,
                        index: ei,
                    },
                    start,
                    rec,
                    fraction: if shape.reversed { 1.0 - stored } else { stored },
                    dist: d_min,
                },
            );
            best.truncate(NEAREST_KEPT);
        }
    }
}

#[cfg(all(test, feature = "test-util"))]
mod tests {
    use super::*;
    use crate::geo::LonLat;
    use crate::routing::testgraph::{TestGraph, offset};
    use crate::routing::{Graph, Oneway, RoadClass, RoutingSection};

    fn origin() -> LonLat {
        LonLat {
            lon: 2.1,
            lat: 48.1,
        }
    }

    #[test]
    fn snap_mid_edge() {
        let a = origin();
        let b = offset(a, 200.0, 0.0);
        let mut t = TestGraph::new();
        let na = t.node(a.lon, a.lat);
        let nb = t.node(b.lon, b.lat);
        t.way(na, nb);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let p = offset(a, 100.0, 10.0);
        let r = snap(&mut g, p).unwrap();
        assert_eq!(r.candidates.len(), 2);
        assert!((r.distance_m - 10.0).abs() < 0.5, "distance off");
        for c in &r.candidates {
            assert!((c.fraction - 0.5).abs() < 0.01, "fraction off");
        }
        let (e0, e1) = (r.candidates[0].edge, r.candidates[1].edge);
        assert_ne!(e0, e1);
        // The second candidate is the opposing edge: it ends where the first starts.
        let r0 = g.edge(e0).unwrap();
        let r1 = g.edge(e1).unwrap();
        assert_eq!(r0.opposing, Some(0));
        assert_eq!(r1.opposing, Some(0));
        assert_ne!(r0.end, r1.end);
    }

    #[test]
    fn snap_fraction_follows_edge_direction() {
        let a = origin();
        let b = offset(a, 200.0, 0.0);
        let mut t = TestGraph::new();
        let na = t.node(a.lon, a.lat);
        let nb = t.node(b.lon, b.lat);
        t.way(na, nb);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r = snap(&mut g, offset(a, 50.0, 0.0)).unwrap();
        // One candidate runs a -> b (fraction 0.25), the other b -> a (0.75).
        let mut f: alloc::vec::Vec<f32> = r.candidates.iter().map(|c| c.fraction).collect();
        f.sort_by(|x, y| x.total_cmp(y));
        assert!((f[0] - 0.25).abs() < 0.01 && (f[1] - 0.75).abs() < 0.01);
    }

    #[test]
    fn snap_oneway_gives_one_candidate() {
        let a = origin();
        let b = offset(a, 200.0, 0.0);
        let mut t = TestGraph::new();
        let na = t.node(a.lon, a.lat);
        let nb = t.node(b.lon, b.lat);
        let e = t.way(na, nb);
        t.edge_mut(e).oneway = Oneway::Forward;
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r = snap(&mut g, offset(a, 100.0, 10.0)).unwrap();
        assert_eq!(r.candidates.len(), 1);
        assert!((r.candidates[0].fraction - 0.5).abs() < 0.01);
    }

    #[test]
    fn snap_backward_oneway_gives_one_candidate() {
        let a = origin();
        let b = offset(a, 200.0, 0.0);
        let mut t = TestGraph::new();
        let na = t.node(a.lon, a.lat);
        let nb = t.node(b.lon, b.lat);
        let e = t.way(na, nb);
        t.edge_mut(e).oneway = Oneway::Backward;
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r = snap(&mut g, offset(a, 50.0, 10.0)).unwrap();
        assert_eq!(r.candidates.len(), 1);
        // The edge runs b -> a, so a point 50 m from a is 75% along.
        assert!((r.candidates[0].fraction - 0.75).abs() < 0.01);
    }

    #[test]
    fn snap_too_far_is_none() {
        let a = origin();
        let b = offset(a, 200.0, 0.0);
        let mut t = TestGraph::new();
        let na = t.node(a.lon, a.lat);
        let nb = t.node(b.lon, b.lat);
        t.way(na, nb);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        assert!(snap(&mut g, offset(a, 100.0, 600.0)).is_none());
        assert!(snap(&mut g, offset(a, 100.0, 450.0)).is_some());
    }

    #[test]
    fn snap_prefers_nearest_across_levels() {
        let a = origin();
        let mut t = TestGraph::new();
        // Motorway 50 m north of the probe, residential street 20 m south.
        let m0 = t.node_at(offset(a, -300.0, 50.0));
        let m1 = t.node_at(offset(a, 300.0, 50.0));
        let r0 = t.node_at(offset(a, -300.0, -20.0));
        let r1 = t.node_at(offset(a, 300.0, -20.0));
        t.way_class(m0, m1, RoadClass::Motorway);
        let res = t.way(r0, r1);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r = snap(&mut g, a).unwrap();
        assert!((r.distance_m - 20.0).abs() < 0.5, "distance off");
        let _ = res;
        let rec = g.edge(r.candidates[0].edge).unwrap();
        assert_eq!(rec.class, RoadClass::Residential);
        assert_eq!(r.candidates[0].edge.level, 2);
    }

    #[test]
    fn snap_finds_edges_in_neighbouring_tile() {
        // Probe just west of a level-2 tile border, edge just east of it.
        let border = LonLat {
            lon: 2.25,
            lat: 48.1,
        };
        let mut t = TestGraph::new();
        let n0 = t.node_at(offset(border, 30.0, -100.0));
        let n1 = t.node_at(offset(border, 30.0, 100.0));
        t.way(n0, n1);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r = snap(&mut g, offset(border, -10.0, 0.0)).unwrap();
        assert!((r.distance_m - 40.0).abs() < 1.0, "distance off");
    }

    #[test]
    fn snap_finds_long_edges_starting_in_neighbouring_tile() {
        // Level 1 tiles are 1 degree wide, level 0 tiles 4 degrees: put the
        // edge's start nodes just east of the tile line and p just west of it.
        for (class, lon) in [(RoadClass::Secondary, 3.0), (RoadClass::Motorway, 4.0)] {
            let border = LonLat { lon, lat: 48.1 };
            let mut t = TestGraph::new();
            let n0 = t.node_at(offset(border, 30.0, -100.0));
            let n1 = t.node_at(offset(border, 30.0, 100.0));
            t.way_class(n0, n1, class);
            let bytes = t.build();
            let sec = RoutingSection::open(&bytes).unwrap();
            let mut g = Graph::new(&sec);
            let probe = offset(border, -10.0, 0.0);
            assert_ne!(
                crate::routing::tile_for(class.level(), probe),
                crate::routing::tile_for(class.level(), offset(border, 30.0, 0.0))
            );
            let r = snap(&mut g, probe).expect("edge in neighbouring tile");
            assert!((r.distance_m - 40.0).abs() < 1.0, "distance off");
            assert_eq!(r.candidates[0].edge.level, class.level());
        }
    }

    #[test]
    fn snap_skips_a_trap_when_a_real_road_is_near() {
        let a = origin();
        let mut t = TestGraph::new();
        // A long street of 60 edges, 40 m south of the probe.
        let mut prev = t.node_at(offset(a, -300.0, -40.0));
        for i in 1..=60 {
            let n = t.node_at(offset(a, -300.0 + 10.0 * f64::from(i), -40.0));
            t.way(prev, n);
            prev = n;
        }
        // A one-way stub 5 m north of the probe: it ends in a dead end.
        let s0 = t.node_at(offset(a, -20.0, 5.0));
        let s1 = t.node_at(offset(a, 20.0, 5.0));
        let stub = t.way(s0, s1);
        t.edge_mut(stub).oneway = Oneway::Forward;
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r = snap_origin(&mut g, a).unwrap();
        assert!((r.distance_m - 40.0).abs() < 1.0, "took the trap");
    }

    /// A long street 40 m south and a one-way dead-end stub 5 m north.
    fn street_and_stub() -> alloc::vec::Vec<u8> {
        let a = origin();
        let mut t = TestGraph::new();
        let mut prev = t.node_at(offset(a, -300.0, -40.0));
        for i in 1..=60 {
            let n = t.node_at(offset(a, -300.0 + 10.0 * f64::from(i), -40.0));
            t.way(prev, n);
            prev = n;
        }
        let s0 = t.node_at(offset(a, -20.0, 5.0));
        let s1 = t.node_at(offset(a, 20.0, 5.0));
        let stub = t.way(s0, s1);
        t.edge_mut(stub).oneway = Oneway::Forward;
        t.build()
    }

    #[test]
    fn origin_skips_a_trap_but_destination_does_not() {
        let bytes = street_and_stub();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let o = snap_origin(&mut g, origin()).unwrap();
        assert!((o.distance_m - 40.0).abs() < 1.0, "origin took the trap");
        let d = snap(&mut g, origin()).unwrap();
        assert!((d.distance_m - 5.0).abs() < 0.5, "destination moved away");
    }

    #[test]
    fn snap_keeps_the_nearest_when_everything_is_small() {
        let a = origin();
        let mut t = TestGraph::new();
        let s0 = t.node_at(offset(a, -20.0, 5.0));
        let s1 = t.node_at(offset(a, 20.0, 5.0));
        let stub = t.way(s0, s1);
        t.edge_mut(stub).oneway = Oneway::Forward;
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r = snap_origin(&mut g, a).unwrap();
        assert!((r.distance_m - 5.0).abs() < 0.5);
    }

    #[test]
    fn prefilter_keeps_a_long_edge_that_passes_close() {
        // Both ends 2 km away; the shape bends to pass 10 m from the probe.
        let a = origin();
        let mut t = TestGraph::new();
        let n0 = t.node_at(offset(a, -2000.0, 0.0));
        let n1 = t.node_at(offset(a, 0.0, 2000.0));
        let e = t.way(n0, n1);
        t.edge_mut(e).shape = alloc::vec![offset(a, 0.0, 10.0)];
        // Sixteen short streets 100-250 m away fill the kept list first.
        for i in 0..16 {
            let y = -100.0 - 10.0 * f64::from(i);
            let s0 = t.node_at(offset(a, -20.0, y));
            let s1 = t.node_at(offset(a, 20.0, y));
            t.way(s0, s1);
        }
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r = snap(&mut g, a).unwrap();
        assert!((r.distance_m - 10.0).abs() < 0.5, "distance off");
        assert_eq!(r.candidates.len(), 2);
    }

    #[test]
    fn nearby_counts_a_two_way_road_once() {
        let a = origin();
        let mut t = TestGraph::new();
        for i in 0..20 {
            let y = 10.0 * f64::from(i + 1);
            let s0 = t.node_at(offset(a, -20.0, y));
            let s1 = t.node_at(offset(a, 20.0, y));
            t.way(s0, s1);
        }
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let n = nearby(&mut g, a);
        assert_eq!(n.near.len(), NEAREST_KEPT);
        // Nearest first, one entry per road: 10 m, 20 m, ...
        for (i, b) in n.near.iter().enumerate() {
            assert!((b.dist - 10.0 * (i as f64 + 1.0)).abs() < 0.5, "entry {i}");
        }
    }

    #[test]
    fn latitude_gap_never_exceeds_haversine() {
        let a = origin();
        for (dx, dy) in [
            (0.0, 1000.0),
            (5000.0, 300.0),
            (-80_000.0, 20_000.0),
            (0.0, -3.0),
        ] {
            let b = offset(a, dx, dy);
            let gap = libm::fabs(b.lat - a.lat) * M_PER_DEG;
            assert!(gap <= haversine_m(a, b), "({dx}, {dy})");
        }
    }

    #[test]
    fn lower_bound_with_odd_lengths() {
        assert_eq!(lower_bound(1000.0, 0.0), 999.0);
        assert_eq!(lower_bound(1000.0, 400.0), 599.0);
        assert_eq!(lower_bound(100.0, 400.0), 0.0);
        // A corrupt length never skips an edge.
        for bad in [f32::NAN, -1.0, f32::NEG_INFINITY] {
            assert_eq!(lower_bound(1000.0, bad), 0.0, "{bad}");
        }
        assert_eq!(lower_bound(1000.0, f32::INFINITY), 0.0);
    }

    #[test]
    fn snap_on_empty_graph_is_none() {
        let bytes = TestGraph::new().build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        assert!(snap(&mut g, origin()).is_none());
    }
}
