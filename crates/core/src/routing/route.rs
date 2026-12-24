// SPDX-License-Identifier: GPL-3.0-or-later
//! Route assembly: from a searched [`Path`] to a [`Route`] with totals, shape,
//! maneuvers and speed limits, plus the route choice cards.
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::costing::{Costing, RouteType, fuel_l, fuel_penalty_l, time_penalty_s, travel_time_s};
use super::maneuver::{Maneuver, ManeuverKind, PathEdge, at_node, lanes_for};
use super::search::{Path, RouteError, SearchScratch, find_path, frac, haversine_m};
use super::snap::{PathLocation, snap, snap_origin};
use super::source::{Graph, RoutingSource};
use super::tile::{EdgeInfo, GraphId, RoadClass};
use crate::geo::LonLat;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteRequest {
    pub origin: LonLat,
    pub destination: LonLat,
    pub route_type: RouteType,
    pub tolls_allowed: bool,
}

/// Speed limit from a shape index on, until the next span. One span per change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeedLimitSpan {
    pub from_shape_index: u32,
    /// 0 = unknown.
    pub limit_kmh: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub route_type: RouteType,
    pub edges: Vec<GraphId>,
    pub shape: Vec<LonLat>,
    pub length_m: f64,
    pub duration_s: f64,
    pub fuel_l: f64,
    pub uses_tolls: bool,
    pub uses_motorway: bool,
    pub maneuvers: Vec<Maneuver>,
    pub speed_limits: Vec<SpeedLimitSpan>,
}

/// One route choice and every route type that gave it.
#[derive(Clone, Debug, PartialEq)]
pub struct RouteCard {
    pub types: Vec<RouteType>,
    pub route: Route,
}

/// Snaps both ends, searches with the request's costing and assembles the
/// route. Rerouting calls this again from the current position.
pub fn route(
    src: &dyn RoutingSource,
    req: &RouteRequest,
    scratch: &mut SearchScratch,
) -> Result<Route, RouteError> {
    let mut g = Graph::new(src);
    let origin = snap_origin(&mut g, req.origin).ok_or(RouteError::NoRoadNearOrigin)?;
    let dest = snap(&mut g, req.destination).ok_or(RouteError::NoRoadNearDestination)?;
    route_snapped(
        &mut g,
        &origin.candidates,
        &dest.candidates,
        req.route_type,
        req.tolls_allowed,
        scratch,
    )
}

fn route_snapped(
    g: &mut Graph,
    origin: &[PathLocation],
    dest: &[PathLocation],
    t: RouteType,
    tolls_allowed: bool,
    scratch: &mut SearchScratch,
) -> Result<Route, RouteError> {
    let path = find_path(g, origin, dest, &Costing::new(t, tolls_allowed), scratch)?;
    assemble(g, &path, t)
}

/// Routes of all six types, tolls allowed. Types that give the same edge
/// sequence share one card; cards come in the order their first type has in
/// [`RouteType::ALL`], and so do the types on a card. A type that finds no
/// route is left out; the error (the first type's) only comes back when every
/// type fails.
pub fn route_choices(
    src: &dyn RoutingSource,
    origin: LonLat,
    destination: LonLat,
    scratch: &mut SearchScratch,
) -> Result<Vec<RouteCard>, RouteError> {
    let mut g = Graph::new(src);
    let o = snap_origin(&mut g, origin).ok_or(RouteError::NoRoadNearOrigin)?;
    let d = snap(&mut g, destination).ok_or(RouteError::NoRoadNearDestination)?;
    let mut cards: Vec<RouteCard> = Vec::with_capacity(RouteType::ALL.len());
    let mut first_err = None;
    for t in RouteType::ALL {
        match route_snapped(&mut g, &o.candidates, &d.candidates, t, true, scratch) {
            Ok(r) => match cards.iter_mut().find(|c| c.route.edges == r.edges) {
                Some(c) => c.types.push(t),
                None => cards.push(RouteCard {
                    types: vec![t],
                    route: r,
                }),
            },
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    if cards.is_empty() {
        Err(first_err.unwrap_or(RouteError::NoRoute))
    } else {
        Ok(cards)
    }
}

/// The cards to show. With tolls off, cards whose route uses a toll road are
/// hidden; the count of hidden cards lets the screen say why.
pub fn visible_cards(cards: &[RouteCard], tolls_allowed: bool) -> (Vec<&RouteCard>, usize) {
    let mut shown = Vec::with_capacity(cards.len());
    let mut hidden = 0;
    for c in cards {
        if !tolls_allowed && c.route.uses_tolls {
            hidden += 1;
        } else {
            shown.push(c);
        }
    }
    (shown, hidden)
}

/// Builds the [`Route`] of `path`.
///
/// * Partial edges count for their driven fraction (`1 - start_fraction` on
///   the first edge, `end_fraction` on the last, the difference when both are
///   the same edge) in length, travel time and fuel.
/// * Each node between two edges adds [`time_penalty_s`] and
///   [`fuel_penalty_l`] for its turn and signals, as the search does, so a
///   Fastest route's `duration_s` is its search cost.
/// * The shape is cut at the partial ends by length along the shape.
///   Maneuver distances use the prorated edge lengths, like `length_m`, so
///   they sum to it.
///
/// An edge whose record or info cannot be read gives [`RouteError::NoRoute`].
fn assemble(g: &mut Graph, path: &Path, t: RouteType) -> Result<Route, RouteError> {
    let n = path.edges.len();
    if n == 0 {
        return Err(RouteError::NoRoute);
    }
    let mut edges = Vec::with_capacity(n);
    for &id in &path.edges {
        let rec = g.edge(id).ok_or(RouteError::NoRoute)?;
        let info = g.edge_info(id).ok_or(RouteError::NoRoute)?;
        edges.push(PathEdge { id, rec, info });
    }
    let f0 = f64::from(frac(path.start_fraction));
    let mut f1 = f64::from(frac(path.end_fraction));
    if n == 1 {
        f1 = f1.max(f0);
    }

    let mut r = Route {
        route_type: t,
        edges: path.edges.clone(),
        shape: Vec::new(),
        length_m: 0.0,
        duration_s: 0.0,
        fuel_l: 0.0,
        uses_tolls: false,
        uses_motorway: false,
        maneuvers: Vec::new(),
        speed_limits: Vec::new(),
    };
    // Where each maneuver is, in metres from the start.
    let mut at_m: Vec<f64> = Vec::new();
    let first = &edges[0];
    r.maneuvers
        .push(maneuver(ManeuverKind::Depart, 0, &first.info, 0));
    at_m.push(0.0);

    for (k, e) in edges.iter().enumerate() {
        let from = if k == 0 { f0 } else { 0.0 };
        let to = if k == n - 1 { f1 } else { 1.0 };
        let part = to - from;
        r.length_m += f64::from(e.rec.length_m) * part;
        r.duration_s += f64::from(travel_time_s(&e.rec)) * part;
        r.fuel_l += f64::from(fuel_l(&e.rec)) * part;
        r.uses_tolls |= e.rec.toll;
        r.uses_motorway |= e.rec.class == RoadClass::Motorway;

        let start_index = index(r.shape.len().saturating_sub(1));
        let pts = sub_shape(&e.info, from, to);
        let skip = usize::from(k > 0 && !r.shape.is_empty());
        r.shape.extend(pts.into_iter().skip(skip));
        add_speed_limit(&mut r.speed_limits, start_index, e.rec.speed_limit_kmh);

        if let Some(step) = at_node(g, &edges, k) {
            r.duration_s += f64::from(time_penalty_s(step.turn, step.signals));
            r.fuel_l += f64::from(fuel_penalty_l(step.turn, step.signals));
            if let Some(kind) = step.kind {
                let out = edges.get(step.street_edge).unwrap_or(&edges[k + 1]);
                let node_index = index(r.shape.len().saturating_sub(1));
                let mut m = maneuver(kind, node_index, &out.info, step.roundabout_exit);
                m.lanes = lanes_for(&e.info, kind, step.turn);
                r.maneuvers.push(m);
                at_m.push(r.length_m);
            }
        }
    }

    let last = &edges[n - 1];
    let last_index = index(r.shape.len().saturating_sub(1));
    r.maneuvers
        .push(maneuver(ManeuverKind::Arrive, last_index, &last.info, 0));
    at_m.push(r.length_m);
    for (i, m) in r.maneuvers.iter_mut().enumerate() {
        if let (Some(a), Some(b)) = (at_m.get(i), at_m.get(i + 1)) {
            m.distance_to_next_m = (b - a).max(0.0);
        }
    }
    Ok(r)
}

fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

fn maneuver(kind: ManeuverKind, shape_index: u32, info: &EdgeInfo, exit: u8) -> Maneuver {
    Maneuver {
        kind,
        shape_index,
        distance_to_next_m: 0.0,
        street: String::from(info.name),
        road_ref: String::from(info.road_ref),
        roundabout_exit: exit,
        lanes: Vec::new(),
    }
}

/// Starts a span at `from` unless the limit is unchanged. A span starting at
/// the same index as the last one (a zero-length edge before) replaces it.
fn add_speed_limit(spans: &mut Vec<SpeedLimitSpan>, from: u32, limit_kmh: u8) {
    match spans.last_mut() {
        Some(last) if last.limit_kmh == limit_kmh => {}
        Some(last) if last.from_shape_index >= from => {
            last.limit_kmh = limit_kmh;
            let n = spans.len();
            if n >= 2 && spans[n - 2].limit_kmh == limit_kmh {
                spans.pop();
            }
        }
        _ => spans.push(SpeedLimitSpan {
            from_shape_index: from,
            limit_kmh,
        }),
    }
}

/// The edge's shape from fraction `from` to `to` of its length along the
/// shape. Always the start point, the shape points in between and the end
/// point (a degenerate edge gives its points as they are).
fn sub_shape(info: &EdgeInfo, from: f64, to: f64) -> Vec<LonLat> {
    let pts: Vec<LonLat> = info.shape().collect();
    let mut cum = Vec::with_capacity(pts.len());
    let mut total = 0.0;
    for (i, p) in pts.iter().enumerate() {
        if i > 0 {
            total += haversine_m(pts[i - 1], *p);
        }
        cum.push(total);
    }
    if pts.len() < 2 || !total.is_finite() || total <= 0.0 {
        return pts;
    }
    let (t0, t1) = (from * total, to * total);
    let point = |t: f64| -> LonLat {
        for i in 1..pts.len() {
            let d = cum[i] - cum[i - 1];
            if t <= cum[i] && d > 0.0 {
                let f = ((t - cum[i - 1]) / d).clamp(0.0, 1.0);
                let (a, b) = (pts[i - 1], pts[i]);
                return LonLat {
                    lon: a.lon + (b.lon - a.lon) * f,
                    lat: a.lat + (b.lat - a.lat) * f,
                };
            }
        }
        pts[pts.len() - 1]
    };
    let mut out = Vec::with_capacity(pts.len());
    out.push(if from <= 0.0 { pts[0] } else { point(t0) });
    for (p, c) in pts.iter().zip(&cum) {
        if *c > t0 && *c < t1 {
            out.push(*p);
        }
    }
    out.push(if to >= 1.0 {
        pts[pts.len() - 1]
    } else {
        point(t1)
    });
    out
}

#[cfg(all(test, feature = "test-util"))]
mod tests {
    use super::*;
    use crate::routing::testgraph::{TestGraph, offset};
    use crate::routing::{LaneDir, Maneuver, ManeuverKind, Oneway, RoadClass, RoutingSection};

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

    fn req(origin: LonLat, destination: LonLat) -> RouteRequest {
        RouteRequest {
            origin,
            destination,
            route_type: RouteType::Fastest,
            tolls_allowed: true,
        }
    }

    fn run(bytes: &[u8], origin: LonLat, dest: LonLat) -> Route {
        let sec = RoutingSection::open(bytes).unwrap();
        route(&sec, &req(origin, dest), &mut SearchScratch::new()).expect("a route")
    }

    fn kinds(r: &Route) -> Vec<ManeuverKind> {
        r.maneuvers.iter().map(|m| m.kind).collect()
    }

    fn named(t: &mut TestGraph, e: usize, name: &str) {
        t.edge_mut(e).name = String::from(name);
    }

    #[test]
    fn depart_and_arrive_present() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(300.0, 0.0));
        let c = t.node_at(at(300.0, 300.0));
        t.way(a, b);
        t.way(b, c);
        let r = run(&t.build(), at(100.0, 10.0), at(310.0, 200.0));
        assert_eq!(kinds(&r), [ManeuverKind::Depart, ManeuverKind::Arrive]);
        assert!((r.length_m - 400.0).abs() < 1.0, "length {}", r.length_m);
        let sum: f64 = r.maneuvers.iter().map(|m| m.distance_to_next_m).sum();
        assert!((sum - r.length_m).abs() < 1.0);
        assert_eq!(r.maneuvers[0].shape_index, 0);
        assert_eq!(
            r.maneuvers[1].shape_index as usize,
            r.shape.len() - 1,
            "arrive at the last point"
        );
        assert_eq!(r.maneuvers[1].distance_to_next_m, 0.0);
        // 400 m at 30 km/h plus a left turn (8 s).
        assert!(
            (r.duration_s - 56.0).abs() < 0.2,
            "duration {}",
            r.duration_s
        );
        assert!(r.fuel_l > 0.0);
        assert!(!r.uses_tolls && !r.uses_motorway);
        assert_eq!(r.edges.len(), 2);
        // Shape: trimmed start, the corner, trimmed end.
        assert_eq!(r.shape.len(), 3);
    }

    #[test]
    fn single_edge_route() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(400.0, 0.0));
        t.way(a, b);
        let r = run(&t.build(), at(100.0, 5.0), at(300.0, 5.0));
        assert_eq!(r.edges.len(), 1);
        assert!((r.length_m - 200.0).abs() < 1.0);
        assert!((r.duration_s - 24.0).abs() < 0.1);
        assert_eq!(kinds(&r), [ManeuverKind::Depart, ManeuverKind::Arrive]);
        assert_eq!(r.shape.len(), 2);
        assert!((r.maneuvers[0].distance_to_next_m - r.length_m).abs() < 1e-6);
    }

    #[test]
    fn no_road_near_ends() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(400.0, 0.0));
        t.way(a, b);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut s = SearchScratch::new();
        let far = at(0.0, 5_000.0);
        let near = at(100.0, 5.0);
        assert_eq!(
            route(&sec, &req(far, near), &mut s),
            Err(RouteError::NoRoadNearOrigin)
        );
        assert_eq!(
            route(&sec, &req(near, far), &mut s),
            Err(RouteError::NoRoadNearDestination)
        );
        assert_eq!(
            route_choices(&sec, near, far, &mut s),
            Err(RouteError::NoRoadNearDestination)
        );
    }

    #[test]
    fn left_turn_named() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(200.0, 0.0));
        let c = t.node_at(at(400.0, 0.0));
        let d = t.node_at(at(200.0, 200.0));
        let ab = t.way(a, b);
        let bc = t.way(b, c);
        let bd = t.way(b, d);
        named(&mut t, ab, "Rue A");
        named(&mut t, bc, "Rue A");
        named(&mut t, bd, "Rue Blatin");
        let r = run(&t.build(), at(50.0, 5.0), at(205.0, 150.0));
        assert_eq!(
            kinds(&r),
            [
                ManeuverKind::Depart,
                ManeuverKind::Left,
                ManeuverKind::Arrive
            ]
        );
        assert_eq!(r.maneuvers[0].street, "Rue A");
        assert_eq!(r.maneuvers[1].street, "Rue Blatin");
        assert_eq!(r.maneuvers[2].street, "Rue Blatin");
        assert_eq!(r.maneuvers[1].shape_index, 1);
        assert!((r.maneuvers[0].distance_to_next_m - 150.0).abs() < 1.0);
        assert!((r.maneuvers[1].distance_to_next_m - 150.0).abs() < 1.0);
    }

    #[test]
    fn continue_only_when_name_changes_at_a_crossing() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(200.0, 0.0));
        let c = t.node_at(at(400.0, 0.0));
        let n = t.node_at(at(200.0, 200.0));
        let s = t.node_at(at(200.0, -200.0));
        let ab = t.way(a, b);
        let bc = t.way(b, c);
        t.way(b, n);
        t.way(b, s);
        named(&mut t, ab, "Rue A");
        named(&mut t, bc, "Rue B");
        let r = run(&t.build(), at(50.0, 5.0), at(350.0, 5.0));
        assert_eq!(
            kinds(&r),
            [
                ManeuverKind::Depart,
                ManeuverKind::Continue,
                ManeuverKind::Arrive
            ]
        );
        assert_eq!(r.maneuvers[1].street, "Rue B");

        // Same name: nothing to say at the crossing.
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(200.0, 0.0));
        let c = t.node_at(at(400.0, 0.0));
        let n = t.node_at(at(200.0, 200.0));
        let s = t.node_at(at(200.0, -200.0));
        t.way(a, b);
        t.way(b, c);
        t.way(b, n);
        t.way(b, s);
        let r = run(&t.build(), at(50.0, 5.0), at(350.0, 5.0));
        assert_eq!(kinds(&r), [ManeuverKind::Depart, ManeuverKind::Arrive]);
    }

    #[test]
    fn fork_keeps_right() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(200.0, 0.0));
        let c = t.node_at(at(400.0, 50.0));
        let d = t.node_at(at(400.0, -50.0));
        t.way(a, b);
        t.way(b, c);
        t.way(b, d);
        let r = run(&t.build(), at(50.0, 5.0), at(390.0, -50.0));
        assert_eq!(
            kinds(&r),
            [
                ManeuverKind::Depart,
                ManeuverKind::KeepRight,
                ManeuverKind::Arrive
            ]
        );
    }

    /// A fork at B: the route goes from A (west) to the branch ending at
    /// `taken`, the other branch ends at `other`. Lanes on A-B as given.
    fn fork(taken: LonLat, other: LonLat, lanes: Vec<u16>) -> Route {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(200.0, 0.0));
        let c = t.node_at(taken);
        let d = t.node_at(other);
        let ab = t.way(a, b);
        t.edge_mut(ab).lanes[0] = lanes;
        t.way(b, c);
        t.way(b, d);
        let dest = LonLat {
            lon: (taken.lon + at(200.0, 0.0).lon) / 2.0,
            lat: (taken.lat + at(200.0, 0.0).lat) / 2.0,
        };
        run(&t.build(), at(50.0, 5.0), dest)
    }

    fn active(m: &Maneuver) -> Vec<bool> {
        m.lanes.iter().map(|l| l.active).collect()
    }

    #[test]
    fn keep_on_straight_branch_marks_through_lanes() {
        // Straight on (bearing 90); the other branch leaves at about 110.
        let r = fork(
            at(600.0, 0.0),
            at(600.0, -150.0),
            vec![
                LaneDir::THROUGH,
                LaneDir::THROUGH,
                LaneDir::THROUGH | LaneDir::SLIGHT_RIGHT,
            ],
        );
        assert_eq!(r.maneuvers[1].kind, ManeuverKind::KeepLeft);
        assert_eq!(active(&r.maneuvers[1]), [true, true, true]);
    }

    #[test]
    fn keep_left_on_slight_branch() {
        // Taken branch at bearing 50 (slight left), the other at 75.
        let taken = at(200.0 + 306.4, 257.1);
        let other = at(200.0 + 386.4, 103.5);
        let r = fork(taken, other, vec![LaneDir::SLIGHT_LEFT, LaneDir::THROUGH]);
        assert_eq!(r.maneuvers[1].kind, ManeuverKind::KeepLeft);
        assert_eq!(active(&r.maneuvers[1]), [true, false]);
        // No slight-left lane: the through lanes serve the Keep.
        let r = fork(taken, other, vec![LaneDir::THROUGH, LaneDir::THROUGH]);
        assert_eq!(r.maneuvers[1].kind, ManeuverKind::KeepLeft);
        assert_eq!(active(&r.maneuvers[1]), [true, true]);
    }

    #[test]
    fn motorway_past_shallow_exit_gives_no_keep() {
        // Ruling R10: the A 10 continues; the link within 30 degrees is passed.
        let mut t = TestGraph::new();
        let m0 = t.node_at(at(0.0, 0.0));
        let m1 = t.node_at(at(1000.0, 0.0));
        let m2 = t.node_at(at(2000.0, 0.0));
        let x = t.node_at(at(1300.0, -100.0));
        let y = t.node_at(at(1600.0, -100.0));
        for (a, b) in [(m0, m1), (m1, m2)] {
            let e = t.way_class(a, b, RoadClass::Motorway);
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).speed_kmh = [130, 130];
            t.edge_mut(e).road_ref = String::from("A 10");
        }
        let link = t.way_class(m1, x, RoadClass::Motorway);
        t.edge_mut(link).link = true;
        t.edge_mut(link).oneway = Oneway::Forward;
        t.way(x, y);
        let r = run(&t.build(), at(500.0, 5.0), at(1500.0, 5.0));
        assert_eq!(r.edges.len(), 2);
        assert_eq!(kinds(&r), [ManeuverKind::Depart, ManeuverKind::Arrive]);
    }

    #[test]
    fn roundabout_third_exit() {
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
            t.node_at(at(0.0, -300.0)),
            t.node_at(at(300.0, 0.0)),
            t.node_at(at(0.0, 300.0)),
            t.node_at(at(-300.0, 0.0)),
        ];
        for i in 0..4 {
            let e = t.way(arms[i], ring[i]);
            named(&mut t, e, ["Sud", "Est", "Nord", "Ouest"][i]);
        }
        let r = run(&t.build(), at(5.0, -200.0), at(-200.0, 5.0));
        assert_eq!(
            kinds(&r),
            [
                ManeuverKind::Depart,
                ManeuverKind::Roundabout,
                ManeuverKind::Arrive
            ]
        );
        assert_eq!(r.maneuvers[1].roundabout_exit, 3);
        assert_eq!(r.maneuvers[1].street, "Ouest");
        let sum: f64 = r.maneuvers.iter().map(|m| m.distance_to_next_m).sum();
        assert!((sum - r.length_m).abs() < 1.0);
    }

    #[test]
    fn motorway_exit_and_merge() {
        let mut t = TestGraph::new();
        let m0 = t.node_at(at(0.0, 0.0));
        let m1 = t.node_at(at(1000.0, 0.0));
        let m2 = t.node_at(at(2000.0, 0.0));
        let x = t.node_at(at(1300.0, -200.0));
        let t0 = t.node_at(at(1000.0, -200.0));
        let t2 = t.node_at(at(2000.0, -200.0));
        for (a, b) in [(m0, m1), (m1, m2)] {
            let e = t.way_class(a, b, RoadClass::Motorway);
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).speed_kmh = [130, 130];
            t.edge_mut(e).road_ref = String::from("A 10");
        }
        let link = t.way_class(m1, x, RoadClass::Motorway);
        t.edge_mut(link).link = true;
        t.edge_mut(link).oneway = Oneway::Forward;
        t.edge_mut(link).speed_kmh = [50, 50];
        for (a, b) in [(t0, x), (x, t2)] {
            let e = t.way_class(a, b, RoadClass::Trunk);
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).speed_kmh = [90, 90];
            t.edge_mut(e).road_ref = String::from("N 20");
        }
        let r = run(&t.build(), at(500.0, 5.0), at(1700.0, -195.0));
        assert_eq!(
            kinds(&r),
            [
                ManeuverKind::Depart,
                ManeuverKind::ExitRight,
                ManeuverKind::Merge,
                ManeuverKind::Arrive
            ]
        );
        assert_eq!(r.maneuvers[0].road_ref, "A 10");
        assert_eq!(r.maneuvers[2].road_ref, "N 20");
        assert!(r.uses_motorway);
    }

    #[test]
    fn lanes_marked_active() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(200.0, 0.0));
        let c = t.node_at(at(400.0, 0.0));
        let d = t.node_at(at(200.0, -200.0));
        let e = t.node_at(at(200.0, 200.0));
        let ab = t.way(a, b);
        t.edge_mut(ab).lanes[0] = vec![
            LaneDir::LEFT,
            LaneDir::THROUGH,
            LaneDir::THROUGH | LaneDir::RIGHT,
        ];
        t.way(b, c);
        t.way(b, d);
        t.way(b, e);
        let r = run(&t.build(), at(50.0, 5.0), at(205.0, -150.0));
        assert_eq!(
            kinds(&r),
            [
                ManeuverKind::Depart,
                ManeuverKind::Right,
                ManeuverKind::Arrive
            ]
        );
        let lanes = &r.maneuvers[1].lanes;
        assert_eq!(lanes.len(), 3);
        assert_eq!(
            lanes.iter().map(|l| l.active).collect::<Vec<_>>(),
            [false, false, true]
        );
        assert_eq!(lanes[2].directions, LaneDir::THROUGH | LaneDir::RIGHT);
        assert!(r.maneuvers[0].lanes.is_empty());
    }

    #[test]
    fn speed_limit_spans() {
        let mut t = TestGraph::new();
        let n: Vec<usize> = (0..4)
            .map(|i| t.node_at(at(200.0 * i as f64, 0.0)))
            .collect();
        for (i, lim) in [50u8, 30, 0].into_iter().enumerate() {
            let e = t.way(n[i], n[i + 1]);
            t.edge_mut(e).speed_limit_kmh = [lim, lim];
        }
        let r = run(&t.build(), at(50.0, 5.0), at(550.0, 5.0));
        let limits: Vec<u8> = r.speed_limits.iter().map(|s| s.limit_kmh).collect();
        assert_eq!(limits, [50, 30, 0]);
        let idx: Vec<u32> = r.speed_limits.iter().map(|s| s.from_shape_index).collect();
        assert_eq!(idx, [0, 1, 2]);
        assert_eq!(r.shape.len(), 4);
    }

    /// Origin road, a fast toll road, a slow free detour and an exit road.
    fn toll_graph() -> Vec<u8> {
        let mut t = TestGraph::new();
        let o = t.node_at(at(0.0, 0.0));
        let a = t.node_at(at(200.0, 0.0));
        let b = t.node_at(at(2200.0, 0.0));
        let e = t.node_at(at(2400.0, 0.0));
        let c = t.node_at(at(200.0, 400.0));
        let d = t.node_at(at(2200.0, 400.0));
        t.way(o, a);
        let toll = t.way_class(a, b, RoadClass::Primary);
        t.edge_mut(toll).toll = true;
        t.edge_mut(toll).speed_kmh = [110, 110];
        t.way(a, c);
        t.way(c, d);
        t.way(d, b);
        t.way(b, e);
        t.build()
    }

    fn choices(bytes: &[u8], o: LonLat, d: LonLat) -> Vec<RouteCard> {
        let sec = RoutingSection::open(bytes).unwrap();
        route_choices(&sec, o, d, &mut SearchScratch::new()).expect("choices")
    }

    #[test]
    fn choices_merge_identical() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(300.0, 0.0));
        let c = t.node_at(at(600.0, 0.0));
        t.way(a, b);
        t.way(b, c);
        let cards = choices(&t.build(), at(100.0, 5.0), at(500.0, 5.0));
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].types, RouteType::ALL);
        assert_eq!(cards[0].route.route_type, RouteType::Fastest);
    }

    #[test]
    fn toll_card_hidden() {
        let cards = choices(&toll_graph(), at(100.0, 5.0), at(2300.0, 5.0));
        assert_eq!(cards.len(), 2);
        assert!(cards[0].types.contains(&RouteType::Fastest));
        assert!(cards[0].route.uses_tolls);
        assert_eq!(cards[1].types, [RouteType::NoTolls]);
        assert!(!cards[1].route.uses_tolls);

        let (shown, hidden) = visible_cards(&cards, false);
        assert_eq!(hidden, 1);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].types, [RouteType::NoTolls]);

        let (shown, hidden) = visible_cards(&cards, true);
        assert_eq!((shown.len(), hidden), (2, 0));
    }

    #[test]
    fn choices_skip_failed_types() {
        // The only road is a toll road: every type but NoTolls finds it.
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(600.0, 0.0));
        let e = t.way_class(a, b, RoadClass::Primary);
        t.edge_mut(e).toll = true;
        let cards = choices(&t.build(), at(100.0, 5.0), at(500.0, 5.0));
        assert_eq!(cards.len(), 1);
        assert!(!cards[0].types.contains(&RouteType::NoTolls));
        assert_eq!(cards[0].types.len(), 5);
    }

    fn grid() -> Vec<u8> {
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
        t.build()
    }

    #[test]
    fn durations_comparable() {
        for (bytes, o, d) in [
            (toll_graph(), at(100.0, 5.0), at(2300.0, 5.0)),
            (grid(), at(0.0, 140.0), at(800.0, 140.0)),
            (grid(), at(380.0, 610.0), at(5.0, 50.0)),
        ] {
            let cards = choices(&bytes, o, d);
            let fastest = cards
                .iter()
                .find(|c| c.types.contains(&RouteType::Fastest))
                .expect("fastest card");
            for c in &cards {
                assert!(
                    fastest.route.duration_s <= c.route.duration_s + 1.0,
                    "{:?} faster than fastest",
                    c.types
                );
            }
        }
        // The grid has more than one choice.
        assert!(choices(&grid(), at(0.0, 140.0), at(800.0, 140.0)).len() > 1);
    }
}
