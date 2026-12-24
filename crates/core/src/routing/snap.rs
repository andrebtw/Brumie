// SPDX-License-Identifier: GPL-3.0-or-later
//! Snapping a position onto the routing graph.
//!
//! The graph holds car-accessible edges only (the packer filters), so every
//! edge found is a valid candidate; a oneway has no opposing edge. [`snap_origin`] passes
//! over trap edges among the nearest.
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use super::source::Graph;
use super::tile::{GraphId, LEVEL_TILE_DEG, tile_for};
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
}

#[derive(Clone, Debug, PartialEq)]
pub struct SnapResult {
    /// The chosen edge (the nearest one, see [`snap_origin`]) and, for a
    /// two-way road, its opposing edge.
    pub candidates: Vec<PathLocation>,
    pub distance_m: f32,
}

/// How many of the nearest edges `snap` keeps to choose from.
const NEAREST_KEPT: usize = 16;
/// An edge leads out when this many real nodes can be reached after it.
const MIN_REACH_NODES: usize = 50;

struct Best {
    edge: GraphId,
    start: GraphId,
    end: GraphId,
    opposing: Option<u8>,
    fraction: f64,
    dist: f64,
}

/// True when at least [`MIN_REACH_NODES`] real nodes can be reached from
/// `start` (turn restrictions ignored). A node with copies on several levels
/// counts once: `outgoing` already gathers the edges of every copy, and the
/// count is keyed by position. Bounded: stops at that count.
fn leads_out(g: &mut Graph, start: GraphId) -> bool {
    let mut seen: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut stack = alloc::vec![start];
    while let Some(n) = stack.pop() {
        let Some(rec) = g.node(n) else {
            continue;
        };
        if !seen.insert((rec.pos.lon.to_bits(), rec.pos.lat.to_bits())) {
            continue;
        }
        if seen.len() >= MIN_REACH_NODES {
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

/// Snaps `p` to the nearest edge within [`SNAP_RADIUS_M`]. Use it for a
/// destination: a dead-end edge can be arrived at.
///
/// Scans the tile containing `p` at each level, plus its 8 neighbours. Distances use an equirectangular projection around `p`.
pub fn snap(g: &mut Graph, p: LonLat) -> Option<SnapResult> {
    snap_with(g, p, false)
}

/// Like [`snap`], for a route origin: among the nearest edges, one that leads
/// into a trap (a one-way service road into a car park, say) is passed over.
/// Without any other, the nearest edge is used. Only forward reach is
/// checked.
pub fn snap_origin(g: &mut Graph, p: LonLat) -> Option<SnapResult> {
    snap_with(g, p, true)
}

fn snap_with(g: &mut Graph, p: LonLat, skip_traps: bool) -> Option<SnapResult> {
    let k = libm::cos(p.lat.to_radians());
    let mut near: Vec<Best> = Vec::with_capacity(NEAREST_KEPT + 1);
    for level in 0..3u8 {
        scan_neighbourhood(g, level, p, k, &mut near);
    }
    let pick = if skip_traps {
        near.iter().position(|b| leads_out(g, b.end)).unwrap_or(0)
    } else {
        0
    };
    let b = near.into_iter().nth(pick)?;
    let mut candidates = Vec::with_capacity(2);
    candidates.push(PathLocation {
        edge: b.edge,
        fraction: b.fraction as f32,
    });
    if let Some(o) = b.opposing
        && let Some(opp) = g.outgoing(b.end).get(usize::from(o)).copied()
        && g.edge(opp).is_some_and(|r| r.end == b.start)
    {
        candidates.push(PathLocation {
            edge: opp,
            fraction: (1.0 - b.fraction) as f32,
        });
    }
    Some(SnapResult {
        candidates,
        distance_m: b.dist as f32,
    })
}

/// Scans the tile containing `p` at `level` and its 8 neighbours. An edge lives
/// in its start node's tile, so edges next to a tile line can be in either tile.
fn scan_neighbourhood(g: &mut Graph, level: u8, p: LonLat, k: f64, best: &mut Vec<Best>) {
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

fn scan_tile(g: &mut Graph, level: u8, tile: u32, p: LonLat, k: f64, best: &mut Vec<Best>) {
    let Some(view) = g.view(level, tile) else {
        return;
    };
    let local = |q: LonLat| ((q.lon - p.lon) * k * M_PER_DEG, (q.lat - p.lat) * M_PER_DEG);
    for ni in 0..view.node_count() {
        let Some(edges) = view.node_edges(ni) else {
            continue;
        };
        for ei in edges {
            let (Some(rec), Some(info)) = (view.edge(ei), view.edge_info(ei)) else {
                continue;
            };
            // Nearest point on the polyline, and how far along it that is.
            let (mut d_min, mut along_min) = (f64::INFINITY, 0.0);
            let (mut cum, mut prev): (f64, Option<(f64, f64)>) = (0.0, None);
            for q in info.shape() {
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
            if d_min > f64::from(SNAP_RADIUS_M)
                || (best.len() >= NEAREST_KEPT && best.last().is_some_and(|b| b.dist <= d_min))
            {
                continue;
            }
            let at = best.partition_point(|b| b.dist <= d_min);
            best.insert(
                at,
                Best {
                    edge: GraphId {
                        level,
                        tile,
                        index: ei,
                    },
                    start: GraphId {
                        level,
                        tile,
                        index: ni,
                    },
                    end: rec.end,
                    opposing: rec.opposing,
                    fraction: if cum > 1e-9 {
                        (along_min / cum).clamp(0.0, 1.0)
                    } else {
                        0.0
                    },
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
    fn snap_on_empty_graph_is_none() {
        let bytes = TestGraph::new().build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        assert!(snap(&mut g, origin()).is_none());
    }
}
