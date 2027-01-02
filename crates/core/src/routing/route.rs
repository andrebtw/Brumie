// SPDX-License-Identifier: GPL-3.0-or-later
//! Route assembly: from a searched [`Path`] to a [`Route`] with totals, shape,
//! maneuvers and speed limits, plus the route choice cards.
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::costing::{
    Costing, RouteOptions, RouteType, fuel_l, fuel_penalty_l, time_penalty_s, travel_time_s,
};
use super::maneuver::{Maneuver, ManeuverKind, PathEdge, at_node, lanes_for};
use super::search::{Path, RouteError, SearchScratch, find_path, frac, haversine_m};
use super::snap::{Nearby, PathLocation, nearby};
use super::source::{Graph, RoutingSource};
use super::tile::{EdgeInfo, GraphId, RoadClass};
use crate::geo::LonLat;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteRequest {
    pub origin: LonLat,
    pub destination: LonLat,
    pub route_type: RouteType,
    pub options: RouteOptions,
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
    /// One per edge of `edges`: the shape index where that edge's driven
    /// part starts (0 for the first).
    pub edge_shape_index: Vec<u32>,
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
/// route. A reroute while driving uses [`reroute`] (it knows the heading).
///
/// No road within [`SNAP_RADIUS_M`](super::snap::SNAP_RADIUS_M) of an end
/// gives [`RouteError::NoRoadNearOrigin`] or
/// [`RouteError::NoRoadNearDestination`]. Roads near the destination that
/// the options forbid (tolls, motorways) give [`RouteError::NoRoute`] at once,
/// without a search; an origin on such a road is left by its first allowed
/// exit (see [`Nearby::origin`]).
pub fn route(
    src: &dyn RoutingSource,
    req: &RouteRequest,
    scratch: &mut SearchScratch,
) -> Result<Route, RouteError> {
    let mut g = Graph::new(src);
    let ends = snap_ends(&mut g, req.origin, req.destination)?;
    route_snapped(&mut g, &ends, None, req.route_type, req.options, scratch)
}

/// Like [`route`], from the car's position `from` while it drives with
/// heading `bearing_deg` (degrees clockwise from north): the origin prefers
/// edges in the direction of travel ([`Nearby::origin_heading`]). Without a
/// bearing, or with one that is not finite, the origin is
/// [`Nearby::origin`]'s.
pub fn reroute(
    src: &dyn RoutingSource,
    from: LonLat,
    bearing_deg: Option<f32>,
    destination: LonLat,
    t: RouteType,
    options: RouteOptions,
    scratch: &mut SearchScratch,
) -> Result<Route, RouteError> {
    let mut g = Graph::new(src);
    let ends = snap_ends(&mut g, from, destination)?;
    route_snapped(&mut g, &ends, bearing_deg, t, options, scratch)
}

/// A route that starts at the very start (fraction 0) of `edge`: the search
/// is seeded with that edge only. Pre-computed reroutes use it for the
/// wrong exits at a junction. An edge the options forbid (a toll link
/// with tolls off) is escaped to its first allowed exit, as for an origin on
/// a forbidden road.
pub fn route_from_edge(
    src: &dyn RoutingSource,
    edge: GraphId,
    destination: LonLat,
    t: RouteType,
    options: RouteOptions,
    scratch: &mut SearchScratch,
) -> Result<Route, RouteError> {
    let mut g = Graph::new(src);
    let d = nearby(&mut g, destination);
    if d.is_empty() {
        return Err(RouteError::NoRoadNearDestination);
    }
    let costing = Costing::new(t, options);
    let dest = d.destination(&mut g, &costing);
    if dest.is_empty() {
        return Err(RouteError::NoRoute);
    }
    let origin = [PathLocation {
        edge,
        fraction: 0.0,
        penalty_m: 0.0,
    }];
    let path = find_path(&mut g, &origin, &dest, &costing, scratch)?;
    assemble(&mut g, &path, t)
}

/// Two ends this close (m) are the same spot: a trip between them does not
/// drive.
const SAME_SPOT_M: f64 = 5.0;

/// The roads near both ends of a trip.
struct Ends {
    origin: Nearby,
    dest: Nearby,
    /// The ends are at most [`SAME_SPOT_M`] apart.
    same_spot: bool,
}

fn snap_ends(g: &mut Graph, origin: LonLat, destination: LonLat) -> Result<Ends, RouteError> {
    let o = nearby(g, origin);
    if o.is_empty() {
        return Err(RouteError::NoRoadNearOrigin);
    }
    let d = nearby(g, destination);
    if d.is_empty() {
        return Err(RouteError::NoRoadNearDestination);
    }
    Ok(Ends {
        origin: o,
        dest: d,
        same_spot: haversine_m(origin, destination) <= SAME_SPOT_M,
    })
}

/// Without a heading, a trip to the same spot starts on the road it ends
/// on. [`Nearby::origin`] may choose another one, further away: it wants a
/// road that leads out, and the trip would drive a loop between the two.
fn route_snapped(
    g: &mut Graph,
    ends: &Ends,
    bearing_deg: Option<f32>,
    t: RouteType,
    options: RouteOptions,
    scratch: &mut SearchScratch,
) -> Result<Route, RouteError> {
    let costing = Costing::new(t, options);
    let d = ends.dest.destination(g, &costing);
    let o = match bearing_deg.filter(|b| b.is_finite()) {
        Some(b) => ends.origin.origin_heading(g, &costing, b),
        // The nearest road the destination takes, in both directions.
        None if ends.same_spot => d.iter().filter(|l| l.penalty_m == 0.0).copied().collect(),
        None => ends.origin.origin(g, &costing),
    };
    if o.is_empty() || d.is_empty() {
        return Err(RouteError::NoRoute);
    }
    let path = find_path(g, &o, &d, &costing, scratch)?;
    assemble(g, &path, t)
}

/// Two routes are one choice when the edges both drive cover at least this
/// share of the longer one's length.
pub const SAME_ROUTE_SHARE: f64 = 0.95;

/// Adds `route` as a card of its own, or `t` to the first card it nearly
/// repeats ([`SAME_ROUTE_SHARE`], and both use tolls or neither does). The
/// card keeps its first route.
pub fn add_choice(cards: &mut Vec<RouteCard>, t: RouteType, route: Route) {
    match cards.iter_mut().find(|c| nearly_same(&c.route, &route)) {
        Some(c) => c.types.push(t),
        None => cards.push(RouteCard {
            types: vec![t],
            route,
        }),
    }
}

fn nearly_same(a: &Route, b: &Route) -> bool {
    if a.uses_tolls != b.uses_tolls {
        return false;
    }
    let (la, lb) = (driven_m(a), driven_m(b));
    let total = |l: &[f64]| l.iter().sum::<f64>();
    let (long, long_m, short, short_m) = if total(&la) >= total(&lb) {
        (a, &la, b, &lb)
    } else {
        (b, &lb, a, &la)
    };
    let mut on_short: BTreeMap<GraphId, f64> = BTreeMap::new();
    for (&e, &m) in short.edges.iter().zip(short_m) {
        *on_short.entry(e).or_default() += m;
    }
    // An edge both drive counts for no more than the shorter route drives of
    // it: one may end part way along an edge the other passes through.
    let shared: f64 = long
        .edges
        .iter()
        .zip(long_m)
        .filter_map(|(e, &m)| on_short.get(e).map(|&s| m.min(s)))
        .sum();
    shared >= SAME_ROUTE_SHARE * total(long_m)
}

/// Metres of `shape` driven on each edge of `edges`.
fn driven_m(r: &Route) -> Vec<f64> {
    let last = r.shape.len().saturating_sub(1);
    let at = |k: usize| {
        r.edge_shape_index
            .get(k)
            .map_or(last, |&i| (i as usize).min(last))
    };
    (0..r.edges.len())
        .map(|k| {
            r.shape
                .get(at(k)..=at(k + 1))
                .map_or(0.0, |s| s.windows(2).map(|w| haversine_m(w[0], w[1])).sum())
        })
        .collect()
}

/// Routes type by type in [`RouteType::ALL`] order, all with the toggles in
/// `options`, each handed to `on` as it is found; stops when `on` returns
/// false. `Err` only when an end has no road near it: a type that finds no
/// route hands its error to `on`. After [`RouteError::NoRoute`] the other
/// types are not searched: the options alone say which roads are allowed, so
/// they would find none either, after a full search each.
/// [`RouteError::SearchLimit`] depends on the type and stops nothing.
pub fn route_choices_with(
    src: &dyn RoutingSource,
    origin: LonLat,
    destination: LonLat,
    options: RouteOptions,
    scratch: &mut SearchScratch,
    on: &mut dyn FnMut(RouteType, Result<Route, RouteError>) -> bool,
) -> Result<(), RouteError> {
    let mut g = Graph::new(src);
    let ends = snap_ends(&mut g, origin, destination)?;
    for t in RouteType::ALL {
        let found = route_snapped(&mut g, &ends, None, t, options, scratch);
        let no_way = matches!(found, Err(RouteError::NoRoute));
        if !on(t, found) || no_way {
            break;
        }
    }
    Ok(())
}

/// The cards of [`route_choices_with`], folded with [`add_choice`]: cards
/// come in the order their first type has in [`RouteType::ALL`], and so do
/// the types on a card. A type that finds no route is left out; the error
/// (the first type's) only comes back when every type fails.
pub fn route_choices(
    src: &dyn RoutingSource,
    origin: LonLat,
    destination: LonLat,
    options: RouteOptions,
    scratch: &mut SearchScratch,
) -> Result<Vec<RouteCard>, RouteError> {
    let mut cards: Vec<RouteCard> = Vec::with_capacity(RouteType::ALL.len());
    let mut first_err = None;
    route_choices_with(
        src,
        origin,
        destination,
        options,
        scratch,
        &mut |t, found| {
            match found {
                Ok(r) => add_choice(&mut cards, t, r),
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
            true
        },
    )?;
    if cards.is_empty() {
        Err(first_err.unwrap_or(RouteError::NoRoute))
    } else {
        Ok(cards)
    }
}

/// Builds the [`Route`] of `path`.
///
/// * Partial edges count for their driven fraction (`1 - start_fraction` on
///   the first edge, `end_fraction` on the last, the difference when both are
///   the same edge) in length, travel time and fuel.
/// * Each node between two edges adds [`time_penalty_s`] and
///   [`fuel_penalty_l`] for its turn and signals, as the search does, so a
///   Fastest route's `duration_s` is its search cost minus the destination
///   candidate's [`Costing::snap_penalty`]: that penalty ranks candidates
///   and is not driving time, so it is left out.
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
        edge_shape_index: Vec::with_capacity(n),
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
    // The edge each maneuver's street comes from (the exit road for a
    // roundabout); `toward` looks past it.
    let mut street_edges: Vec<usize> = Vec::new();
    let first = &edges[0];
    r.maneuvers
        .push(maneuver(ManeuverKind::Depart, 0, &first.info, 0));
    at_m.push(0.0);
    street_edges.push(0);

    for (k, e) in edges.iter().enumerate() {
        let from = if k == 0 { f0 } else { 0.0 };
        let to = if k == n - 1 { f1 } else { 1.0 };
        let part = to - from;
        r.length_m += f64::from(e.rec.length_m) * part;
        r.duration_s += f64::from(travel_time_s(&e.rec)) * part;
        r.fuel_l += f64::from(fuel_l(&e.rec)) * part;
        // A toll edge driven for 0 m (the route starts at its end or ends at
        // its start) does not make the route a toll route.
        r.uses_tolls |= e.rec.toll && f64::from(e.rec.length_m) * part > 0.0;
        r.uses_motorway |= e.rec.class == RoadClass::Motorway;

        let start_index = index(r.shape.len().saturating_sub(1));
        r.edge_shape_index.push(start_index);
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
                m.edge_index = index(k + 1);
                m.roundabout_turn_deg = step.roundabout_turn_deg;
                m.lanes = lanes_for(&e.info, kind, step.turn);
                r.maneuvers.push(m);
                at_m.push(r.length_m);
                street_edges.push(step.street_edge.min(n - 1));
            }
        }
    }

    let last = &edges[n - 1];
    let last_index = index(r.shape.len().saturating_sub(1));
    r.maneuvers
        .push(maneuver(ManeuverKind::Arrive, last_index, &last.info, 0));
    if let Some(m) = r.maneuvers.last_mut() {
        m.edge_index = index(n - 1);
    }
    street_edges.push(n - 1);
    at_m.push(r.length_m);
    for (i, m) in r.maneuvers.iter_mut().enumerate() {
        if let (Some(a), Some(b)) = (at_m.get(i), at_m.get(i + 1)) {
            m.distance_to_next_m = (b - a).max(0.0);
        }
    }
    // `toward`: for a maneuver with no name and no ref, the first road after
    // its street's edge that has one, not looking past the next maneuver's
    // edge.
    for i in 0..r.maneuvers.len() {
        let m = &r.maneuvers[i];
        if !m.street.is_empty() || !m.road_ref.is_empty() {
            continue;
        }
        let from = street_edges
            .get(i)
            .copied()
            .unwrap_or(m.edge_index as usize);
        let to = r
            .maneuvers
            .get(i + 1)
            .map_or(from, |next| (next.edge_index as usize).max(from));
        let toward = edges
            .iter()
            .take(to + 1)
            .skip(from + 1)
            .find_map(|e| {
                if !e.info.name.is_empty() {
                    Some(e.info.name)
                } else if !e.info.road_ref.is_empty() {
                    Some(e.info.road_ref)
                } else {
                    None
                }
            })
            .map(String::from)
            .unwrap_or_default();
        r.maneuvers[i].toward = toward;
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
        roundabout_turn_deg: None,
        lanes: Vec::new(),
        edge_index: 0,
        toward: String::new(),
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
    use crate::routing::{
        LaneDir, Maneuver, ManeuverKind, Oneway, PathLocation, RoadClass, RoutingSection,
    };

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
            options: RouteOptions::ALLOW_ALL,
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

    /// A street of 60 edges 60 m south of [`at`]`(0, 0)`, with a one-way lane
    /// from its west end that passes 5 m north of it and ends there: a trap
    /// for a route's origin.
    fn street_and_lane() -> Vec<u8> {
        let mut t = TestGraph::new();
        let west = t.node_at(at(-300.0, -60.0));
        let mut last = west;
        for i in 1..=60 {
            let n = t.node_at(at(-300.0 + 10.0 * f64::from(i), -60.0));
            t.way(last, n);
            last = n;
        }
        let end = t.node_at(at(20.0, 5.0));
        let lane = t.way(west, end);
        t.edge_mut(lane).shape = vec![at(-300.0, 5.0)];
        t.edge_mut(lane).oneway = Oneway::Forward;
        t.build()
    }

    #[test]
    fn a_trip_to_the_same_spot_does_not_drive() {
        let bytes = street_and_lane();
        let r = run(&bytes, at(0.0, 0.0), at(0.0, 0.0));
        assert!(r.length_m < 1.0, "a loop of {:.0} m", r.length_m);
        assert_eq!(kinds(&r), [ManeuverKind::Depart, ManeuverKind::Arrive]);
        // 3 m away is still the same spot.
        let r = run(&bytes, at(0.0, 0.0), at(-3.0, 1.0));
        assert!(r.length_m < 1.0, "a loop of {:.0} m", r.length_m);

        // Beside a motorway with a street near: a destination is reached by
        // the street, which the motorway does not lead to.
        let mut t = TestGraph::new();
        let nodes: Vec<usize> = (0..60)
            .map(|i| t.node_at(at(100.0 * f64::from(i) - 500.0, 5.0)))
            .collect();
        for w in nodes.windows(2) {
            let e = t.way_class(w[0], w[1], RoadClass::Motorway);
            t.edge_mut(e).oneway = Oneway::Forward;
        }
        let (a, b) = (t.node_at(at(-50.0, -20.0)), t.node_at(at(50.0, -20.0)));
        t.way(a, b);
        t.way(nodes[59], a);
        let r = run(&t.build(), at(0.0, 0.0), at(0.0, 0.0));
        assert!(r.length_m < 1.0, "a loop of {:.0} m", r.length_m);
    }

    /// A trip that leaves the trap still starts on the road that leads out.
    /// One to a place in it, 15 m on along the lane, stays on the lane.
    #[test]
    fn a_real_trip_still_starts_outside_the_trap() {
        let bytes = street_and_lane();
        let r = run(&bytes, at(0.0, 0.0), at(200.0, -65.0));
        assert!((r.length_m - 200.0).abs() < 1.0, "{:.0} m", r.length_m);
        let r = run(&bytes, at(0.0, 0.0), at(15.0, 0.0));
        assert!((r.length_m - 15.0).abs() < 1.0, "{:.0} m", r.length_m);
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
            route_choices(&sec, near, far, RouteOptions::ALLOW_ALL, &mut s),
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
        assert_eq!(r.maneuvers[1].roundabout_turn_deg, Some(-90));
        assert_eq!(r.maneuvers[0].roundabout_turn_deg, None);
        assert_eq!(r.maneuvers[1].street, "Ouest");
        let sum: f64 = r.maneuvers.iter().map(|m| m.distance_to_next_m).sum();
        assert!((sum - r.length_m).abs() < 1.0);
    }

    /// The exit's direction is the road's, not that of the short curve
    /// leaving the ring, and its number says nothing about it: here the first
    /// exit goes straight on.
    #[test]
    fn roundabout_turn_is_the_direction_of_the_roads() {
        let mut t = TestGraph::new();
        // Entered beside the south, left beside the north, as real roads do.
        let ring = [
            t.node_at(at(-5.0, -29.0)),
            t.node_at(at(12.0, 27.0)),
            t.node_at(at(-30.0, 0.0)),
        ];
        for i in 0..3 {
            let e = t.way(ring[i], ring[(i + 1) % 3]);
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).roundabout = true;
        }
        let south = t.node_at(at(0.0, -300.0));
        let near_south = t.node_at(at(0.0, -37.0));
        t.way(south, near_south);
        t.way(near_south, ring[0]);
        // Leaves toward the north-east, then the road turns out to go north,
        // and further on east: too sharp a bend to count.
        let bend = t.node_at(at(18.0, 34.0));
        let north = t.node_at(at(10.0, 60.0));
        let east = t.node_at(at(400.0, 60.0));
        t.way(ring[1], bend);
        t.way(bend, north);
        t.way(north, east);
        let west = t.node_at(at(-300.0, 0.0));
        t.way(ring[2], west);
        let bytes = t.build();
        let r = run(&bytes, at(2.0, -200.0), at(300.0, 62.0));
        let m = roundabout_maneuver(&r);
        assert_eq!(m.roundabout_exit, 1);
        let turn = m.roundabout_turn_deg.expect("a direction");
        assert!(turn.abs() <= 25, "{turn}: straight on");
        let r = run(&bytes, at(2.0, -200.0), at(-200.0, 2.0));
        let m = roundabout_maneuver(&r);
        assert_eq!(m.roundabout_exit, 2);
        let turn = m.roundabout_turn_deg.expect("a direction");
        assert!((-105..=-75).contains(&turn), "{turn}: left");
    }

    /// On a big ring the exit road leaves at a slant: it counts where it goes,
    /// not how it leaves.
    #[test]
    fn roundabout_turn_on_a_big_ring() {
        let mut t = TestGraph::new();
        // 60 m around, a node every 20 degrees, anticlockwise from the south.
        let on = |deg: f64, m: f64| {
            let a = deg.to_radians();
            at(m * a.sin(), -m * a.cos())
        };
        let ring: Vec<_> = (0..18)
            .map(|i| t.node_at(on(f64::from(i) * 20.0, 60.0)))
            .collect();
        for i in 0..18 {
            let e = t.way(ring[i], ring[(i + 1) % 18]);
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).roundabout = true;
        }
        let south = t.node_at(on(0.0, 300.0));
        t.way(south, ring[0]);
        // Straight on, but it leaves the ring 40 degrees earlier.
        let near = t.node_at(on(178.0, 102.0));
        let north = t.node_at(on(180.0, 400.0));
        t.way(ring[7], near);
        t.way(near, north);
        let r = run(&t.build(), on(1.0, 200.0), on(179.0, 300.0));
        let turn = roundabout_maneuver(&r).roundabout_turn_deg.unwrap();
        assert!(turn.abs() <= 15, "{turn}: straight on");
    }

    /// Part of a ring has no center: the roads' directions are compared.
    #[test]
    fn roundabout_turn_without_a_closed_ring() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, -30.0));
        let b = t.node_at(at(30.0, 0.0));
        let e = t.way(a, b);
        t.edge_mut(e).oneway = Oneway::Forward;
        t.edge_mut(e).roundabout = true;
        let south = t.node_at(at(0.0, -300.0));
        let east = t.node_at(at(300.0, 0.0));
        t.way(south, a);
        t.way(b, east);
        let r = run(&t.build(), at(2.0, -200.0), at(200.0, 2.0));
        assert_eq!(roundabout_maneuver(&r).roundabout_turn_deg, Some(90));
    }

    #[test]
    fn edge_shape_index_marks_each_edge_start() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(300.0, 0.0));
        let c = t.node_at(at(300.0, 300.0));
        let d = t.node_at(at(600.0, 300.0));
        t.way(a, b);
        t.way(b, c);
        t.way(c, d);
        let r = run(&t.build(), at(50.0, 5.0), at(550.0, 305.0));
        assert_eq!(r.edges.len(), 3);
        assert_eq!(r.edge_shape_index.len(), r.edges.len());
        assert_eq!(r.edge_shape_index[0], 0);
        assert!(r.edge_shape_index.windows(2).all(|w| w[0] <= w[1]));
        let corners = [at(300.0, 0.0), at(300.0, 300.0)];
        for k in 1..3 {
            let p = r.shape[r.edge_shape_index[k] as usize];
            assert!(
                haversine_m(p, corners[k - 1]) < 1.0,
                "edge {k} does not start at its node"
            );
        }
    }

    #[test]
    fn maneuver_edge_index_points_after_the_node() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(200.0, 0.0));
        let c = t.node_at(at(200.0, -200.0));
        let d = t.node_at(at(400.0, 0.0));
        let ab = t.way(a, b);
        let bc = t.way(b, c);
        let bd = t.way(b, d);
        named(&mut t, ab, "Rue A");
        named(&mut t, bd, "Rue A");
        named(&mut t, bc, "Rue B");
        let r = run(&t.build(), at(50.0, 5.0), at(205.0, -150.0));
        assert_eq!(r.maneuvers[0].edge_index, 0);
        let m = r
            .maneuvers
            .iter()
            .find(|m| m.kind == ManeuverKind::Right)
            .unwrap_or_else(|| panic!("a right turn, got {:?}", kinds(&r)));
        let k = m.edge_index as usize;
        assert_eq!(k, 1);
        assert_eq!(r.edge_shape_index[k], m.shape_index);
        assert_eq!(
            r.maneuvers.last().unwrap().edge_index as usize,
            r.edges.len() - 1
        );
    }

    fn exit_graph(second_link_named: &str, final_name: &str, final_ref: &str) -> Route {
        let mut t = TestGraph::new();
        let m0 = t.node_at(at(0.0, 0.0));
        let m1 = t.node_at(at(1000.0, 0.0));
        let m2 = t.node_at(at(2000.0, 0.0));
        let x1 = t.node_at(at(1200.0, -100.0));
        let x2 = t.node_at(at(1400.0, -200.0));
        let t2 = t.node_at(at(1900.0, -200.0));
        for (a, b) in [(m0, m1), (m1, m2)] {
            let e = t.way_class(a, b, RoadClass::Motorway);
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).speed_kmh = [130, 130];
            t.edge_mut(e).road_ref = String::from("A 10");
        }
        for (a, b) in [(m1, x1), (x1, x2)] {
            let e = t.way_class(a, b, RoadClass::Motorway);
            t.edge_mut(e).link = true;
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).speed_kmh = [50, 50];
            t.edge_mut(e).name = String::from(second_link_named);
        }
        let e = t.way_class(x2, t2, RoadClass::Trunk);
        t.edge_mut(e).oneway = Oneway::Forward;
        t.edge_mut(e).speed_kmh = [90, 90];
        t.edge_mut(e).name = String::from(final_name);
        t.edge_mut(e).road_ref = String::from(final_ref);
        run(&t.build(), at(500.0, 5.0), at(1800.0, -195.0))
    }

    #[test]
    fn unnamed_link_points_toward_next_named_road() {
        let r = exit_graph("", "Avenue X", "");
        let m = r
            .maneuvers
            .iter()
            .find(|m| m.kind == ManeuverKind::ExitRight)
            .expect("an exit");
        assert_eq!(m.street, "");
        assert_eq!(m.road_ref, "");
        assert_eq!(m.toward, "Avenue X");
    }

    #[test]
    fn toward_uses_ref_when_unnamed() {
        let r = exit_graph("", "", "D2089");
        let m = r
            .maneuvers
            .iter()
            .find(|m| m.kind == ManeuverKind::ExitRight)
            .expect("an exit");
        assert_eq!(m.toward, "D2089");
    }

    fn ring_graph(ring_name: &str, far_name: &str, far_ref: &str) -> Route {
        // Anticlockwise ring named "Place X"; arrive from the south, leave west
        // by an unnamed link, then a road beyond.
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
            t.edge_mut(e).name = String::from(ring_name);
        }
        let south = t.node_at(at(0.0, -300.0));
        let e = t.way(south, ring[0]);
        named(&mut t, e, "Sud");
        let link = t.node_at(at(-100.0, 0.0));
        let far = t.node_at(at(-400.0, 0.0));
        t.way(ring[3], link);
        let e = t.way(link, far);
        t.edge_mut(e).name = String::from(far_name);
        t.edge_mut(e).road_ref = String::from(far_ref);
        run(&t.build(), at(5.0, -200.0), at(-300.0, 5.0))
    }

    fn roundabout_maneuver(r: &Route) -> &Maneuver {
        r.maneuvers
            .iter()
            .find(|m| m.kind == ManeuverKind::Roundabout)
            .expect("a roundabout maneuver")
    }

    #[test]
    fn roundabout_toward_skips_the_ring() {
        let r = ring_graph("Place X", "Avenue Y", "");
        let m = roundabout_maneuver(&r);
        assert_eq!(m.street, "");
        assert_eq!(m.toward, "Avenue Y");
    }

    #[test]
    fn roundabout_toward_uses_ref_after_exit() {
        let r = ring_graph("", "", "D 2089");
        let m = roundabout_maneuver(&r);
        assert_eq!(m.toward, "D 2089");
    }

    #[test]
    fn named_street_has_no_toward() {
        let r = exit_graph("Bretelle", "Avenue X", "");
        for m in &r.maneuvers {
            if !m.street.is_empty() {
                assert_eq!(m.toward, "");
            }
        }
        let m = r
            .maneuvers
            .iter()
            .find(|m| m.kind == ManeuverKind::ExitRight)
            .expect("an exit");
        assert_eq!(m.street, "Bretelle");
        assert_eq!(m.toward, "");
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
    /// Origin road, a fast 110 km/h shortcut of `class` (a toll road when
    /// `toll`), a slow free detour and an exit road.
    fn shortcut_graph(class: RoadClass, toll: bool) -> Vec<u8> {
        let mut t = TestGraph::new();
        let o = t.node_at(at(0.0, 0.0));
        let a = t.node_at(at(200.0, 0.0));
        let b = t.node_at(at(2200.0, 0.0));
        let e = t.node_at(at(2400.0, 0.0));
        let c = t.node_at(at(200.0, 400.0));
        let d = t.node_at(at(2200.0, 400.0));
        t.way(o, a);
        let fast = t.way_class(a, b, class);
        t.edge_mut(fast).toll = toll;
        t.edge_mut(fast).speed_kmh = [110, 110];
        t.way(a, c);
        t.way(c, d);
        t.way(d, b);
        t.way(b, e);
        t.build()
    }

    /// The shortcut is a primary toll road.
    fn toll_graph() -> Vec<u8> {
        shortcut_graph(RoadClass::Primary, true)
    }

    /// The shortcut is a free motorway.
    fn motorway_graph() -> Vec<u8> {
        shortcut_graph(RoadClass::Motorway, false)
    }

    const TOLLS_OFF: RouteOptions = RouteOptions {
        tolls_allowed: false,
        highways_allowed: true,
    };
    const HIGHWAYS_OFF: RouteOptions = RouteOptions {
        tolls_allowed: true,
        highways_allowed: false,
    };
    const ALL: RouteOptions = RouteOptions::ALLOW_ALL;

    fn choices(bytes: &[u8], o: LonLat, d: LonLat, options: RouteOptions) -> Vec<RouteCard> {
        let sec = RoutingSection::open(bytes).unwrap();
        route_choices(&sec, o, d, options, &mut SearchScratch::new()).expect("choices")
    }

    #[test]
    fn choices_merge_identical() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(300.0, 0.0));
        let c = t.node_at(at(600.0, 0.0));
        t.way(a, b);
        t.way(b, c);
        let cards = choices(&t.build(), at(100.0, 5.0), at(500.0, 5.0), ALL);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].types, RouteType::ALL);
        assert_eq!(cards[0].route.route_type, RouteType::Fastest);
    }

    #[test]
    fn tolls_on_keeps_toll_route() {
        let cards = choices(&toll_graph(), at(100.0, 5.0), at(2300.0, 5.0), ALL);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].types, RouteType::ALL);
        assert!(cards[0].route.uses_tolls);
    }

    #[test]
    fn tolls_off_recomputes_every_type() {
        let cards = choices(&toll_graph(), at(100.0, 5.0), at(2300.0, 5.0), TOLLS_OFF);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].types, RouteType::ALL);
        assert!(!cards[0].route.uses_tolls);
        assert_eq!(cards[0].route.route_type, RouteType::Fastest);
    }

    #[test]
    fn highways_on_keeps_motorway_route() {
        let cards = choices(&motorway_graph(), at(100.0, 5.0), at(2300.0, 5.0), ALL);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].types, RouteType::ALL);
        assert!(cards[0].route.uses_motorway);
    }

    #[test]
    fn highways_off_recomputes_every_type() {
        let cards = choices(
            &motorway_graph(),
            at(100.0, 5.0),
            at(2300.0, 5.0),
            HIGHWAYS_OFF,
        );
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].types, RouteType::ALL);
        assert!(!cards[0].route.uses_motorway);
        // The toll setting does not touch a free motorway.
        let cards = choices(
            &motorway_graph(),
            at(100.0, 5.0),
            at(2300.0, 5.0),
            TOLLS_OFF,
        );
        assert_eq!(cards.len(), 1);
        assert!(cards[0].route.uses_motorway);
    }

    #[test]
    fn choices_skip_failed_types() {
        // Every type has the same toggles, so only the search limit can fail
        // one type and not another: find a cap that does.
        let bytes = grid();
        let sec = RoutingSection::open(&bytes).unwrap();
        let (o, d) = (at(0.0, 140.0), at(800.0, 140.0));
        let mut errors = Vec::new();
        let cap = (1..200)
            .find(|&cap| {
                errors.clear();
                route_choices_with(
                    &sec,
                    o,
                    d,
                    ALL,
                    &mut SearchScratch::with_cap(cap),
                    &mut |t, r| {
                        if r.is_err() {
                            errors.push(t);
                        }
                        true
                    },
                )
                .expect("both ends have a road");
                !errors.is_empty() && errors.len() < RouteType::ALL.len()
            })
            .expect("a cap where only some types fail");
        let cards = route_choices(&sec, o, d, ALL, &mut SearchScratch::with_cap(cap))
            .expect("the other types");
        let found: usize = cards.iter().map(|c| c.types.len()).sum();
        assert_eq!(found, RouteType::ALL.len() - errors.len());
        assert!(
            cards
                .iter()
                .all(|c| !c.types.iter().any(|t| errors.contains(t)))
        );
        // The error comes back only when every type fails.
        assert_eq!(
            route_choices(&sec, o, d, ALL, &mut SearchScratch::with_cap(0)),
            Err(RouteError::SearchLimit)
        );
    }

    /// A route of one edge per `(id, metres)`, heading east.
    fn fake(edges: &[(u32, f64)], uses_tolls: bool) -> Route {
        let mut shape = vec![at(0.0, 0.0)];
        let mut east = 0.0;
        for &(_, m) in edges {
            east += m;
            shape.push(at(east, 0.0));
        }
        Route {
            route_type: RouteType::Fastest,
            edges: edges
                .iter()
                .map(|&(index, _)| GraphId {
                    level: 2,
                    tile: 0,
                    index,
                })
                .collect(),
            edge_shape_index: (0..edges.len()).map(index).collect(),
            shape,
            length_m: east,
            duration_s: 0.0,
            fuel_l: 0.0,
            uses_tolls,
            uses_motorway: false,
            maneuvers: Vec::new(),
            speed_limits: Vec::new(),
        }
    }

    /// Two 20-edge, 4 km routes that differ only in edge 10, `detour_m` long.
    fn pair(detour_m: f64, second_tolls: bool) -> (Route, Route) {
        let other_m = (4000.0 - detour_m) / 19.0;
        let edges = |detour: u32| -> Vec<(u32, f64)> {
            (0..20)
                .map(|i| {
                    if i == 10 {
                        (detour, detour_m)
                    } else {
                        (i, other_m)
                    }
                })
                .collect()
        };
        (fake(&edges(10), false), fake(&edges(100), second_tolls))
    }

    fn folded(a: &Route, b: &Route) -> Vec<RouteCard> {
        let mut cards = Vec::new();
        add_choice(&mut cards, RouteType::Fastest, a.clone());
        add_choice(&mut cards, RouteType::Eco, b.clone());
        cards
    }

    #[test]
    fn routes_sharing_95_percent_merge() {
        let (a, b) = pair(100.0, false);
        let cards = folded(&a, &b);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].types, [RouteType::Fastest, RouteType::Eco]);
        assert_eq!(cards[0].route, a);
    }

    #[test]
    fn routes_sharing_90_percent_stay_apart() {
        let (a, b) = pair(400.0, false);
        assert_eq!(folded(&a, &b).len(), 2);
    }

    #[test]
    fn the_share_is_of_the_longer_route() {
        let long = fake(&[(0, 1000.0), (1, 200.0)], false);
        let short = fake(&[(0, 1000.0)], false);
        assert_eq!(folded(&long, &short).len(), 2);
        assert_eq!(folded(&short, &long).len(), 2);
    }

    #[test]
    fn a_toll_route_never_merges_with_a_free_one() {
        let (a, b) = pair(100.0, true);
        let cards = folded(&a, &b);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[1].types, [RouteType::Eco]);
    }

    #[test]
    fn choices_stop_when_told() {
        let bytes = grid();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut seen = Vec::new();
        route_choices_with(
            &sec,
            at(0.0, 140.0),
            at(800.0, 140.0),
            ALL,
            &mut SearchScratch::new(),
            &mut |t, _| {
                seen.push(t);
                false
            },
        )
        .expect("both ends have a road");
        assert_eq!(seen, [RouteType::Fastest]);
    }

    /// The options are the same for every type: where one finds no way, none
    /// does. The search limit is another matter.
    #[test]
    fn choices_stop_at_the_first_type_without_a_route() {
        // Two roads that do not meet.
        let mut t = TestGraph::new();
        for north in [0.0, 2000.0] {
            let (a, b) = (t.node_at(at(0.0, north)), t.node_at(at(400.0, north)));
            t.way(a, b);
        }
        let bytes = t.build();
        let (o, d) = (at(100.0, 0.0), at(100.0, 2000.0));
        let seen = |bytes: &[u8], o, d, scratch: &mut SearchScratch| {
            let sec = RoutingSection::open(bytes).unwrap();
            let mut seen = Vec::new();
            route_choices_with(&sec, o, d, ALL, scratch, &mut |t, r| {
                seen.push((t, r.err()));
                true
            })
            .expect("both ends have a road");
            seen
        };
        assert_eq!(
            seen(&bytes, o, d, &mut SearchScratch::new()),
            [(RouteType::Fastest, Some(RouteError::NoRoute))]
        );
        assert_eq!(
            route_choices(
                &RoutingSection::open(&bytes).unwrap(),
                o,
                d,
                ALL,
                &mut SearchScratch::new()
            ),
            Err(RouteError::NoRoute)
        );
        let limited = seen(
            &grid(),
            at(0.0, 140.0),
            at(800.0, 140.0),
            &mut SearchScratch::with_cap(0),
        );
        assert_eq!(
            limited,
            RouteType::ALL.map(|t| (t, Some(RouteError::SearchLimit)))
        );
    }

    #[test]
    fn choices_with_gives_what_choices_gives() {
        let bytes = grid();
        let sec = RoutingSection::open(&bytes).unwrap();
        let (o, d) = (at(0.0, 140.0), at(800.0, 140.0));
        let mut seen = Vec::new();
        let mut cards = Vec::new();
        route_choices_with(&sec, o, d, ALL, &mut SearchScratch::new(), &mut |t, r| {
            seen.push(t);
            add_choice(&mut cards, t, r.expect("a route"));
            true
        })
        .expect("choices");
        assert_eq!(seen, RouteType::ALL);
        assert!(cards.len() > 1);
        assert_eq!(cards, choices(&bytes, o, d, ALL));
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
            let cards = choices(&bytes, o, d, ALL);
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
        assert!(choices(&grid(), at(0.0, 140.0), at(800.0, 140.0), ALL).len() > 1);
    }

    /// A residential street along y = 0 (x from -1000 to 3000 m, 200 m
    /// edges), plus whatever `extra` adds. Returns the street's node ids.
    fn street(t: &mut TestGraph) -> Vec<usize> {
        let n: Vec<usize> = (0..=20)
            .map(|i| t.node_at(at(-1000.0 + 200.0 * f64::from(i), 0.0)))
            .collect();
        for w in n.windows(2) {
            t.way(w[0], w[1]);
        }
        n
    }

    fn route_of(
        bytes: &[u8],
        o: LonLat,
        d: LonLat,
        route_type: RouteType,
        options: RouteOptions,
    ) -> Result<Route, RouteError> {
        let sec = RoutingSection::open(bytes).unwrap();
        let req = RouteRequest {
            route_type,
            options,
            ..req(o, d)
        };
        route(&sec, &req, &mut SearchScratch::new())
    }

    fn last_edge(bytes: &[u8], r: &Route) -> crate::routing::EdgeRec {
        let sec = RoutingSection::open(bytes).unwrap();
        let mut g = Graph::new(&sec);
        g.edge(*r.edges.last().unwrap()).unwrap()
    }

    #[test]
    fn destination_near_a_motorway_arrives_on_the_street() {
        // A one-way motorway 70 m north of the street, joined to it at both
        // ends. The destination is 30 m from the motorway, 40 m from the street.
        let mut t = TestGraph::new();
        let s = street(&mut t);
        let m: Vec<usize> = (0..=4)
            .map(|i| t.node_at(at(-1000.0 + 1000.0 * f64::from(i), 70.0)))
            .collect();
        for w in m.windows(2) {
            let e = t.way_class(w[0], w[1], RoadClass::Motorway);
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).speed_kmh = [130, 130];
        }
        for (a, b) in [(s[0], m[0]), (m[4], s[20])] {
            let e = t.way_class(a, b, RoadClass::Motorway);
            t.edge_mut(e).link = true;
            t.edge_mut(e).oneway = Oneway::Forward;
        }
        let bytes = t.build();
        let (o, d) = (at(-500.0, 5.0), at(1100.0, 40.0));
        for options in [HIGHWAYS_OFF, ALL] {
            let r = route_of(&bytes, o, d, RouteType::Fastest, options)
                .unwrap_or_else(|e| panic!("{options:?}: {e:?}"));
            assert_eq!(
                last_edge(&bytes, &r).class,
                RoadClass::Residential,
                "{options:?}"
            );
        }
    }

    #[test]
    fn destination_near_a_toll_road_arrives_on_the_street_without_tolls() {
        // A toll primary road 30 m north; the destination is 10 m from it and
        // 20 m from the street.
        let mut t = TestGraph::new();
        let s = street(&mut t);
        let a = t.node_at(at(-1000.0, 30.0));
        let b = t.node_at(at(3000.0, 30.0));
        let e = t.way_class(a, b, RoadClass::Primary);
        t.edge_mut(e).toll = true;
        t.way(s[0], a);
        t.way(s[20], b);
        let bytes = t.build();
        let (o, d) = (at(-500.0, 5.0), at(1100.0, 20.0));
        let r = route_of(&bytes, o, d, RouteType::Fastest, TOLLS_OFF).expect("a route");
        assert!(!r.uses_tolls);
        assert!(!last_edge(&bytes, &r).toll);
    }

    #[test]
    fn no_allowed_destination_fails_without_a_search() {
        // The only road near the destination is a toll road, 2 km from the
        // street's end.
        let mut t = TestGraph::new();
        let s = street(&mut t);
        let a = t.node_at(at(5000.0, 0.0));
        let b = t.node_at(at(7000.0, 0.0));
        t.way(s[20], a);
        let e = t.way_class(a, b, RoadClass::Primary);
        t.edge_mut(e).toll = true;
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let req = |options| RouteRequest {
            options,
            ..req(at(-500.0, 5.0), at(6000.0, 10.0))
        };
        // A scratch with room for nothing: any search would hit its limit.
        let mut none = SearchScratch::with_cap(0);
        assert_eq!(
            route(&sec, &req(TOLLS_OFF), &mut none),
            Err(RouteError::NoRoute)
        );
        assert_eq!(
            route(&sec, &req(ALL), &mut none),
            Err(RouteError::SearchLimit),
            "the check above proves nothing"
        );
    }

    #[test]
    fn destination_on_an_edge_that_cannot_be_entered_still_routes() {
        // A one-way stub 5 m from the destination: it starts at a dead end, so
        // it can be left but never entered. The street is 30 m away.
        let mut t = TestGraph::new();
        let s = street(&mut t);
        let s0 = t.node_at(at(980.0, 35.0));
        let s1 = t.node_at(at(1020.0, 35.0));
        let stub = t.way(s0, s1);
        t.edge_mut(stub).oneway = Oneway::Forward;
        t.way(s1, s[10]);
        let bytes = t.build();
        let r = route_of(
            &bytes,
            at(-500.0, 5.0),
            at(1000.0, 30.0),
            RouteType::Fastest,
            ALL,
        )
        .expect("a route");
        // Arrives on a two-way road, not on the stub.
        assert!(last_edge(&bytes, &r).opposing.is_some());
    }

    #[test]
    fn toll_part_of_zero_metres_is_not_a_toll_route() {
        // One-way toll road a -> b, then a one-way street b -> c.
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(400.0, 0.0));
        let c = t.node_at(at(800.0, 0.0));
        let toll = t.way_class(a, b, RoadClass::Primary);
        t.edge_mut(toll).toll = true;
        t.edge_mut(toll).oneway = Oneway::Forward;
        let st = t.way(b, c);
        t.edge_mut(st).oneway = Oneway::Forward;
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let toll_id = crate::routing::snap(&mut g, at(200.0, 5.0))
            .unwrap()
            .candidates[0]
            .edge;
        let street_id = crate::routing::snap(&mut g, at(600.0, 5.0))
            .unwrap()
            .candidates[0]
            .edge;
        let path = |start_fraction| Path {
            edges: vec![toll_id, street_id],
            start_fraction,
            end_fraction: 0.5,
        };
        let r = assemble(&mut g, &path(1.0), RouteType::Fastest).unwrap();
        assert!(!r.uses_tolls);
        let r = assemble(&mut g, &path(0.5), RouteType::Fastest).unwrap();
        assert!(r.uses_tolls);
        // Ending at the very start of a toll edge does not count either.
        let p = Path {
            edges: vec![street_id, toll_id],
            start_fraction: 0.5,
            end_fraction: 0.0,
        };
        assert!(!assemble(&mut g, &p, RouteType::Fastest).unwrap().uses_tolls);
    }

    #[test]
    fn destination_prefers_its_own_street_over_the_arterial() {
        // Primary road M along y = 0, driven from the west. Side street S
        // leaves it at x = 1100, runs 40 m north, then west along y = 40.
        // The destination is 5 m from S and 35 m from M: arriving on M is
        // cheaper (no turns, no detour), but S is the destination's street.
        let mut t = TestGraph::new();
        let m: Vec<usize> = [-2000.0, 1100.0, 3000.0]
            .into_iter()
            .map(|x| t.node_at(at(x, 0.0)))
            .collect();
        for w in m.windows(2) {
            let e = t.way_class(w[0], w[1], RoadClass::Primary);
            t.edge_mut(e).speed_kmh = [50, 50];
        }
        let k = t.node_at(at(1100.0, 40.0));
        let l = t.node_at(at(800.0, 40.0));
        t.way(m[1], k);
        t.way(k, l);
        let bytes = t.build();
        for ty in [RouteType::Fastest, RouteType::Shortest, RouteType::Eco] {
            let r = route_of(&bytes, at(-500.0, 5.0), at(1000.0, 35.0), ty, ALL)
                .unwrap_or_else(|e| panic!("{ty:?}: {e:?}"));
            assert_eq!(
                last_edge(&bytes, &r).class,
                RoadClass::Residential,
                "{ty:?}"
            );
        }
    }

    #[test]
    fn duration_excludes_snap_penalty() {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(400.0, 0.0));
        t.way(a, b);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let o = crate::routing::snap(&mut g, at(100.0, 5.0))
            .unwrap()
            .candidates;
        let d = crate::routing::snap(&mut g, at(300.0, 5.0))
            .unwrap()
            .candidates;
        let costing = Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL);
        let mut s = SearchScratch::new();
        let plain = find_path(&mut g, &o, &d, &costing, &mut s).unwrap();
        let penalised: Vec<PathLocation> = d
            .iter()
            .map(|c| PathLocation {
                penalty_m: 30.0,
                ..*c
            })
            .collect();
        let p = find_path(&mut g, &o, &penalised, &costing, &mut s).unwrap();
        assert_eq!(p, plain);
        let r = assemble(&mut g, &p, RouteType::Fastest).unwrap();
        // 200 m at 30 km/h, no penalty seconds.
        assert!(
            (r.duration_s - 24.0).abs() < 0.1,
            "duration {}",
            r.duration_s
        );
    }

    /// A one-way motorway along y = 0 and a residential street along
    /// y = `street_y`, joined at their west ends.
    fn motorway_and_street(street_y: f64) -> Vec<u8> {
        let mut t = TestGraph::new();
        let m0 = t.node_at(at(-1000.0, 0.0));
        let m1 = t.node_at(at(1000.0, 0.0));
        let e = t.way_class(m0, m1, RoadClass::Motorway);
        t.edge_mut(e).oneway = Oneway::Forward;
        let s: Vec<usize> = (0..=10)
            .map(|i| t.node_at(at(-1000.0 + 200.0 * f64::from(i), street_y)))
            .collect();
        for w in s.windows(2) {
            t.way(w[0], w[1]);
        }
        t.way(s[10], m1);
        t.build()
    }

    #[test]
    fn origin_on_a_forbidden_road_escapes_it_then_uses_only_the_street() {
        // Ruling R9: the car is on the motorway. A street 200 m away is not
        // where it is, so it never stands in for the origin. Until Plan 4.2
        // highways off failed here (NoRoute, without a search); R9 is now
        // reversed: the route starts on the motorway and escapes it at its
        // first allowed exit (its east end, onto the joining street).
        let bytes = motorway_and_street(200.0);
        let sec = RoutingSection::open(&bytes).unwrap();
        let req = RouteRequest {
            origin: at(0.0, 5.0),
            destination: at(-500.0, 195.0),
            route_type: RouteType::Fastest,
            options: HIGHWAYS_OFF,
        };
        let r = route(&sec, &req, &mut SearchScratch::new()).expect("a route off the motorway");
        let mut g = Graph::new(&sec);
        let classes: Vec<RoadClass> = r.edges.iter().map(|e| g.edge(*e).unwrap().class).collect();
        assert_eq!(classes[0], RoadClass::Motorway, "starts where the car is");
        assert!(
            classes[1..].iter().all(|c| *c == RoadClass::Residential),
            "then only the street"
        );
        // A street 30 m away (within the 40 m window) stands in.
        let bytes = motorway_and_street(35.0);
        let r = route_of(
            &bytes,
            at(0.0, 5.0),
            at(-500.0, 30.0),
            RouteType::Fastest,
            HIGHWAYS_OFF,
        )
        .expect("a route from the street alongside");
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        assert_eq!(g.edge(r.edges[0]).unwrap().class, RoadClass::Residential);
    }

    // ---- Reroutes (Plan 4.2) ----

    fn near(a: LonLat, b: LonLat) -> bool {
        (a.lon - b.lon).abs() < 1e-6 && (a.lat - b.lat).abs() < 1e-6
    }

    /// Whether `edge` starts heading east (its first shape segment).
    fn heads_east(g: &mut Graph, edge: GraphId) -> bool {
        let info = g.edge_info(edge).unwrap();
        let mut pts = info.shape();
        let (a, b) = (pts.next().unwrap(), pts.next().unwrap());
        b.lon > a.lon
    }

    /// A one-way toll motorway heading east along y = 0 (130 km/h): M0 at
    /// x = -1000, Ma at -200, M1 at 0, M2 at 2000, M3 at 4000. A free exit
    /// link at M1 leads to a residential street along y = -100 (x = 200 to
    /// 4200, 200 m edges); a second exit link at M3 leads to its east end.
    /// Staying on the motorway to the second exit is faster to a destination
    /// near x = 4000 than the street from the first exit.
    ///
    /// With `bridge`, the street edge from x = 1000 to 1200 is a fast toll
    /// bridge (110 km/h) and a free 1.2 km detour runs around it to the
    /// south.
    fn toll_motorway(bridge: bool) -> Vec<u8> {
        let mut t = TestGraph::new();
        let m: Vec<usize> = [-1000.0, -200.0, 0.0, 2000.0, 4000.0]
            .into_iter()
            .map(|x| t.node_at(at(x, 0.0)))
            .collect();
        for w in m.windows(2) {
            let e = t.way_class(w[0], w[1], RoadClass::Motorway);
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).toll = true;
            t.edge_mut(e).speed_kmh = [130, 130];
        }
        let s: Vec<usize> = (0..=20)
            .map(|i| t.node_at(at(200.0 + 200.0 * f64::from(i), -100.0)))
            .collect();
        for (i, w) in s.windows(2).enumerate() {
            let e = t.way(w[0], w[1]);
            if bridge && i == 4 {
                t.edge_mut(e).toll = true;
                t.edge_mut(e).speed_kmh = [110, 110];
            }
        }
        if bridge {
            let d0 = t.node_at(at(1000.0, -600.0));
            let d1 = t.node_at(at(1200.0, -600.0));
            t.way(s[4], d0);
            t.way(d0, d1);
            t.way(d1, s[5]);
        }
        for (a, b) in [(m[2], s[0]), (m[4], s[20])] {
            let e = t.way_class(a, b, RoadClass::Motorway);
            t.edge_mut(e).link = true;
            t.edge_mut(e).oneway = Oneway::Forward;
            t.edge_mut(e).speed_kmh = [50, 50];
        }
        t.build()
    }

    /// Checks a tolls-off route from the toll motorway: it starts on toll
    /// edges, leaves them by the exit link at M1 and never takes a toll edge
    /// again.
    fn assert_leaves_at_first_exit(bytes: &[u8], r: &Route) {
        let sec = RoutingSection::open(bytes).unwrap();
        let mut g = Graph::new(&sec);
        let toll: Vec<bool> = r.edges.iter().map(|e| g.edge(*e).unwrap().toll).collect();
        assert!(r.uses_tolls);
        assert!(toll[0], "starts on the toll road");
        let k = toll.iter().position(|t| !t).expect("leaves the toll road");
        let exit = g.edge(r.edges[k]).unwrap();
        assert!(exit.link, "leaves by an exit link (edge {k})");
        let before = g.edge(r.edges[k - 1]).unwrap();
        assert!(
            near(g.node(before.end).unwrap().pos, at(0.0, 0.0)),
            "the exit link at M1 (edge {k})"
        );
        assert!(
            toll[k..].iter().all(|t| !t),
            "re-entered a toll edge after the exit"
        );
    }

    #[test]
    fn forbidden_origin_road_leaves_at_first_exit() {
        let bytes = toll_motorway(false);
        let sec = RoutingSection::open(&bytes).unwrap();
        let (o, d) = (at(-500.0, 5.0), at(4000.0, -105.0));
        // With tolls allowed the motorway runs on to the second exit.
        let fastest = reroute(
            &sec,
            o,
            None,
            d,
            RouteType::Fastest,
            ALL,
            &mut SearchScratch::new(),
        )
        .expect("a toll route");
        assert!(fastest.edges.len() <= 6, "{} edges", fastest.edges.len());
        for bearing in [None, Some(90.0)] {
            let r = reroute(
                &sec,
                o,
                bearing,
                d,
                RouteType::Fastest,
                TOLLS_OFF,
                &mut SearchScratch::new(),
            )
            .unwrap_or_else(|e| panic!("{bearing:?}: {e:?}"));
            assert_leaves_at_first_exit(&bytes, &r);
        }
        // The toggle forbids tolls for every type the same way.
        let r = route(
            &sec,
            &RouteRequest {
                origin: o,
                destination: d,
                route_type: RouteType::Shortest,
                options: TOLLS_OFF,
            },
            &mut SearchScratch::new(),
        )
        .expect("a route off the toll road");
        assert_leaves_at_first_exit(&bytes, &r);
    }

    #[test]
    fn forbidden_edges_stay_forbidden_after_escape() {
        // The toll bridge on the street would save time even at the escape
        // cost: a route that is off the toll road must still go round it.
        let bytes = toll_motorway(true);
        let sec = RoutingSection::open(&bytes).unwrap();
        let r = reroute(
            &sec,
            at(-500.0, 5.0),
            Some(90.0),
            at(4000.0, -105.0),
            RouteType::Fastest,
            TOLLS_OFF,
            &mut SearchScratch::new(),
        )
        .expect("a route");
        assert_leaves_at_first_exit(&bytes, &r);
        let mut g = Graph::new(&sec);
        let south = r
            .edges
            .iter()
            .filter(|e| {
                let rec = g.edge(**e).unwrap();
                g.node(rec.end).unwrap().pos.lat < at(0.0, -500.0).lat
            })
            .count();
        assert!(south >= 1, "took the detour");
    }

    /// A two-way residential street along y = 0 from x = -3000 to 6000
    /// (100 m edges), plus a block loop just east of the car: B (100, 0) -
    /// (100, 100) - (200, 100) - C (200, 0).
    fn street_with_loop() -> Vec<u8> {
        let mut t = TestGraph::new();
        let s: Vec<usize> = (-30..=60)
            .map(|i| t.node_at(at(100.0 * f64::from(i), 0.0)))
            .collect();
        for w in s.windows(2) {
            t.way(w[0], w[1]);
        }
        let (b, c) = (s[31], s[32]);
        let n1 = t.node_at(at(100.0, 100.0));
        let n2 = t.node_at(at(200.0, 100.0));
        t.way(b, n1);
        t.way(n1, n2);
        t.way(n2, c);
        t.build()
    }

    #[test]
    fn heading_origin_starts_forward() {
        let bytes = street_with_loop();
        let sec = RoutingSection::open(&bytes).unwrap();
        let (o, d) = (at(50.0, 3.0), at(-2000.0, 5.0));
        let run = |bearing| {
            reroute(
                &sec,
                o,
                bearing,
                d,
                RouteType::Fastest,
                ALL,
                &mut SearchScratch::new(),
            )
            .unwrap_or_else(|e| panic!("{bearing:?}: {e:?}"))
        };
        let mut g = Graph::new(&sec);
        let ahead = run(Some(90.0));
        assert!(heads_east(&mut g, ahead.edges[0]), "starts eastbound");
        assert!(ahead.edges.len() > 4, "turns round the block");
        let plain = run(None);
        assert!(!heads_east(&mut g, plain.edges[0]), "goes west at once");
        // A bearing that is not a number is no bearing.
        let nan = run(Some(f32::NAN));
        assert_eq!(nan.edges, plain.edges);
    }

    #[test]
    fn heading_origin_turns_back_from_a_dead_end() {
        // A north-south street along x = 0 (61 nodes) and a 3-node
        // cul-de-sac east of it: K0 (0, 0) - K1 (100, 0) - K2 (200, 0). The
        // car is on K1 -> K2 heading east; nothing lies ahead but the end.
        let mut t = TestGraph::new();
        let s: Vec<usize> = (-30..=30)
            .map(|i| t.node_at(at(0.0, 100.0 * f64::from(i))))
            .collect();
        for w in s.windows(2) {
            t.way(w[0], w[1]);
        }
        let k1 = t.node_at(at(100.0, 0.0));
        let k2 = t.node_at(at(200.0, 0.0));
        t.way(s[30], k1);
        t.way(k1, k2);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let costing = Costing::new(RouteType::Fastest, ALL);
        let o = at(150.0, 3.0);
        let cands = nearby(&mut g, o).origin_heading(&mut g, &costing, 90.0);
        assert_eq!(cands.len(), 2, "the westbound edge is allowed too");
        let r = reroute(
            &sec,
            o,
            Some(90.0),
            at(5.0, -2000.0),
            RouteType::Fastest,
            ALL,
            &mut SearchScratch::new(),
        )
        .expect("a route");
        assert!(!heads_east(&mut g, r.edges[0]), "turns back at once");
    }

    #[test]
    fn parallel_carriageway_prefers_heading() {
        // Two one-way carriageways 15 m apart, x = -3000 to 3000 (100 m
        // edges): eastbound along y = 0, westbound along y = 15, joined at
        // both ends. The fix is 5 m from the westbound one.
        let mut t = TestGraph::new();
        let east: Vec<usize> = (-30..=30)
            .map(|i| t.node_at(at(100.0 * f64::from(i), 0.0)))
            .collect();
        let west: Vec<usize> = (-30..=30)
            .map(|i| t.node_at(at(100.0 * f64::from(i), 15.0)))
            .collect();
        for w in east.windows(2) {
            let e = t.way(w[0], w[1]);
            t.edge_mut(e).oneway = Oneway::Forward;
        }
        for w in west.windows(2) {
            let e = t.way(w[1], w[0]);
            t.edge_mut(e).oneway = Oneway::Forward;
        }
        t.way(east[60], west[60]);
        t.way(west[0], east[0]);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        let (o, d) = (at(0.0, 10.0), at(2000.0, -5.0));
        let run = |bearing| {
            reroute(
                &sec,
                o,
                bearing,
                d,
                RouteType::Fastest,
                ALL,
                &mut SearchScratch::new(),
            )
            .unwrap_or_else(|e| panic!("{bearing:?}: {e:?}"))
        };
        let r = run(Some(90.0));
        assert!(heads_east(&mut g, r.edges[0]), "starts on the eastbound");
        assert!((r.length_m - 2000.0).abs() < 5.0, "length {}", r.length_m);
        let r = run(None);
        assert!(!heads_east(&mut g, r.edges[0]), "nearest is westbound");
    }

    #[test]
    fn route_from_edge_starts_on_that_edge() {
        let bytes = street_with_loop();
        let sec = RoutingSection::open(&bytes).unwrap();
        let mut g = Graph::new(&sec);
        // The eastbound edge A (0, 0) -> B (100, 0), destination to the west.
        let edge = crate::routing::snap(&mut g, at(50.0, 3.0))
            .unwrap()
            .candidates
            .into_iter()
            .find(|c| heads_east(&mut g, c.edge))
            .unwrap()
            .edge;
        let r = route_from_edge(
            &sec,
            edge,
            at(-2000.0, 5.0),
            RouteType::Fastest,
            ALL,
            &mut SearchScratch::new(),
        )
        .expect("a route");
        assert_eq!(r.edges[0], edge);
        assert_eq!(r.maneuvers[0].kind, ManeuverKind::Depart);
        // Driven from the edge's start.
        assert!(near(r.shape[0], at(0.0, 0.0)), "starts at the edge start");
        assert!(
            route_from_edge(
                &sec,
                edge,
                at(-2000.0, 30_000.0),
                RouteType::Fastest,
                ALL,
                &mut SearchScratch::new(),
            ) == Err(RouteError::NoRoadNearDestination)
        );
    }
}
