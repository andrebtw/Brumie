// SPDX-License-Identifier: GPL-3.0-or-later
//! Splits OSM ways into graph edges and hands them to core's `GraphBuilder`.
//!
//! Graph nodes are way ends, nodes shared by two routable ways and nodes a way
//! passes twice. Everything else becomes edge shape. A node that stops cars
//! (see [`tags::barrier_blocks`]) cuts every way through it: each edge
//! ending there gets its own dead-end node, so no route passes the barrier. Tile layout, levels,
//! node copies and restriction bits are `GraphBuilder`'s job.

use std::collections::{HashMap, HashSet};
use std::fmt;

use brumie_core::geo::LonLat;
use brumie_core::routing::{BuildEdge, BuildNode, BuildRestriction, GraphBuilder, Oneway};

use super::tags::{self, WayOneway};
use super::{OsmData, RestrictionKind};

/// Weakly connected components with fewer edges are dropped.
pub const MIN_COMPONENT_EDGES: usize = 50;

/// The tile format stores at most this many points per edge, ends included.
const MAX_SHAPE_POINTS: usize = 4096;

/// Counts only: nothing here can reveal a position.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Routable ways that gave at least one edge.
    pub ways: usize,
    /// Graph nodes kept.
    pub nodes: usize,
    /// Undirected edges kept.
    pub edges: usize,
    /// Restrictions handed to the builder.
    pub restrictions: usize,
    /// Restrictions that could not be mapped (via way, via node not a graph
    /// node, or ways not adjacent to it).
    pub dropped_restrictions: usize,
    pub dropped_components: usize,
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ways {}, nodes {}, edges {}, restrictions {}, dropped restrictions {}, dropped components {}",
            self.ways,
            self.nodes,
            self.edges,
            self.restrictions,
            self.dropped_restrictions,
            self.dropped_components
        )
    }
}

/// Builds the Routing section, dropping components under
/// [`MIN_COMPONENT_EDGES`] edges.
pub fn build(data: &OsmData) -> Result<(Vec<u8>, Stats), String> {
    build_with(data, MIN_COMPONENT_EDGES)
}

/// Like [`build`] with another component threshold. Production code uses
/// [`build`]; this exists for small hand-made networks.
pub fn build_with(data: &OsmData, min_component_edges: usize) -> Result<(Vec<u8>, Stats), String> {
    let (builder, stats) = extract(data, min_component_edges)?;
    let section = builder.build()?;
    Ok((section, stats))
}

struct Seg {
    a: usize,
    b: usize,
}

/// Splits refs `a..=b` into segments: a segment that starts and ends on the
/// same node (a self-loop) or holds too many points is cut in the middle.
fn split_segment(refs: &[i64], a: usize, b: usize, out: &mut Vec<Seg>) {
    if (refs[a] == refs[b] && b - a >= 2) || b - a + 1 > MAX_SHAPE_POINTS {
        let m = (a + b) / 2;
        split_segment(refs, a, m, out);
        split_segment(refs, m, b, out);
    } else {
        out.push(Seg { a, b });
    }
}

struct Dsu(Vec<usize>);

impl Dsu {
    fn find(&mut self, mut x: usize) -> usize {
        while self.0[x] != x {
            self.0[x] = self.0[self.0[x]];
            x = self.0[x];
        }
        x
    }
    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        self.0[a] = b;
    }
}

pub(crate) fn extract(
    data: &OsmData,
    min_component_edges: usize,
) -> Result<(GraphBuilder, Stats), String> {
    let by_id: HashMap<i64, usize> = data
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id, i))
        .collect();

    // Routable ways with their known nodes, consecutive repeats removed.
    let mut ways = Vec::new();
    let mut uses: HashMap<i64, u32> = HashMap::new();
    for w in &data.ways {
        let Some(wt) = tags::parse_way(&w.tags) else {
            continue;
        };
        let mut refs: Vec<i64> = Vec::with_capacity(w.nodes.len());
        for id in w.nodes.iter().filter(|id| by_id.contains_key(id)) {
            if refs.last() != Some(id) {
                refs.push(*id);
            }
        }
        if refs.len() < 2 {
            continue;
        }
        for id in &refs {
            *uses.entry(*id).or_default() += 1;
        }
        ways.push((w.id, wt, refs));
    }

    let restriction_ways: HashSet<i64> = data
        .restrictions
        .iter()
        .flat_map(|r| [r.from_way, r.to_way])
        .collect();

    let blocked: HashSet<i64> = data
        .nodes
        .iter()
        .filter(|n| tags::barrier_blocks(&n.tags))
        .map(|n| n.id)
        .collect();

    let mut nodes: Vec<BuildNode> = Vec::new();
    let mut node_of: HashMap<i64, usize> = HashMap::new();
    let mut edges: Vec<BuildEdge> = Vec::new();
    let mut edges_of_way: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut way_count = 0usize;

    for (way_id, wt, refs) in &ways {
        let last = refs.len() - 1;
        let mut segs = Vec::new();
        let mut start = 0;
        for i in 1..=last {
            if i == last || uses[&refs[i]] >= 2 || blocked.contains(&refs[i]) {
                split_segment(refs, start, i, &mut segs);
                start = i;
            }
        }
        // A barrier is always a segment end; every edge ending there gets a
        // node of its own.
        let mut graph_node = |id: i64| -> usize {
            let n = &data.nodes[by_id[&id]];
            let new = BuildNode {
                pos: LonLat {
                    lon: n.lon,
                    lat: n.lat,
                },
                traffic_signals: tags::get(&n.tags, "highway") == Some("traffic_signals"),
            };
            if blocked.contains(&id) {
                nodes.push(new);
                return nodes.len() - 1;
            }
            *node_of.entry(id).or_insert_with(|| {
                nodes.push(new);
                nodes.len() - 1
            })
        };
        way_count += 1;
        for s in segs {
            let from = graph_node(refs[s.a]);
            let to = graph_node(refs[s.b]);
            let mut e = BuildEdge::new(from, to, wt.class);
            e.link = wt.link;
            e.oneway = match wt.oneway {
                WayOneway::Both => Oneway::Both,
                WayOneway::Forward => Oneway::Forward,
                WayOneway::Backward => Oneway::Backward,
            };
            e.toll = wt.toll;
            e.roundabout = wt.roundabout;
            e.speed_kmh = wt.speed_kmh;
            e.speed_limit_kmh = wt.speed_limit_kmh;
            e.name = wt.name.clone();
            e.road_ref = wt.road_ref.clone();
            e.lanes = wt.lanes.clone();
            e.shape = refs[s.a + 1..s.b]
                .iter()
                .map(|id| {
                    let n = &data.nodes[by_id[id]];
                    LonLat {
                        lon: n.lon,
                        lat: n.lat,
                    }
                })
                .collect();
            if restriction_ways.contains(way_id) {
                edges_of_way.entry(*way_id).or_default().push(edges.len());
            }
            edges.push(e);
        }
    }

    // Weakly connected components.
    let mut dsu = Dsu((0..nodes.len()).collect());
    for e in &edges {
        dsu.union(e.from, e.to);
    }
    let mut comp_edges: HashMap<usize, usize> = HashMap::new();
    for e in &edges {
        *comp_edges.entry(dsu.find(e.from)).or_default() += 1;
    }
    let dropped_components = comp_edges
        .values()
        .filter(|&&c| c < min_component_edges)
        .count();
    let mut new_edge: Vec<Option<usize>> = vec![None; edges.len()];
    let mut new_node: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut kept_nodes = Vec::new();
    let mut kept_edges = Vec::new();
    for (i, mut e) in edges.iter().cloned().enumerate() {
        if comp_edges[&dsu.find(e.from)] < min_component_edges {
            continue;
        }
        for end in [&mut e.from, &mut e.to] {
            *end = *new_node[*end].get_or_insert_with(|| {
                kept_nodes.push(nodes[*end]);
                kept_nodes.len() - 1
            });
        }
        new_edge[i] = Some(kept_edges.len());
        kept_edges.push(e);
    }

    // Restrictions.
    let mut restrictions = Vec::new();
    let mut dropped_restrictions = 0usize;
    'next: for r in &data.restrictions {
        let Some(via) = r.via_node.and_then(|id| node_of.get(&id).copied()) else {
            dropped_restrictions += 1;
            continue;
        };
        let pick = |way: i64| -> Option<usize> {
            let mut it = edges_of_way
                .get(&way)?
                .iter()
                .copied()
                .filter(|&e| edges[e].from == via || edges[e].to == via);
            let one = it.next()?;
            it.next().is_none().then_some(one)
        };
        let (Some(from), Some(to)) = (pick(r.from_way), pick(r.to_way)) else {
            dropped_restrictions += 1;
            continue 'next;
        };
        // An edge removed with its small component takes its restriction.
        if let (Some(f), Some(t), Some(v)) = (new_edge[from], new_edge[to], new_node[via]) {
            restrictions.push(BuildRestriction {
                from_edge: f,
                via_node: v,
                to_edge: t,
                only: r.kind == RestrictionKind::Only,
            });
        }
    }

    let stats = Stats {
        ways: way_count,
        nodes: kept_nodes.len(),
        edges: kept_edges.len(),
        restrictions: restrictions.len(),
        dropped_restrictions,
        dropped_components,
    };
    Ok((
        GraphBuilder {
            nodes: kept_nodes,
            edges: kept_edges,
            restrictions,
        },
        stats,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::{OsmNode, OsmRestriction, OsmWay, Tags};

    fn tags(p: &[(&str, &str)]) -> Tags {
        p.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn node(id: i64, x: i32, y: i32) -> OsmNode {
        OsmNode {
            id,
            lon: 3.0 + f64::from(x) * 0.001,
            lat: 45.0 + f64::from(y) * 0.001,
            tags: vec![],
        }
    }

    fn way(id: i64, nodes: &[i64], t: &[(&str, &str)]) -> OsmWay {
        let mut all = vec![("highway", "residential")];
        all.extend_from_slice(t);
        OsmWay {
            id,
            nodes: nodes.to_vec(),
            tags: tags(&all),
        }
    }

    /// West-east way 1..2..3 crossing a south-north way 4..2..5 at node 2.
    fn cross() -> OsmData {
        OsmData {
            nodes: vec![
                node(1, 0, 1),
                node(2, 1, 1),
                node(3, 2, 1),
                node(4, 1, 0),
                node(5, 1, 2),
            ],
            ways: vec![way(10, &[1, 2, 3], &[]), way(11, &[4, 2, 5], &[])],
            restrictions: vec![],
        }
    }

    #[test]
    fn splits_at_shared_nodes() {
        let (g, s) = extract(&cross(), 0).unwrap();
        // Four undirected two-way edges: four directed edges per direction.
        assert_eq!(g.edges.len(), 4);
        assert_eq!(g.nodes.len(), 5);
        assert!(g.edges.iter().all(|e| e.oneway == Oneway::Both));
        assert_eq!((s.ways, s.edges, s.nodes), (2, 4, 5));
    }

    #[test]
    fn shape_holds_intermediate_points_only() {
        let d = OsmData {
            nodes: vec![node(1, 0, 0), node(2, 1, 0), node(3, 2, 0)],
            ways: vec![way(10, &[1, 2, 3], &[])],
            restrictions: vec![],
        };
        let (g, _) = extract(&d, 0).unwrap();
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.edges[0].shape.len(), 1);
    }

    #[test]
    fn oneway_minus_one_keeps_way_direction() {
        let d = OsmData {
            nodes: vec![node(1, 0, 0), node(2, 1, 0)],
            ways: vec![way(10, &[1, 2], &[("oneway", "-1"), ("name", "Rue X")])],
            restrictions: vec![],
        };
        let (g, _) = extract(&d, 0).unwrap();
        assert_eq!(g.edges[0].oneway, Oneway::Backward);
        assert_eq!(g.edges[0].name, "Rue X");
    }

    #[test]
    fn closed_way_is_never_a_self_loop() {
        // A ring touching nothing else: 1,2,3,4,1.
        let d = OsmData {
            nodes: vec![node(1, 0, 0), node(2, 1, 0), node(3, 1, 1), node(4, 0, 1)],
            ways: vec![way(10, &[1, 2, 3, 4, 1], &[("junction", "roundabout")])],
            restrictions: vec![],
        };
        let (g, _) = extract(&d, 0).unwrap();
        assert_eq!(g.edges.len(), 2);
        assert!(g.edges.iter().all(|e| e.from != e.to && e.roundabout));
        g.build().unwrap();
    }

    #[test]
    fn restriction_maps_to_edges() {
        // 1 --10-- 2 --11-- 3, and 2 --12-- 4. No left turn from 10 onto 12.
        let mut d = OsmData {
            nodes: vec![node(1, 0, 0), node(2, 1, 0), node(3, 2, 0), node(4, 1, 1)],
            ways: vec![
                way(10, &[1, 2], &[]),
                way(11, &[2, 3], &[]),
                way(12, &[2, 4], &[]),
            ],
            restrictions: vec![OsmRestriction {
                kind: RestrictionKind::No,
                from_way: 10,
                via_node: Some(2),
                to_way: 12,
            }],
        };
        let (g, s) = extract(&d, 0).unwrap();
        assert_eq!((s.restrictions, s.dropped_restrictions), (1, 0));
        let r = g.restrictions[0];
        assert!(!r.only);
        let (f, t) = (&g.edges[r.from_edge], &g.edges[r.to_edge]);
        // Way 10 and 12 are the edges whose ends meet at the via node.
        assert_eq!(g.edges[r.from_edge].name, "");
        assert!(f.to == r.via_node && f.from != r.via_node);
        assert!(t.to == r.via_node || t.from == r.via_node);
        assert_ne!(r.from_edge, r.to_edge);
        // The one that is neither edge of way 10 nor 12 is way 11.
        let other = (0..3)
            .find(|&i| i != r.from_edge && i != r.to_edge)
            .unwrap();
        assert!(g.edges[other].from == r.via_node || g.edges[other].to == r.via_node);
        // Ways 10, 11, 12 are edges 0, 1, 2 in order: the mapping is exact.
        assert_eq!((r.from_edge, r.to_edge), (0, 2));

        // Via a way: counted as dropped.
        d.restrictions.push(OsmRestriction {
            kind: RestrictionKind::No,
            from_way: 10,
            via_node: None,
            to_way: 12,
        });
        // Via node that is not a graph node, and a way not adjacent to via.
        d.restrictions.push(OsmRestriction {
            kind: RestrictionKind::Only,
            from_way: 10,
            via_node: Some(99),
            to_way: 12,
        });
        d.restrictions.push(OsmRestriction {
            kind: RestrictionKind::No,
            from_way: 10,
            via_node: Some(2),
            to_way: 777,
        });
        let (g, s) = extract(&d, 0).unwrap();
        assert_eq!((s.restrictions, s.dropped_restrictions), (1, 3));
        assert_eq!(g.restrictions.len(), 1);
        g.build().unwrap();
    }

    #[test]
    fn only_restriction_and_u_turn() {
        let d = OsmData {
            nodes: vec![node(1, 0, 0), node(2, 1, 0), node(3, 2, 0)],
            ways: vec![way(10, &[1, 2], &[]), way(11, &[2, 3], &[])],
            restrictions: vec![
                OsmRestriction {
                    kind: RestrictionKind::Only,
                    from_way: 10,
                    via_node: Some(2),
                    to_way: 11,
                },
                OsmRestriction {
                    kind: RestrictionKind::No,
                    from_way: 10,
                    via_node: Some(2),
                    to_way: 10,
                },
            ],
        };
        let (g, s) = extract(&d, 0).unwrap();
        assert_eq!(s.restrictions, 2);
        assert!(g.restrictions[0].only);
        assert_eq!(g.restrictions[1].from_edge, g.restrictions[1].to_edge);
        g.build().unwrap();
    }

    /// `n` ways in a chain starting at node `base`, 2 nodes each.
    fn chain(data: &mut OsmData, base: i64, n: i64, y: i32) {
        for i in 0..=n {
            data.nodes.push(node(base + i, i as i32, y));
        }
        for i in 0..n {
            data.ways
                .push(way(base + i, &[base + i, base + i + 1], &[]));
        }
    }

    #[test]
    fn small_component_dropped() {
        let mut d = OsmData::default();
        // A 100-edge network: 10 rows of 10 edges, joined by a spine.
        for r in 0..10 {
            chain(&mut d, 1000 * (r + 1), 10, r as i32 * 2);
        }
        for r in 0..9 {
            let (a, b) = (1000 * (r + 1), 1000 * (r + 2));
            d.ways.push(way(90_000 + r, &[a, b], &[]));
        }
        // A 10-edge island.
        chain(&mut d, 500_000, 10, 100);
        let (g, s) = extract(&d, MIN_COMPONENT_EDGES).unwrap();
        assert_eq!(g.edges.len(), 109);
        assert_eq!(s.dropped_components, 1);
        assert_eq!(s.edges, 109);
        assert_eq!(s.nodes, 110 /* the island nodes are gone */);
        g.build().unwrap();
        // build() applies the same threshold.
        let (_, s2) = build(&d).unwrap();
        assert_eq!(s2, s);
    }

    #[test]
    fn restriction_in_dropped_component_is_ignored() {
        let mut d = OsmData::default();
        chain(&mut d, 1, 3, 0);
        d.restrictions.push(OsmRestriction {
            kind: RestrictionKind::No,
            from_way: 1,
            via_node: Some(2),
            to_way: 2,
        });
        let (g, s) = extract(&d, MIN_COMPONENT_EDGES).unwrap();
        assert!(g.edges.is_empty() && g.restrictions.is_empty());
        assert_eq!((s.dropped_restrictions, s.dropped_components), (0, 1));
    }

    /// Way 1-2-3 with `t` on node 2: the edges, and whether node 2 cuts it.
    fn through_node(t: &[(&str, &str)]) -> (GraphBuilder, bool) {
        let mut d = OsmData {
            nodes: vec![node(1, 0, 0), node(2, 1, 0), node(3, 2, 0)],
            ways: vec![way(10, &[1, 2, 3], &[])],
            restrictions: vec![],
        };
        d.nodes[1].tags = tags(t);
        let (g, _) = extract(&d, 0).unwrap();
        let cut = match g.edges.len() {
            1 => false,
            2 => {
                let (a, b) = (&g.edges[0], &g.edges[1]);
                // Two dead ends at the barrier: no node in common.
                assert!(a.from != b.from && a.from != b.to && a.to != b.from && a.to != b.to);
                assert_eq!(g.nodes.len(), 4);
                true
            }
            n => panic!("{n} edges"),
        };
        (g, cut)
    }

    #[test]
    fn bollard_cuts_the_way() {
        assert!(through_node(&[("barrier", "bollard")]).1);
        for b in ["block", "chain", "cycle_barrier", "jersey_barrier"] {
            assert!(through_node(&[("barrier", b)]).1, "{b}");
        }
    }

    #[test]
    fn private_gate_cuts_the_way() {
        assert!(through_node(&[("barrier", "gate"), ("access", "private")]).1);
        assert!(through_node(&[("barrier", "lift_gate"), ("access", "no")]).1);
    }

    #[test]
    fn gate_without_access_tag_does_not_cut() {
        assert!(!through_node(&[("barrier", "gate")]).1);
        assert!(!through_node(&[("barrier", "lift_gate")]).1);
    }

    #[test]
    fn bollard_open_to_motor_vehicles_does_not_cut() {
        assert!(!through_node(&[("barrier", "bollard"), ("motor_vehicle", "yes")]).1);
    }

    #[test]
    fn bollard_at_a_crossing_cuts_every_way() {
        let mut d = cross();
        d.nodes[1].tags = tags(&[("barrier", "bollard")]);
        let (g, _) = extract(&d, 0).unwrap();
        assert_eq!(g.edges.len(), 4);
        // Each edge has its own end at the bollard: 4 outer ends + 4 copies.
        assert_eq!(g.nodes.len(), 8);
        g.build().unwrap();
    }

    #[test]
    fn missing_nodes_are_skipped_and_signals_kept() {
        let mut d = cross();
        d.ways.push(way(12, &[3, 777, 5], &[]));
        d.nodes[1].tags = tags(&[("highway", "traffic_signals")]);
        let (g, _) = extract(&d, 0).unwrap();
        assert_eq!(g.edges.len(), 5);
        assert_eq!(g.nodes.iter().filter(|n| n.traffic_signals).count(), 1);
    }
}
