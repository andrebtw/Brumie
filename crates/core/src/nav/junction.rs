// SPDX-License-Identifier: GPL-3.0-or-later
//! Wrong exits: the roads a driver may take by mistake at the route's next
//! decision junction, routed in advance so the session can switch at once.
use alloc::vec::Vec;

use super::line::angle_between;
use crate::routing::{
    Costing, EdgeRec, Graph, GraphId, ManeuverKind, Route, RouteOptions, RouteType, first_bearing,
};

/// At most this many wrong exits are routed in advance per junction.
pub const MAX_WRONG_EXITS: usize = 2;

/// How many ring edges past the exit node are followed for the exit after.
const RING_LOOKAHEAD: usize = 8;

/// Whether the driver chooses between roads at a maneuver of this kind.
pub fn is_decision(kind: ManeuverKind) -> bool {
    use ManeuverKind as K;
    matches!(
        kind,
        K::SlightLeft
            | K::Left
            | K::SharpLeft
            | K::SlightRight
            | K::Right
            | K::SharpRight
            | K::Roundabout
            | K::ExitLeft
            | K::ExitRight
            | K::KeepLeft
            | K::KeepRight
    )
}

/// The wrong exits at maneuver `maneuver` of `route`, at most
/// [`MAX_WRONG_EXITS`]. Empty for a maneuver that is not a decision, an
/// index out of range, or edges that cannot be read.
///
/// The exits are physical: listed with a costing that allows every road
/// (Fastest, tolls and highways allowed), so a wrong exit onto a toll road
/// is still listed (routing from it escapes to an allowed road).
///
/// * **Plain junction:** at the end node of the edge before the maneuver,
///   the outgoing edges that costing allows, not forbidden by that edge's
///   restriction bits, not its U-turn (opposing edge) and not the edge the
///   route takes; nearest first in absolute bearing difference to the edge
///   the route takes.
/// * **Roundabout:** the ring is the route's roundabout edges from the
///   maneuver on; the exit node is where the route leaves it. The exit
///   *before* is at the last ring node before the exit node (the entry node
///   excluded) with a non-ring allowed outgoing edge; the exit *after* is at
///   the first such node following the ring past the exit node (at most 8
///   ring edges). Before first, then after. None when the route ends on the
///   ring.
pub fn wrong_exits(g: &mut Graph, route: &Route, maneuver: u32) -> Vec<GraphId> {
    let mut out = Vec::with_capacity(MAX_WRONG_EXITS);
    let Some(m) = usize::try_from(maneuver)
        .ok()
        .and_then(|i| route.maneuvers.get(i))
    else {
        return out;
    };
    let Ok(k) = usize::try_from(m.edge_index) else {
        return out;
    };
    if !is_decision(m.kind) || k == 0 {
        return out;
    }
    let car = Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL);
    if m.kind == ManeuverKind::Roundabout {
        roundabout(g, &route.edges, k, &car, &mut out);
    } else {
        plain(g, &route.edges, k, &car, &mut out);
    }
    out
}

/// The outgoing edges of `rec`'s end node that `car` allows and `rec`'s
/// restriction bits do not forbid: (outgoing edge index, edge, record).
pub fn exits_after(g: &mut Graph, rec: &EdgeRec, car: &Costing) -> Vec<(usize, GraphId, EdgeRec)> {
    let outs = g.outgoing(rec.end);
    let mut allowed = Vec::with_capacity(outs.len());
    for (i, o) in outs.into_iter().enumerate() {
        if i < 64 && rec.restrictions >> i & 1 == 1 {
            continue;
        }
        if let Some(r) = g.edge(o).filter(|r| car.allowed(r)) {
            allowed.push((i, o, r));
        }
    }
    allowed
}

/// A plain junction: the node between `edges[k - 1]` and `edges[k]`.
fn plain(g: &mut Graph, edges: &[GraphId], k: usize, car: &Costing, out: &mut Vec<GraphId>) {
    let (Some(&inc), Some(&taken)) = (edges.get(k - 1), edges.get(k)) else {
        return;
    };
    let Some(rec) = g.edge(inc) else {
        return;
    };
    let uturn = rec.opposing.map(usize::from);
    let Some(want) = g.edge_info(taken).and_then(|i| first_bearing(&i)) else {
        return;
    };
    // (angle to the edge taken, edge); an unknown bearing sorts last.
    let mut cands: Vec<(f32, GraphId)> = Vec::new();
    for (i, o, _) in exits_after(g, &rec, car) {
        if o == taken || Some(i) == uturn {
            continue;
        }
        let angle = g
            .edge_info(o)
            .and_then(|i| first_bearing(&i))
            .map_or(f32::INFINITY, |b| angle_between(b, want));
        cands.push((angle, o));
    }
    // Stable: equal angles keep the outgoing order.
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.extend(cands.into_iter().take(MAX_WRONG_EXITS).map(|c| c.1));
}

/// A roundabout entered by `edges[k]` (see the module docs).
fn roundabout(g: &mut Graph, edges: &[GraphId], k: usize, car: &Costing, out: &mut Vec<GraphId>) {
    // The route's ring edges: `edges[k..=last]`; `edges[last + 1]` leaves.
    let mut last = None;
    let mut taken = None;
    for (j, &e) in edges.iter().enumerate().skip(k) {
        let Some(rec) = g.edge(e) else {
            return;
        };
        if !rec.roundabout {
            taken = Some(e);
            break;
        }
        last = Some((j, rec));
    }
    // The route ends on the ring: no exit to miss.
    let (Some((last, last_rec)), Some(taken)) = (last, taken) else {
        return;
    };
    let off_ring = |g: &mut Graph, rec: &EdgeRec| {
        exits_after(g, rec, car)
            .into_iter()
            .find(|(_, o, r)| !r.roundabout && *o != taken)
            .map(|(_, o, _)| o)
    };
    // Before: the ring nodes after the entry node and before the exit node
    // are the ends of `edges[k..last]`.
    let mut before = None;
    for &e in &edges[k..last] {
        if let Some(rec) = g.edge(e) {
            before = off_ring(g, &rec).or(before);
        }
    }
    if let Some(b) = before {
        out.push(b);
    }
    // After: on along the ring from the exit node.
    let mut rec = last_rec;
    for _ in 0..RING_LOOKAHEAD {
        let ring = exits_after(g, &rec, car)
            .into_iter()
            .find(|(_, _, r)| r.roundabout);
        let Some((_, _, next)) = ring else {
            break;
        };
        if let Some(a) = off_ring(g, &next).filter(|&a| Some(a) != before) {
            out.push(a);
            break;
        }
        rec = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::LonLat;
    use crate::routing::testgraph::{TestGraph, offset};
    use crate::routing::{Oneway, RouteRequest, RoutingSection, SearchScratch, route};

    fn at(east_m: f64, north_m: f64) -> LonLat {
        offset(
            LonLat {
                lon: 2.1,
                lat: 48.1,
            },
            east_m,
            north_m,
        )
    }

    fn run(bytes: &[u8], origin: LonLat, destination: LonLat) -> Route {
        let sec = RoutingSection::open(bytes).unwrap();
        let req = RouteRequest {
            origin,
            destination,
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        };
        route(&sec, &req, &mut SearchScratch::new()).expect("a route")
    }

    /// Whether edge `id` ends within a metre of `p`.
    fn ends_at(g: &mut Graph, id: GraphId, p: LonLat) -> bool {
        let end = g.edge(id).expect("an edge").end;
        let q = g.node(end).expect("a node").pos;
        let k = libm::cos(p.lat.to_radians());
        libm::hypot((q.lon - p.lon) * k, q.lat - p.lat) * 111_194.93 < 1.0
    }

    /// A 5-way junction J at the origin, entered from the west: south (the
    /// route), south-east, east and north. Returns the bytes and the build
    /// indexes of the west and south-east ways.
    fn five_way(restrict_south_east: bool) -> Vec<u8> {
        let mut t = TestGraph::new();
        let j = t.node_at(at(0.0, 0.0));
        let w = t.node_at(at(-500.0, 0.0));
        let s = t.node_at(at(0.0, -500.0));
        let se = t.node_at(at(350.0, -350.0));
        let e = t.node_at(at(500.0, 0.0));
        let n = t.node_at(at(0.0, 500.0));
        let wj = t.way(w, j);
        t.way(j, s);
        let jse = t.way(j, se);
        t.way(j, e);
        t.way(j, n);
        if restrict_south_east {
            t.restrict(wj, j, jse, false);
        }
        t.build()
    }

    fn five_way_exits(restrict_south_east: bool) -> (Vec<GraphId>, Vec<u8>, Route) {
        let bytes = five_way(restrict_south_east);
        let r = run(&bytes, at(-400.0, 3.0), at(3.0, -400.0));
        let m = r
            .maneuvers
            .iter()
            .position(|m| m.kind == ManeuverKind::Right)
            .expect("a right turn");
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let exits = wrong_exits(&mut g, &r, m as u32);
        (exits, bytes, r)
    }

    #[test]
    fn decision_kinds() {
        use ManeuverKind as K;
        for k in [
            K::Right,
            K::SlightLeft,
            K::Roundabout,
            K::ExitRight,
            K::KeepLeft,
        ] {
            assert!(is_decision(k), "{k:?}");
        }
        for k in [K::Depart, K::Arrive, K::Continue, K::UTurn, K::Merge] {
            assert!(!is_decision(k), "{k:?}");
        }
    }

    #[test]
    fn lists_two_nearest_wrong_exits() {
        let (exits, bytes, r) = five_way_exits(false);
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        assert_eq!(exits.len(), 2);
        // South-east (45 degrees from south), then east (90); never the
        // U-turn west (90 too) or north (180).
        assert!(
            ends_at(&mut g, exits[0], at(350.0, -350.0)),
            "south-east first"
        );
        assert!(ends_at(&mut g, exits[1], at(500.0, 0.0)), "east second");
        // A maneuver that is not a decision, or out of range: none.
        assert!(wrong_exits(&mut g, &r, 0).is_empty(), "Depart");
        assert!(wrong_exits(&mut g, &r, 99).is_empty(), "out of range");
    }

    #[test]
    fn no_wrong_exit_through_a_restriction() {
        let (exits, bytes, _) = five_way_exits(true);
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        assert_eq!(exits.len(), 2);
        assert!(
            !exits.iter().any(|&e| ends_at(&mut g, e, at(350.0, -350.0))),
            "the restricted south-east exit is listed"
        );
        assert!(ends_at(&mut g, exits[0], at(500.0, 0.0)), "east first");
        assert!(ends_at(&mut g, exits[1], at(0.0, 500.0)), "north second");
    }

    #[test]
    fn roundabout_lists_exit_before_and_after() {
        // France: anticlockwise ring, south, east, north, west; one arm each.
        let mut t = TestGraph::new();
        let ring = [
            t.node_at(at(0.0, -30.0)),
            t.node_at(at(30.0, 0.0)),
            t.node_at(at(0.0, 30.0)),
            t.node_at(at(-30.0, 0.0)),
        ];
        for i in 0..4 {
            let e = t.way(ring[i], ring[(i + 1) % 4]);
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).roundabout = true;
        }
        let arms = [
            at(0.0, -300.0),
            at(300.0, 0.0),
            at(0.0, 300.0),
            at(-300.0, 0.0),
        ];
        for i in 0..4 {
            let a = t.node_at(arms[i]);
            t.way(a, ring[i]);
        }
        let bytes = t.build();
        // From the south arm to the north arm: exit 2.
        let r = run(&bytes, at(5.0, -200.0), at(5.0, 200.0));
        let m = r
            .maneuvers
            .iter()
            .position(|m| m.kind == ManeuverKind::Roundabout)
            .expect("a roundabout");
        assert_eq!(r.maneuvers[m].roundabout_exit, 2);
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let exits = wrong_exits(&mut g, &r, m as u32);
        assert_eq!(exits.len(), 2);
        assert!(ends_at(&mut g, exits[0], arms[1]), "exit 1 (east) first");
        assert!(ends_at(&mut g, exits[1], arms[3]), "exit 3 (west) second");
    }
}
