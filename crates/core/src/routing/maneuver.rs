// SPDX-License-Identifier: GPL-3.0-or-later
//! Maneuvers: what the driver is told at each node of a route.
//!
//! # Definitions
//!
//! * **Bearings.** The incoming bearing is the last shape segment of the edge
//!   arriving at the node, the outgoing bearing the first segment of the edge
//!   leaving it. The turn is [`classify_turn`] of the two, or a U-turn when the
//!   path takes the incoming edge's opposing edge (as the search costs it).
//! * **Other allowed options** at a node: every outgoing edge of the node
//!   ([`Graph::outgoing`], all level copies) that a car may take there: allowed
//!   by a costing that allows every road (Fastest, tolls allowed), not
//!   forbidden by a turn restriction of the incoming edge, and not the U-turn
//!   onto the incoming edge's opposing edge. The edge the path takes is not
//!   counted.
//!
//! # Rules, in order, at each node between two path edges
//!
//! 1. Coming from a roundabout edge: nothing (inside or leaving a roundabout).
//! 2. Entering a roundabout: `Roundabout`. `roundabout_exit` counts, at each
//!    roundabout node passed after the entry node, the car-accessible
//!    non-roundabout outgoing edges (restrictions ignored: these are the exits
//!    a driver sees), then 1 for the exit taken at the exit node.
//!    `roundabout_turn_deg` is where the exit road lies around the ring, seen
//!    from its center, with the road arriving at the bottom. Each road counts
//!    where it is [`ROAD_M`] metres from the ring: roads meet a ring at a
//!    slant, which on a big one is far from where they go. A ring that is not
//!    closed has no center: the directions of the two roads are compared.
//! 3. A U-turn: `UTurn` (the search only makes them at dead ends).
//! 4. From a non-link onto a link: `ExitRight` / `ExitLeft`, by the side of
//!    the link relative to the other allowed option nearest to straight ahead
//!    (or to the incoming bearing when there is none); dead ahead counts as
//!    right.
//! 5. From a link onto a non-link motorway or trunk: `Merge`.
//! 6. Another allowed option within 30 degrees of the edge taken:
//!    `KeepRight` / `KeepLeft`, by the side of the edge taken relative to the
//!    nearest such option. **Ruling R10:** no Keep when the edge taken
//!    continues the incoming road (it is not a link and shares a non-empty
//!    name or ref with the incoming edge) and every other option within 30
//!    degrees is a link: passing a shallow exit is not a fork, so the later
//!    rules apply (usually nothing, or `Continue`). Two non-link options
//!    within 30 degrees are a real fork and still give Keep; taking the link
//!    is already an Exit (rule 4).
//! 7. A non-straight turn: the matching kind, if the node has another allowed
//!    option.
//! 8. Straight on: `Continue` only when the name or ref changes and the node
//!    has at least 2 other allowed options.
//!
//! Lanes come from the incoming edge. A lane is active when its bits include
//! the maneuver's direction (see [`lanes_for`]).
use alloc::string::String;
use alloc::vec::Vec;

use super::search::haversine_m;
use crate::geo::LonLat;

use super::costing::{Costing, RouteOptions, RouteType, Turn, classify_turn};
use super::search::{bearing, first_bearing, last_bearing};
use super::source::Graph;
use super::tile::{EdgeInfo, EdgeRec, GraphId, LaneDir, RoadClass};

/// Widest angle between two options that still makes a fork.
const KEEP_ANGLE_DEG: f32 = 30.0;
/// How far from a roundabout its roads show where they go.
const ROAD_M: f64 = 40.0;
/// A sharper bend between two edges ends the road whose direction is taken,
/// but not within [`ROAD_CURVE_M`] of the ring, where it is part of the curve
/// onto or off it.
const ROAD_BEND_DEG: f32 = 45.0;
const ROAD_CURVE_M: f64 = 20.0;
/// Most edges of a ring that are followed to find its center.
const RING_EDGES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManeuverKind {
    Depart,
    Arrive,
    Continue,
    SlightLeft,
    Left,
    SharpLeft,
    SlightRight,
    Right,
    SharpRight,
    UTurn,
    Roundabout,
    ExitLeft,
    ExitRight,
    Merge,
    KeepLeft,
    KeepRight,
}

/// One lane of the road before a maneuver, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lane {
    /// `LaneDir` bits.
    pub directions: u16,
    /// The lane can be used for the maneuver.
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Maneuver {
    pub kind: ManeuverKind,
    /// Index in [`super::Route::shape`] where the maneuver happens.
    pub shape_index: u32,
    /// Metres from this maneuver to the next one (0 for `Arrive`).
    pub distance_to_next_m: f64,
    /// Name of the road taken: the exit road for `Roundabout`, the road
    /// arrived on for `Arrive`.
    pub street: String,
    pub road_ref: String,
    /// `Roundabout` only: exits passed, the one taken included.
    pub roundabout_exit: u8,
    /// `Roundabout` only: where the exit road lies, seen from the road
    /// arriving, in degrees `-180..=180`: 0 straight on, positive to the
    /// right. `None` when the route ends on the roundabout.
    pub roundabout_turn_deg: Option<i16>,
    /// Lanes of the incoming road, empty when unknown or not relevant.
    pub lanes: Vec<Lane>,
    /// Index in [`super::Route::edges`] of the edge driven from this
    /// maneuver on (`Depart`: 0; `Arrive`: the last edge).
    pub edge_index: u32,
    /// Only when `street` and `road_ref` are both empty: the name (else the
    /// ref) of the first later route edge that has one, looking no further
    /// than the next maneuver's edge; else empty.
    pub toward: String,
}

/// An edge of the path with its record and info.
pub(super) struct PathEdge<'s> {
    pub id: GraphId,
    pub rec: EdgeRec,
    pub info: EdgeInfo<'s>,
}

/// What happens at the node between path edges `i` and `i + 1`.
pub(super) struct NodeStep {
    pub turn: Turn,
    pub signals: bool,
    pub kind: Option<ManeuverKind>,
    pub roundabout_exit: u8,
    pub roundabout_turn_deg: Option<i16>,
    /// Path edge whose name the maneuver gives: the edge after the node, or
    /// for `Roundabout` the exit road (the ring when the route ends on it).
    pub street_edge: usize,
}

/// Signed change from bearing `from` to `to`, in `-180..=180` (positive is
/// right).
fn delta(from: f32, to: f32) -> f32 {
    let mut d = libm::fmodf(to - from, 360.0);
    if d > 180.0 {
        d -= 360.0;
    } else if d <= -180.0 {
        d += 360.0;
    }
    d
}

fn turn_kind(t: Turn) -> Option<ManeuverKind> {
    Some(match t {
        Turn::Straight => return None,
        Turn::SlightRight => ManeuverKind::SlightRight,
        Turn::Right => ManeuverKind::Right,
        Turn::SharpRight => ManeuverKind::SharpRight,
        Turn::SlightLeft => ManeuverKind::SlightLeft,
        Turn::Left => ManeuverKind::Left,
        Turn::SharpLeft => ManeuverKind::SharpLeft,
        Turn::UTurn => ManeuverKind::UTurn,
    })
}

/// The turn, signals and maneuver at the node between path edges `i` and
/// `i + 1`. `None` when `i + 1` is not an edge of the path.
pub(super) fn at_node(g: &mut Graph, edges: &[PathEdge], i: usize) -> Option<NodeStep> {
    let (a, b) = (edges.get(i)?, edges.get(i + 1)?);
    let signals = g.node(a.rec.end).is_some_and(|n| n.traffic_signals);
    let outs = g.outgoing(a.rec.end);
    let uturn_edge = a
        .rec
        .opposing
        .and_then(|o| outs.get(usize::from(o)).copied());
    let in_bearing = last_bearing(&a.info);
    let out_bearing = first_bearing(&b.info);
    let turn = if uturn_edge == Some(b.id) {
        Turn::UTurn
    } else {
        match (in_bearing, out_bearing) {
            (Some(i), Some(o)) => classify_turn(i, o),
            _ => Turn::Straight,
        }
    };
    let mut step = NodeStep {
        turn,
        signals,
        kind: None,
        roundabout_exit: 0,
        roundabout_turn_deg: None,
        street_edge: i + 1,
    };
    if a.rec.roundabout {
        return Some(step);
    }
    if b.rec.roundabout {
        step.kind = Some(ManeuverKind::Roundabout);
        (step.roundabout_exit, step.street_edge) = roundabout_exit(g, edges, i + 1);
        step.roundabout_turn_deg = roundabout_turn(g, edges, i, step.street_edge);
        return Some(step);
    }
    if turn == Turn::UTurn {
        step.kind = Some(ManeuverKind::UTurn);
        return Some(step);
    }

    // Other allowed options, with their first bearing when known.
    let car = Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL);
    // (first bearing when known, is a link)
    let mut others: Vec<(Option<f32>, bool)> = Vec::with_capacity(outs.len());
    for (k, &o) in outs.iter().enumerate() {
        if o == b.id || Some(o) == uturn_edge || (k < 64 && a.rec.restrictions >> k & 1 == 1) {
            continue;
        }
        let Some(rec) = g.edge(o) else {
            continue;
        };
        if car.allowed(&rec) {
            others.push((g.edge_info(o).and_then(|i| first_bearing(&i)), rec.link));
        }
    }

    step.kind = if !a.rec.link && b.rec.link {
        let reference = match in_bearing {
            Some(ib) => others
                .iter()
                .filter_map(|o| o.0)
                .min_by(|x, y| delta(ib, *x).abs().total_cmp(&delta(ib, *y).abs()))
                .or(Some(ib)),
            None => others.iter().find_map(|o| o.0),
        };
        let right = match (reference, out_bearing) {
            (Some(r), Some(o)) => delta(r, o) >= 0.0,
            _ => true,
        };
        Some(if right {
            ManeuverKind::ExitRight
        } else {
            ManeuverKind::ExitLeft
        })
    } else if a.rec.link
        && !b.rec.link
        && matches!(b.rec.class, RoadClass::Motorway | RoadClass::Trunk)
    {
        Some(ManeuverKind::Merge)
    } else if let Some(fork) = keep_side(a, b, out_bearing, &others) {
        Some(if fork {
            ManeuverKind::KeepRight
        } else {
            ManeuverKind::KeepLeft
        })
    } else if turn != Turn::Straight {
        if others.is_empty() {
            None
        } else {
            turn_kind(turn)
        }
    } else {
        let renamed = a.info.name != b.info.name || a.info.road_ref != b.info.road_ref;
        (renamed && others.len() >= 2).then_some(ManeuverKind::Continue)
    };
    Some(step)
}

/// Rule 6: whether the edge taken is the right branch of a fork (`None`: no
/// fork, including the R10 case of a road that continues past links).
fn keep_side(
    a: &PathEdge,
    b: &PathEdge,
    out_bearing: Option<f32>,
    others: &[(Option<f32>, bool)],
) -> Option<bool> {
    let ob = out_bearing?;
    let near = |x: &&(Option<f32>, bool)| x.0.is_some_and(|x| delta(ob, x).abs() <= KEEP_ANGLE_DEG);
    let same = |x: &str, y: &str| !x.is_empty() && x == y;
    let continues =
        !b.rec.link && (same(a.info.name, b.info.name) || same(a.info.road_ref, b.info.road_ref));
    if continues && others.iter().filter(near).all(|o| o.1) {
        return None;
    }
    others
        .iter()
        .filter(near)
        .filter_map(|o| o.0)
        .min_by(|x, y| delta(ob, *x).abs().total_cmp(&delta(ob, *y).abs()))
        .map(|x| delta(x, ob) >= 0.0)
}

/// Exits passed from roundabout path edge `first` on, the one taken
/// included (see the module docs), and the path index of the exit road (of
/// the last ring edge when the path ends on the roundabout).
fn roundabout_exit(g: &mut Graph, edges: &[PathEdge], first: usize) -> (u8, usize) {
    let car = Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL);
    let mut count: u8 = 0;
    let mut street = first;
    for j in first..edges.len() {
        street = j;
        let e = &edges[j];
        if !e.rec.roundabout {
            break;
        }
        match edges.get(j + 1) {
            None => break,
            Some(next) if !next.rec.roundabout => {
                count = count.saturating_add(1);
                street = j + 1;
                break;
            }
            Some(_) => {}
        }
        for o in g.outgoing(e.rec.end) {
            if g.edge(o).is_some_and(|r| !r.roundabout && car.allowed(&r)) {
                count = count.saturating_add(1);
            }
        }
    }
    (count, street)
}

/// Where the exit road of path edge `exit` lies around the roundabout entered
/// from path edge `arriving` (see the module docs).
fn roundabout_turn(g: &mut Graph, edges: &[PathEdge], arriving: usize, exit: usize) -> Option<i16> {
    let (entry, before) = road(edges, arriving, true)?;
    let (leaving, after) = road(edges, exit, false)?;
    let turn = match ring_center(g, edges.get(arriving + 1)?, entry) {
        Some(c) => delta(bearing(before, c), bearing(c, after)),
        None => delta(bearing(before, entry), bearing(leaving, after)),
    };
    Some(libm::roundf(turn) as i16)
}

/// The center of the ring that starts with edge `first` at `entry`: the middle
/// of its line. `None` when the ring does not come back to `entry` within
/// [`RING_EDGES`] edges.
fn ring_center(g: &mut Graph, first: &PathEdge, entry: LonLat) -> Option<LonLat> {
    let mut id = first.id;
    // Sums over the segments, each middle weighted by its length.
    let (mut lon, mut lat, mut length) = (0.0, 0.0, 0.0);
    for _ in 0..RING_EDGES {
        let mut last: Option<LonLat> = None;
        for p in g.edge_info(id)?.shape() {
            if let Some(a) = last {
                let d = haversine_m(a, p);
                // From the entry, so that the sums stay small and exact.
                lon += ((a.lon + p.lon) / 2.0 - entry.lon) * d;
                lat += ((a.lat + p.lat) / 2.0 - entry.lat) * d;
                length += d;
            }
            last = Some(p);
        }
        if haversine_m(last?, entry) < 0.5 {
            return (length > 0.0).then(|| LonLat {
                lon: entry.lon + lon / length,
                lat: entry.lat + lat / length,
            });
        }
        let end = g.edge(id)?.end;
        id = g
            .outgoing(end)
            .into_iter()
            .find(|&o| g.edge(o).is_some_and(|r| r.roundabout))?;
    }
    None
}

/// The road from path edge `from` on, away from a roundabout (`back`: against
/// the path): its point at the roundabout and the one up to [`ROAD_M`]
/// further, before the next roundabout or sharp bend past the ring's curve. `None` when `from` is
/// itself on a roundabout, or has no length.
fn road(edges: &[PathEdge], from: usize, back: bool) -> Option<(LonLat, LonLat)> {
    let mut left = ROAD_M;
    let mut ends: Option<(LonLat, LonLat)> = None;
    let mut j = from;
    while let Some(e) = edges.get(j).filter(|e| !e.rec.roundabout) {
        if j != from {
            let (first, second) = if back { (j, j + 1) } else { (j - 1, j) };
            let bend = delta(
                last_bearing(&edges[first].info)?,
                first_bearing(&edges[second].info)?,
            );
            if bend.abs() > ROAD_BEND_DEG && ROAD_M - left > ROAD_CURVE_M {
                break;
            }
        }
        let mut points: Vec<LonLat> = e.info.shape().collect();
        if back {
            points.reverse();
        }
        for p in points {
            let Some((start, at)) = ends else {
                ends = Some((p, p));
                continue;
            };
            let d = haversine_m(at, p);
            if d >= left && d > 0.0 {
                let t = left / d;
                let end = LonLat {
                    lon: at.lon + (p.lon - at.lon) * t,
                    lat: at.lat + (p.lat - at.lat) * t,
                };
                return Some((start, end));
            }
            left -= d;
            ends = Some((start, p));
        }
        let Some(next) = (if back {
            j.checked_sub(1)
        } else {
            j.checked_add(1)
        }) else {
            break;
        };
        j = next;
    }
    ends.filter(|_| left < ROAD_M)
}

/// Lane bits that serve `kind`, and wider bits to fall back on when no lane
/// has the first ones. `None` for maneuvers without lane guidance. `turn` is
/// the turn of the edge taken: a Keep onto a branch in the straight band also
/// serves the through lanes.
fn lane_masks(kind: ManeuverKind, turn: Turn) -> Option<(u16, u16)> {
    const LEFTS: u16 = LaneDir::LEFT | LaneDir::SLIGHT_LEFT | LaneDir::SHARP_LEFT;
    const RIGHTS: u16 = LaneDir::RIGHT | LaneDir::SLIGHT_RIGHT | LaneDir::SHARP_RIGHT;
    const AHEAD: u16 = LaneDir::THROUGH | LaneDir::MERGE_LEFT | LaneDir::MERGE_RIGHT;
    use ManeuverKind as K;
    Some(match kind {
        K::Depart | K::Arrive | K::Roundabout => return None,
        K::Continue | K::Merge => (LaneDir::THROUGH, AHEAD),
        K::SlightLeft => (LaneDir::SLIGHT_LEFT, LEFTS),
        K::Left => (LaneDir::LEFT, LEFTS),
        K::SharpLeft => (LaneDir::SHARP_LEFT, LEFTS),
        K::SlightRight => (LaneDir::SLIGHT_RIGHT, RIGHTS),
        K::Right => (LaneDir::RIGHT, RIGHTS),
        K::SharpRight => (LaneDir::SHARP_RIGHT, RIGHTS),
        K::UTurn => (LaneDir::REVERSE, LaneDir::REVERSE),
        K::ExitLeft => (LaneDir::SLIGHT_LEFT, LEFTS),
        K::ExitRight => (LaneDir::SLIGHT_RIGHT, RIGHTS),
        K::KeepLeft if turn == Turn::Straight => (
            LaneDir::THROUGH | LaneDir::SLIGHT_LEFT,
            LEFTS | LaneDir::THROUGH,
        ),
        K::KeepRight if turn == Turn::Straight => (
            LaneDir::THROUGH | LaneDir::SLIGHT_RIGHT,
            RIGHTS | LaneDir::THROUGH,
        ),
        K::KeepLeft => (LaneDir::SLIGHT_LEFT, LEFTS | LaneDir::THROUGH),
        K::KeepRight => (LaneDir::SLIGHT_RIGHT, RIGHTS | LaneDir::THROUGH),
    })
}

/// The incoming edge's lanes for `kind`. A lane is active when its bits
/// include the maneuver's direction: the exact direction first (e.g. `RIGHT`
/// for `Right`, `SLIGHT_RIGHT` for `KeepRight`), else any direction on that
/// side (`THROUGH` or a merge for `Continue` and `Merge`). A Keep counts
/// `THROUGH` too: always when the edge taken is in the straight band (`turn`
/// is `Straight`), else only in the fallback. Empty for `Depart`, `Arrive`
/// and `Roundabout`, or when the road has no lane data.
pub(super) fn lanes_for(incoming: &EdgeInfo, kind: ManeuverKind, turn: Turn) -> Vec<Lane> {
    let Some((exact, wide)) = lane_masks(kind, turn) else {
        return Vec::new();
    };
    let bits: Vec<u16> = incoming.lanes().collect();
    let mask = if bits.iter().any(|b| b & exact != 0) {
        exact
    } else {
        wide
    };
    bits.into_iter()
        .map(|directions| Lane {
            directions,
            active: directions & mask != 0,
        })
        .collect()
}
