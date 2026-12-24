// SPDX-License-Identifier: GPL-3.0-or-later
//! Lays out routing tiles from an undirected road graph.
//!
//! This is the only code that decides tile layout; the packer feeds it nodes,
//! edges and restrictions. See the [`crate::routing`] module docs for the
//! outgoing-edge numbering that `opposing` and restriction bits use.
//!
//! Layout rules:
//! * Each edge goes on the level of its road class, in the tile of its start
//!   node (`tile_for(level, start position)`).
//! * A node gets one copy per level that any incident edge uses, in the tile
//!   `tile_for(level, position)`; copies in a tile are ordered by node index.
//!   Every copy has a transition to each of the other copies.
//! * A node's outgoing edges are ordered by level, then by input edge order.
//!   At most 64 per node across all copies.
//! * `BuildEdge::shape` holds the intermediate points only; the node
//!   positions are added at both ends.
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::tile::{
    EdgeRec, GraphId, MAX_LANES, MAX_NODE_EDGES, MAX_NODE_TRANSITIONS, MAX_RECORDS, MAX_SHAPE,
    MAX_TEXT, MAX_TILE_BYTES, MAX_TILES, NodeRec, RoadClass, tile_for,
};
use super::write::{TileBuilder, write_section};
use crate::geo::LonLat;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Oneway {
    Both,
    /// Only from `from` to `to`.
    Forward,
    /// Only from `to` to `from`.
    Backward,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuildNode {
    pub pos: LonLat,
    pub traffic_signals: bool,
}

/// An undirected road segment between two graph nodes. Per-direction arrays
/// are indexed 0 = forward (`from` to `to`), 1 = backward.
#[derive(Clone, Debug)]
pub struct BuildEdge {
    pub from: usize,
    pub to: usize,
    pub class: RoadClass,
    pub link: bool,
    pub oneway: Oneway,
    pub toll: bool,
    pub roundabout: bool,
    pub speed_kmh: [u8; 2],
    /// 0 = unknown.
    pub speed_limit_kmh: [u8; 2],
    pub name: String,
    pub road_ref: String,
    /// Intermediate points from `from` to `to`, without the end nodes.
    pub shape: Vec<LonLat>,
    /// Lane direction bits per direction (see `LaneDir`).
    pub lanes: [Vec<u16>; 2],
}

impl BuildEdge {
    /// Two-way, 30 km/h, no name, straight line.
    pub fn new(from: usize, to: usize, class: RoadClass) -> Self {
        BuildEdge {
            from,
            to,
            class,
            link: false,
            oneway: Oneway::Both,
            toll: false,
            roundabout: false,
            speed_kmh: [30, 30],
            speed_limit_kmh: [0, 0],
            name: String::new(),
            road_ref: String::new(),
            shape: Vec::new(),
            lanes: [Vec::new(), Vec::new()],
        }
    }
}

/// A turn restriction. `only = false` forbids going from `from_edge` onto
/// `to_edge` at `via_node`; `only = true` forbids every other way out.
#[derive(Clone, Copy, Debug)]
pub struct BuildRestriction {
    pub from_edge: usize,
    pub via_node: usize,
    pub to_edge: usize,
    pub only: bool,
}

#[derive(Default)]
pub struct GraphBuilder {
    pub nodes: Vec<BuildNode>,
    pub edges: Vec<BuildEdge>,
    pub restrictions: Vec<BuildRestriction>,
}

fn check_pos(p: LonLat) -> Result<(), String> {
    if p.lon.is_finite() && p.lat.is_finite() && p.lon.abs() <= 180.0 && p.lat.abs() <= 90.0 {
        Ok(())
    } else {
        Err(String::from("position out of range"))
    }
}

fn make_id(level: u8, tile: u32, index: usize) -> Result<GraphId, String> {
    let id = GraphId {
        level,
        tile,
        index: u32::try_from(index).map_err(|_| String::from("index out of range"))?,
    };
    if level > 2 || index >= MAX_RECORDS || GraphId::from_u64(id.to_u64()) != Some(id) {
        return Err(String::from("graph id out of range"));
    }
    Ok(id)
}

fn haversine_m(a: LonLat, b: LonLat) -> f64 {
    let (la, lb) = (a.lat.to_radians(), b.lat.to_radians());
    let dlat = lb - la;
    let dlon = (b.lon - a.lon).to_radians();
    let (sa, so) = (libm::sin(dlat / 2.0), libm::sin(dlon / 2.0));
    let h = sa * sa + libm::cos(la) * libm::cos(lb) * so * so;
    2.0 * 6_371_008.8 * libm::asin(libm::sqrt(h.min(1.0)))
}

/// Does the edge have a directed edge in direction `d` (0 forward, 1 backward)?
fn has_dir(o: Oneway, d: usize) -> bool {
    match o {
        Oneway::Both => true,
        Oneway::Forward => d == 0,
        Oneway::Backward => d == 1,
    }
}

impl GraphBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a `Routing` section (`BRRT`). Returns an error, never panics,
    /// when the input breaks a format limit.
    pub fn build(self) -> Result<Vec<u8>, String> {
        let Self {
            nodes,
            edges,
            restrictions,
        } = self;

        // Validate.
        for n in &nodes {
            check_pos(n.pos)?;
        }
        for (i, e) in edges.iter().enumerate() {
            if e.from >= nodes.len() || e.to >= nodes.len() || e.from == e.to {
                return Err(format!("edge {i}: bad end nodes"));
            }
            if e.name.len() > MAX_TEXT || e.road_ref.len() > MAX_TEXT {
                return Err(format!("edge {i}: text too long"));
            }
            if e.shape.len() + 2 > MAX_SHAPE {
                return Err(format!("edge {i}: shape too long"));
            }
            if e.lanes.iter().any(|l| l.len() > MAX_LANES) {
                return Err(format!("edge {i}: too many lanes"));
            }
            for p in &e.shape {
                check_pos(*p)?;
            }
        }

        // Directed edges leaving each node, ordered by level then input order.
        let level_of = |e: usize| edges[e].class.level();
        let mut out: Vec<Vec<(usize, usize)>> = vec![Vec::new(); nodes.len()];
        for (i, e) in edges.iter().enumerate() {
            for (d, start) in [(0, e.from), (1, e.to)] {
                if has_dir(e.oneway, d) {
                    out[start].push((i, d));
                }
            }
        }
        // Position of each directed edge in its start node's outgoing list.
        let mut pos: Vec<[Option<u8>; 2]> = vec![[None; 2]; edges.len()];
        for (n, list) in out.iter_mut().enumerate() {
            list.sort_by_key(|&(e, _)| level_of(e));
            if list.len() > MAX_NODE_EDGES {
                return Err(format!(
                    "node {n}: more than {MAX_NODE_EDGES} outgoing edges"
                ));
            }
            for (k, &(e, d)) in list.iter().enumerate() {
                pos[e][d] = Some(k as u8);
            }
        }

        // Node copies per level, grouped by tile.
        let mut has = vec![[false; 3]; nodes.len()];
        for e in &edges {
            let lv = usize::from(e.class.level());
            has[e.from][lv] = true;
            has[e.to][lv] = true;
        }
        let mut tiles: BTreeMap<(u8, u32), Vec<usize>> = BTreeMap::new();
        for (n, h) in has.iter().enumerate() {
            for (lv, _) in h.iter().enumerate().filter(|(_, v)| **v) {
                let lv = lv as u8;
                tiles
                    .entry((lv, tile_for(lv, nodes[n].pos)))
                    .or_default()
                    .push(n);
            }
        }
        if tiles.len() > MAX_TILES {
            return Err(String::from("too many tiles"));
        }
        let mut ids: Vec<[Option<GraphId>; 3]> = vec![[None; 3]; nodes.len()];
        for (&(lv, tile), members) in &tiles {
            if members.len() > MAX_RECORDS {
                return Err(String::from("too many nodes in a tile"));
            }
            for (idx, &n) in members.iter().enumerate() {
                ids[n][usize::from(lv)] = Some(make_id(lv, tile, idx)?);
            }
        }

        // Restriction bits per directed edge.
        let mut bits = vec![[0u64; 2]; edges.len()];
        for r in &restrictions {
            let (Some(fe), Some(te)) = (edges.get(r.from_edge), edges.get(r.to_edge)) else {
                return Err(String::from("restriction on a missing edge"));
            };
            if r.via_node >= nodes.len() {
                return Err(String::from("restriction via a missing node"));
            }
            let v = r.via_node;
            // Incoming direction of the from edge, outgoing of the to edge.
            let din = if fe.to == v {
                0
            } else if fe.from == v {
                1
            } else {
                return Err(String::from("restriction from edge misses its via node"));
            };
            let dout = if te.from == v {
                0
            } else if te.to == v {
                1
            } else {
                return Err(String::from("restriction to edge misses its via node"));
            };
            let (Some(_), Some(target)) = (pos[r.from_edge][din], pos[r.to_edge][dout]) else {
                continue; // a direction that does not exist cannot be taken anyway
            };
            let all = if out[v].len() >= 64 {
                u64::MAX
            } else {
                (1u64 << out[v].len()) - 1
            };
            let one = 1u64 << target;
            bits[r.from_edge][din] |= if r.only { all & !one } else { one };
        }

        // Emit tiles.
        let mut sections: Vec<(u8, u32, Vec<u8>)> = Vec::with_capacity(tiles.len());
        for (&(lv, tile), members) in &tiles {
            let mut tb = TileBuilder::new();
            let mut infos: BTreeMap<usize, u32> = BTreeMap::new();
            let mut edge_total = 0usize;
            for &n in members {
                tb.add_node(NodeRec {
                    pos: nodes[n].pos,
                    traffic_signals: nodes[n].traffic_signals,
                });
                for &(ei, d) in out[n].iter().filter(|&&(e, _)| level_of(e) == lv) {
                    edge_total += 1;
                    if edge_total > MAX_RECORDS {
                        return Err(String::from("too many edges in a tile"));
                    }
                    let e = &edges[ei];
                    let end_node = if d == 0 { e.to } else { e.from };
                    let end = ids[end_node][usize::from(lv)].ok_or("missing node copy")?;
                    let opposing = pos[ei][1 - d];
                    let mut shape = Vec::with_capacity(e.shape.len() + 2);
                    shape.push(nodes[e.from].pos);
                    shape.extend_from_slice(&e.shape);
                    shape.push(nodes[e.to].pos);
                    let length: f64 = shape.windows(2).map(|w| haversine_m(w[0], w[1])).sum();
                    let same_tile = opposing.is_some()
                        && tile_for(lv, nodes[e.from].pos) == tile_for(lv, nodes[e.to].pos);
                    let (info, reversed) = if same_tile {
                        // One shared entry, stored in the forward direction.
                        let off = match infos.get(&ei) {
                            Some(&o) => o,
                            None => {
                                let o = tb.add_info(
                                    &e.name,
                                    &e.road_ref,
                                    &shape,
                                    &e.lanes[0],
                                    &e.lanes[1],
                                );
                                infos.insert(ei, o);
                                o
                            }
                        };
                        (off, d == 1)
                    } else if d == 0 {
                        (
                            tb.add_info(&e.name, &e.road_ref, &shape, &e.lanes[0], &e.lanes[1]),
                            false,
                        )
                    } else {
                        shape.reverse();
                        (
                            tb.add_info(&e.name, &e.road_ref, &shape, &e.lanes[1], &e.lanes[0]),
                            false,
                        )
                    };
                    tb.add_edge(
                        EdgeRec {
                            end,
                            opposing,
                            length_m: length as f32,
                            speed_kmh: e.speed_kmh[d],
                            speed_limit_kmh: e.speed_limit_kmh[d],
                            class: e.class,
                            link: e.link,
                            toll: e.toll,
                            roundabout: e.roundabout,
                            restrictions: bits[ei][d],
                        },
                        info,
                        reversed,
                    );
                }
                let mut links = 0;
                for (l, copy) in ids[n].iter().enumerate() {
                    if let (Some(id), true) = (copy, l != usize::from(lv)) {
                        links += 1;
                        if links > MAX_NODE_TRANSITIONS {
                            return Err(String::from("too many transitions"));
                        }
                        tb.add_transition(*id);
                    }
                }
                if tb.encoded_len() > MAX_TILE_BYTES {
                    return Err(String::from("tile too large"));
                }
            }
            sections.push((lv, tile, tb.finish()));
        }
        Ok(write_section(&sections))
    }
}

#[cfg(all(test, feature = "test-util"))]
mod tests {
    use super::*;
    use crate::geo::LonLat;
    use crate::routing::testgraph::TestGraph;
    use crate::routing::{Graph, GraphId, RoadClass, RoutingSection, TileView, tile_for};
    use alloc::vec::Vec;

    fn p(lon: f64, lat: f64) -> LonLat {
        LonLat { lon, lat }
    }

    /// J joins a residential edge (to R) and two primary edges (to Q and S).
    fn junction() -> (TestGraph, [usize; 4]) {
        let mut t = TestGraph::new();
        let j = t.node(2.1, 48.1);
        let r = t.node(2.101, 48.1);
        let q = t.node(2.1, 48.101);
        let s = t.node(2.099, 48.1);
        (t, [j, r, q, s])
    }

    #[test]
    fn builder_levels_and_transitions() {
        let (mut t, [j, r, q, _]) = junction();
        t.way(j, r);
        t.way_class(j, q, RoadClass::Primary);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let jp = p(2.1, 48.1);
        let (t0, t2) = (tile_for(0, jp), tile_for(2, jp));
        let j0 = GraphId {
            level: 0,
            tile: t0,
            index: 0,
        };
        let j2 = GraphId {
            level: 2,
            tile: t2,
            index: 0,
        };
        let mut g = Graph::new(&sec);
        assert_eq!(g.transitions(j0), alloc::vec![j2]);
        assert_eq!(g.transitions(j2), alloc::vec![j0]);

        // Level 0 holds J and Q with the primary edge; level 2 holds J and R.
        let l0 = TileView::parse(sec.tile(0, t0).unwrap()).unwrap();
        let l2 = TileView::parse(sec.tile(2, t2).unwrap()).unwrap();
        assert_eq!((l0.node_count(), l0.edge_count()), (2, 2));
        assert_eq!((l2.node_count(), l2.edge_count()), (2, 2));
        assert!(sec.tile(1, tile_for(1, jp)).is_none());

        let (e0, n0) = g.edges_of(j0).unwrap();
        assert_eq!(n0, 1);
        let rec0 = g.edge(e0).unwrap();
        assert_eq!(rec0.class, RoadClass::Primary);
        assert_eq!(rec0.end.level, 0);
        assert_eq!(rec0.end.tile, t0);
        let (e2, n2) = g.edges_of(j2).unwrap();
        assert_eq!(n2, 1);
        let rec2 = g.edge(e2).unwrap();
        assert_eq!(rec2.class, RoadClass::Residential);
        assert_eq!(rec2.end.level, 2);

        // Q has a level-0 copy only, R a level-2 copy only.
        let q0 = rec0.end;
        assert!(g.transitions(q0).is_empty());
        assert!(g.transitions(rec2.end).is_empty());

        // Opposing indices count across both copies of J: J->Q is outgoing 0
        // (level 0), J->R is outgoing 1 (level 2).
        let back_q = g.edges_of(q0).unwrap().0;
        assert_eq!(g.edge(back_q).unwrap().opposing, Some(0));
        let back_r = g.edges_of(rec2.end).unwrap().0;
        assert_eq!(g.edge(back_r).unwrap().opposing, Some(1));
        assert_eq!(rec0.opposing, Some(0));
        assert_eq!(rec2.opposing, Some(0));
        assert_eq!(g.outgoing(j2), alloc::vec![e0, e2]);
    }

    #[test]
    fn builder_restriction_across_levels() {
        let (mut t, [j, r, q, s]) = junction();
        let res = t.way(j, r);
        let _jq = t.way_class(j, q, RoadClass::Primary);
        let js = t.way_class(j, s, RoadClass::Primary);
        // J's outgoing edges: J->Q (0), J->S (1) on level 0, J->R (2) on level 2.
        t.restrict(res, j, js, false);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r2 = GraphId {
            level: 2,
            tile: tile_for(2, p(2.1, 48.1)),
            index: 1,
        };
        let (e, _) = g.edges_of(r2).unwrap();
        let rec = g.edge(e).unwrap();
        assert_eq!(rec.restrictions, 1 << 1);
    }

    #[test]
    fn builder_only_restriction_forbids_all_others() {
        let (mut t, [j, r, q, s]) = junction();
        let res = t.way(j, r);
        let jq = t.way_class(j, q, RoadClass::Primary);
        let _js = t.way_class(j, s, RoadClass::Primary);
        t.restrict(res, j, jq, true);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let r2 = GraphId {
            level: 2,
            tile: tile_for(2, p(2.1, 48.1)),
            index: 1,
        };
        let (e, _) = g.edges_of(r2).unwrap();
        assert_eq!(g.edge(e).unwrap().restrictions, 0b110);
    }

    #[test]
    fn builder_rejects_node_over_edge_limit() {
        let mut b = GraphBuilder::default();
        let hub = b.nodes.len();
        b.nodes.push(BuildNode {
            pos: p(2.1, 48.1),
            traffic_signals: false,
        });
        for i in 0..65 {
            let n = b.nodes.len();
            b.nodes.push(BuildNode {
                pos: p(2.1 + 0.0001 * f64::from(i + 1), 48.1),
                traffic_signals: false,
            });
            b.edges.push(BuildEdge::new(hub, n, RoadClass::Residential));
        }
        assert!(b.build().is_err());
    }

    #[test]
    fn builder_accepts_64_edges_on_a_node() {
        let mut b = GraphBuilder::default();
        b.nodes.push(BuildNode {
            pos: p(2.1, 48.1),
            traffic_signals: false,
        });
        for i in 0..64 {
            b.nodes.push(BuildNode {
                pos: p(2.1 + 0.0001 * f64::from(i + 1), 48.1),
                traffic_signals: false,
            });
            b.edges
                .push(BuildEdge::new(0, 1 + i as usize, RoadClass::Residential));
        }
        assert!(b.build().is_ok());
    }

    #[test]
    fn builder_rejects_bad_input() {
        let node = |lon, lat| BuildNode {
            pos: p(lon, lat),
            traffic_signals: false,
        };
        let mut b = GraphBuilder::default();
        b.nodes.push(node(2.1, 48.1));
        b.edges.push(BuildEdge::new(0, 5, RoadClass::Residential));
        assert!(b.build().is_err(), "edge to a missing node");

        let mut b = GraphBuilder::default();
        b.nodes.push(node(200.0, 48.1));
        assert!(b.build().is_err(), "longitude out of range");

        let mut b = GraphBuilder::default();
        b.nodes.push(node(f64::NAN, 48.1));
        assert!(b.build().is_err(), "not a number");

        let mut b = GraphBuilder::default();
        b.nodes.push(node(2.1, 48.1));
        b.nodes.push(node(2.2, 48.1));
        let mut e = BuildEdge::new(0, 1, RoadClass::Residential);
        e.name = "x".repeat(300);
        b.edges.push(e);
        assert!(b.build().is_err(), "name too long");

        let mut b = GraphBuilder::default();
        b.nodes.push(node(2.1, 48.1));
        b.nodes.push(node(2.2, 48.1));
        b.edges.push(BuildEdge::new(0, 1, RoadClass::Residential));
        b.restrictions.push(BuildRestriction {
            from_edge: 0,
            via_node: 0,
            to_edge: 3,
            only: false,
        });
        assert!(b.build().is_err(), "restriction on a missing edge");
    }

    #[test]
    fn builder_empty_graph_is_a_valid_section() {
        let bytes = GraphBuilder::default().build().unwrap();
        assert!(RoutingSection::open(&bytes).is_ok());
    }

    #[test]
    fn builder_shapes_round_trip_in_both_directions() {
        let mut t = TestGraph::new();
        let a = t.node(2.1, 48.1);
        let b = t.node(2.102, 48.1);
        let e = t.way(a, b);
        t.edge_mut(e).shape = alloc::vec![p(2.101, 48.1005)];
        t.edge_mut(e).name = "Rue Test".into();
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let tile = tile_for(2, p(2.1, 48.1));
        let a_id = GraphId {
            level: 2,
            tile,
            index: 0,
        };
        let b_id = GraphId {
            level: 2,
            tile,
            index: 1,
        };
        let (fe, _) = g.edges_of(a_id).unwrap();
        let (be, _) = g.edges_of(b_id).unwrap();
        let fwd: Vec<LonLat> = g.edge_info(fe).unwrap().shape().collect();
        let mut bwd: Vec<LonLat> = g.edge_info(be).unwrap().shape().collect();
        assert_eq!(fwd.len(), 3);
        bwd.reverse();
        for (x, y) in fwd.iter().zip(&bwd) {
            assert!((x.lon - y.lon).abs() < 1e-6 && (x.lat - y.lat).abs() < 1e-6);
        }
        assert_eq!(g.edge_info(be).unwrap().name, "Rue Test");
        let len = g.edge(fe).unwrap().length_m;
        assert!(len > 175.0 && len < 195.0, "length off");
    }
}
