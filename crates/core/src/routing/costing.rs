// SPDX-License-Identifier: GPL-3.0-or-later
//! Costing: what an edge costs for each route type.
//!
//! Every route reports the same totals whatever its type: duration is
//! `sum(travel_time_s) + sum(time_penalty_s)` and fuel is
//! `sum(fuel_l) + sum(fuel_penalty_l)`. Fastest minimises exactly that
//! duration. Other types minimise their own cost.
//!
//! The units of a cost depend on the type (seconds for time-based types,
//! metres for Shortest, a fuel/time mix for Eco). [`Costing::heuristic`] takes
//! straight-line metres and returns a lower bound in the same unit as
//! [`Costing::edge_cost`], so it also bounds any sum of edge and transition
//! costs (transition costs are never negative).

use super::tile::{EdgeRec, RoadClass};

/// Fastest speed any edge can have (the tile reader clamps to this).
const MAX_SPEED_KMH: f32 = 130.0;
/// Lower bound of the Eco fuel curve `c(v)` in L/100 km, over all `v`.
/// The true minimum of `3 + 150/v + 0.0005 v^2` is about 7.2347 at
/// v = (150 / 0.001)^(1/3) ~ 53.1 km/h; 7.234 stays just below it.
const ECO_C_MIN_L_PER_100KM: f32 = 7.234;
/// Eco cost weights: `1000 * litres + 0.2 * seconds`.
const ECO_FUEL_WEIGHT: f32 = 1000.0;
const ECO_TIME_WEIGHT: f32 = 0.2;
/// Shortest: a U-turn costs as much as this many metres of road.
const SHORTEST_UTURN_M: f32 = 200.0;
const SIMPLEST_TURN_S: f32 = 60.0;
const SIMPLEST_SIGNAL_S: f32 = 15.0;
const SIMPLEST_ROUNDABOUT_S: f32 = 30.0;
const SIGNAL_PENALTY_S: f32 = 10.0;
const SIGNAL_PENALTY_L: f32 = 0.02;
const TURN_PENALTY_L: f32 = 0.01;
/// [`Costing::snap_penalty`] per metre, as a multiple of the heuristic.
pub const SNAP_PENALTY_FACTOR: f32 = 70.0;

/// The six route types of v0.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteType {
    Fastest,
    Eco,
    Shortest,
    NoTolls,
    NoHighways,
    Simplest,
}

impl RouteType {
    pub const ALL: [RouteType; 6] = [
        RouteType::Fastest,
        RouteType::Eco,
        RouteType::Shortest,
        RouteType::NoTolls,
        RouteType::NoHighways,
        RouteType::Simplest,
    ];
}

/// A manoeuvre at a node. Positive bearing change means right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Straight,
    SlightRight,
    Right,
    SharpRight,
    SlightLeft,
    Left,
    SharpLeft,
    UTurn,
}

/// Classifies the change from `in_bearing_deg` to `out_bearing_deg`:
/// |d| < 30 straight, 30..60 slight, 60..120 normal, 120..170 sharp,
/// above 170 U-turn.
pub fn classify_turn(in_bearing_deg: f32, out_bearing_deg: f32) -> Turn {
    let mut d = libm::fmodf(out_bearing_deg - in_bearing_deg, 360.0);
    if d > 180.0 {
        d -= 360.0;
    } else if d <= -180.0 {
        d += 360.0;
    }
    let a = libm::fabsf(d);
    let right = d >= 0.0;
    if a < 30.0 {
        Turn::Straight
    } else if a > 170.0 {
        Turn::UTurn
    } else if a < 60.0 {
        if right {
            Turn::SlightRight
        } else {
            Turn::SlightLeft
        }
    } else if a < 120.0 {
        if right { Turn::Right } else { Turn::Left }
    } else if right {
        Turn::SharpRight
    } else {
        Turn::SharpLeft
    }
}

/// Seconds to drive the edge at its speed.
pub fn travel_time_s(e: &EdgeRec) -> f32 {
    e.length_m * 3.6 / f32::from(e.speed_kmh.max(1))
}

/// Seconds lost to a manoeuvre (France: left costs more than right) and to a
/// traffic signal.
pub fn time_penalty_s(turn: Turn, signals: bool) -> f32 {
    let t = match turn {
        Turn::Straight => 0.0,
        Turn::SlightRight => 2.0,
        Turn::Right => 4.0,
        Turn::SharpRight => 8.0,
        Turn::SlightLeft => 4.0,
        Turn::Left => 8.0,
        Turn::SharpLeft => 12.0,
        Turn::UTurn => 30.0,
    };
    if signals { t + SIGNAL_PENALTY_S } else { t }
}

/// Litres per 100 km at `v` km/h.
fn fuel_per_100km(v: f32) -> f32 {
    3.0 + 150.0 / v + 0.0005 * v * v
}

/// Litres burnt on the edge at its speed.
pub fn fuel_l(e: &EdgeRec) -> f32 {
    let v = f32::from(e.speed_kmh.max(1));
    e.length_m / 1000.0 * fuel_per_100km(v) / 100.0
}

/// Litres burnt by a manoeuvre (normal or sharp turn) and a traffic signal.
pub fn fuel_penalty_l(turn: Turn, signals: bool) -> f32 {
    let t = match turn {
        Turn::Right | Turn::SharpRight | Turn::Left | Turn::SharpLeft => TURN_PENALTY_L,
        _ => 0.0,
    };
    if signals { t + SIGNAL_PENALTY_L } else { t }
}

/// The route choice screen's toggles, applied to every route type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteOptions {
    /// The toll toggle. `NoTolls` forbids tolls whatever it says.
    pub tolls_allowed: bool,
    /// The highway toggle: motorways and their links. `NoHighways` forbids
    /// them whatever it says.
    pub highways_allowed: bool,
}

impl RouteOptions {
    pub const ALLOW_ALL: RouteOptions = RouteOptions {
        tolls_allowed: true,
        highways_allowed: true,
    };
}

impl Default for RouteOptions {
    fn default() -> Self {
        Self::ALLOW_ALL
    }
}

/// Edge filter and cost function for one route type.
#[derive(Clone, Copy, Debug)]
pub struct Costing {
    route_type: RouteType,
    tolls_allowed: bool,
    highways_allowed: bool,
}

impl Costing {
    pub fn new(t: RouteType, options: RouteOptions) -> Self {
        Costing {
            route_type: t,
            tolls_allowed: options.tolls_allowed && t != RouteType::NoTolls,
            highways_allowed: options.highways_allowed && t != RouteType::NoHighways,
        }
    }

    pub fn route_type(&self) -> RouteType {
        self.route_type
    }

    /// Whether the search may use the edge.
    pub fn allowed(&self, e: &EdgeRec) -> bool {
        if e.toll && !self.tolls_allowed {
            return false;
        }
        self.highways_allowed || e.class != RoadClass::Motorway
    }

    /// Cost of driving the edge. Unit depends on the route type.
    pub fn edge_cost(&self, e: &EdgeRec) -> f32 {
        match self.route_type {
            RouteType::Shortest => e.length_m,
            RouteType::Eco => ECO_FUEL_WEIGHT * fuel_l(e) + ECO_TIME_WEIGHT * travel_time_s(e),
            _ => travel_time_s(e),
        }
    }

    /// Cost of the manoeuvre between two edges, in the same unit as
    /// [`Self::edge_cost`]. Never negative.
    pub fn transition_cost(&self, turn: Turn, signals: bool, entering_roundabout: bool) -> f32 {
        match self.route_type {
            RouteType::Shortest => {
                if turn == Turn::UTurn {
                    SHORTEST_UTURN_M
                } else {
                    0.0
                }
            }
            RouteType::Eco => {
                ECO_FUEL_WEIGHT * fuel_penalty_l(turn, signals)
                    + ECO_TIME_WEIGHT * time_penalty_s(turn, signals)
            }
            RouteType::Simplest => {
                let mut c = 0.0;
                if turn != Turn::Straight {
                    c += SIMPLEST_TURN_S;
                }
                if signals {
                    c += SIMPLEST_SIGNAL_S;
                }
                if entering_roundabout {
                    c += SIMPLEST_ROUNDABOUT_S;
                }
                c
            }
            _ => time_penalty_s(turn, signals),
        }
    }

    /// Lower bound of the cost of covering `metres` in a straight line.
    pub fn heuristic(&self, metres: f32) -> f32 {
        let time = metres * 3.6 / MAX_SPEED_KMH;
        match self.route_type {
            RouteType::Shortest => metres,
            RouteType::Eco => {
                ECO_FUEL_WEIGHT * (metres / 1000.0 * ECO_C_MIN_L_PER_100KM / 100.0)
                    + ECO_TIME_WEIGHT * time
            }
            _ => time,
        }
    }

    /// What arriving `extra_m` metres farther from the destination than the
    /// nearest candidate road costs, in the unit of [`Self::edge_cost`]:
    /// [`SNAP_PENALTY_FACTOR`] times the heuristic of that distance (about
    /// 2 s per metre for time-based types, 70 m per metre for Shortest).
    /// A ranking device for destination candidates only: it is never part of
    /// a route's reported duration, length or fuel. Never negative.
    pub fn snap_penalty(&self, extra_m: f32) -> f32 {
        if extra_m > 0.0 && extra_m.is_finite() {
            SNAP_PENALTY_FACTOR * self.heuristic(extra_m)
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_penalty_scale() {
        let fastest = Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL);
        // About 2 s per metre: 30 m is about a minute.
        assert!((fastest.snap_penalty(30.0) - 58.15).abs() < 0.1);
        let shortest = Costing::new(RouteType::Shortest, RouteOptions::ALLOW_ALL);
        assert_eq!(shortest.snap_penalty(30.0), 2100.0);
        for t in RouteType::ALL {
            let c = Costing::new(t, RouteOptions::ALLOW_ALL);
            assert!(c.snap_penalty(10.0) > 0.0, "{t:?}");
            for bad in [0.0, -5.0, f32::NAN, f32::INFINITY] {
                assert_eq!(c.snap_penalty(bad), 0.0, "{t:?} {bad}");
            }
        }
    }
    use crate::routing::{EdgeRec, GraphId, RoadClass};

    const CLASSES: [RoadClass; 9] = [
        RoadClass::Motorway,
        RoadClass::Trunk,
        RoadClass::Primary,
        RoadClass::Secondary,
        RoadClass::Tertiary,
        RoadClass::Unclassified,
        RoadClass::Residential,
        RoadClass::LivingStreet,
        RoadClass::Service,
    ];

    fn edge(class: RoadClass, speed: u8, length_m: f32) -> EdgeRec {
        EdgeRec {
            end: GraphId {
                level: 2,
                tile: 0,
                index: 0,
            },
            opposing: None,
            length_m,
            speed_kmh: speed,
            speed_limit_kmh: 0,
            class,
            link: false,
            toll: false,
            roundabout: false,
            restrictions: 0,
        }
    }

    #[test]
    fn heuristic_is_admissible() {
        for t in RouteType::ALL {
            for (tolls_allowed, highways_allowed) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let c = Costing::new(
                    t,
                    RouteOptions {
                        tolls_allowed,
                        highways_allowed,
                    },
                );
                for class in CLASSES {
                    for speed in 5..=130u8 {
                        for len in [1.0f32, 37.5, 1000.0, 25_000.0] {
                            let e = edge(class, speed, len);
                            assert!(
                                c.heuristic(len) <= c.edge_cost(&e),
                                "{t:?} {class:?} {speed} {len}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn heuristic_is_admissible_with_transitions() {
        let turns = [
            Turn::Straight,
            Turn::SlightRight,
            Turn::Right,
            Turn::SharpRight,
            Turn::SlightLeft,
            Turn::Left,
            Turn::SharpLeft,
            Turn::UTurn,
        ];
        for t in RouteType::ALL {
            let c = Costing::new(t, RouteOptions::ALLOW_ALL);
            for turn in turns {
                for signals in [false, true] {
                    for round in [false, true] {
                        assert!(c.transition_cost(turn, signals, round) >= 0.0);
                    }
                }
            }
        }
    }

    const TOLLS_OFF: RouteOptions = RouteOptions {
        tolls_allowed: false,
        highways_allowed: true,
    };

    #[test]
    fn no_tolls_forbids_toll_edges() {
        let mut e = edge(RoadClass::Motorway, 130, 100.0);
        e.toll = true;
        assert!(!Costing::new(RouteType::NoTolls, RouteOptions::ALLOW_ALL).allowed(&e));
        assert!(!Costing::new(RouteType::NoTolls, TOLLS_OFF).allowed(&e));
        e.toll = false;
        assert!(Costing::new(RouteType::NoTolls, RouteOptions::ALLOW_ALL).allowed(&e));
    }

    #[test]
    fn fastest_forbids_tolls_when_toggle_off() {
        let mut e = edge(RoadClass::Motorway, 130, 100.0);
        e.toll = true;
        assert!(Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL).allowed(&e));
        assert!(!Costing::new(RouteType::Fastest, TOLLS_OFF).allowed(&e));
    }

    #[test]
    fn highways_off_forbids_motorways_for_every_type() {
        let off = RouteOptions {
            tolls_allowed: true,
            highways_allowed: false,
        };
        let m = edge(RoadClass::Motorway, 130, 100.0);
        let mut link = m;
        link.link = true;
        let trunk = edge(RoadClass::Trunk, 110, 100.0);
        for t in RouteType::ALL {
            let c = Costing::new(t, off);
            assert!(!c.allowed(&m), "{t:?}");
            assert!(!c.allowed(&link), "{t:?}");
            assert!(c.allowed(&trunk), "{t:?}");
        }
        assert!(Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL).allowed(&m));
        assert!(!Costing::new(RouteType::NoHighways, RouteOptions::ALLOW_ALL).allowed(&m));
    }

    #[test]
    fn no_highways_forbids_motorway_and_links_allows_trunk() {
        let c = Costing::new(RouteType::NoHighways, RouteOptions::ALLOW_ALL);
        let m = edge(RoadClass::Motorway, 130, 100.0);
        let mut link = m;
        link.link = true;
        assert!(!c.allowed(&m));
        assert!(!c.allowed(&link));
        assert!(c.allowed(&edge(RoadClass::Trunk, 110, 100.0)));
    }

    #[test]
    fn left_costs_more_than_right() {
        let pairs = [
            (Turn::SlightLeft, Turn::SlightRight),
            (Turn::Left, Turn::Right),
            (Turn::SharpLeft, Turn::SharpRight),
        ];
        for (l, r) in pairs {
            assert!(time_penalty_s(l, false) > time_penalty_s(r, false));
        }
        assert_eq!(time_penalty_s(Turn::SlightRight, false), 2.0);
        assert_eq!(time_penalty_s(Turn::Right, false), 4.0);
        assert_eq!(time_penalty_s(Turn::SharpRight, false), 8.0);
        assert_eq!(time_penalty_s(Turn::SlightLeft, false), 4.0);
        assert_eq!(time_penalty_s(Turn::Left, false), 8.0);
        assert_eq!(time_penalty_s(Turn::SharpLeft, false), 12.0);
        assert_eq!(time_penalty_s(Turn::UTurn, false), 30.0);
        assert_eq!(time_penalty_s(Turn::Straight, true), 10.0);
        let f = Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL);
        assert!(
            f.transition_cost(Turn::Left, false, false)
                > f.transition_cost(Turn::Right, false, false)
        );
    }

    #[test]
    fn classify_turn_table() {
        let table = [
            (0.0, 10.0, Turn::Straight),
            (0.0, 45.0, Turn::SlightRight),
            (0.0, 90.0, Turn::Right),
            (0.0, 150.0, Turn::SharpRight),
            (0.0, -90.0, Turn::Left),
            (0.0, 180.0, Turn::UTurn),
            // The brief had 350 -> 20, which is exactly 30 degrees (slight).
            (350.0, 15.0, Turn::Straight),
            (350.0, 20.0, Turn::SlightRight),
            (10.0, 345.0, Turn::Straight),
            (0.0, -45.0, Turn::SlightLeft),
            (0.0, -150.0, Turn::SharpLeft),
            (90.0, 270.0, Turn::UTurn),
        ];
        for (i, o, t) in table {
            assert_eq!(classify_turn(i, o), t, "{i} -> {o}");
        }
    }

    #[test]
    fn eco_prefers_moderate_speed() {
        let c = Costing::new(RouteType::Eco, RouteOptions::ALLOW_ALL);
        let cost = |s| c.edge_cost(&edge(RoadClass::Primary, s, 1000.0));
        assert!(cost(70) < cost(130));
        assert!(cost(70) < cost(30));
    }

    #[test]
    fn measures_and_shortest() {
        let e = edge(RoadClass::Primary, 72, 1000.0);
        assert!((travel_time_s(&e) - 50.0).abs() < 1e-3);
        assert!(fuel_l(&e) > 0.0);
        assert_eq!(fuel_penalty_l(Turn::Right, true), 0.03);
        assert_eq!(fuel_penalty_l(Turn::SlightRight, false), 0.0);
        let s = Costing::new(RouteType::Shortest, RouteOptions::ALLOW_ALL);
        assert_eq!(s.edge_cost(&e), 1000.0);
        assert_eq!(s.transition_cost(Turn::Left, true, true), 0.0);
        assert!(s.transition_cost(Turn::UTurn, false, false) > 0.0);
    }

    #[test]
    fn fastest_cost_matches_duration_measures() {
        let c = Costing::new(RouteType::Fastest, RouteOptions::ALLOW_ALL);
        let e = edge(RoadClass::Primary, 50, 500.0);
        assert_eq!(c.edge_cost(&e), travel_time_s(&e));
        assert_eq!(
            c.transition_cost(Turn::Left, true, true),
            time_penalty_s(Turn::Left, true)
        );
    }

    #[test]
    fn simplest_penalises_turns_signals_roundabouts() {
        let c = Costing::new(RouteType::Simplest, RouteOptions::ALLOW_ALL);
        assert_eq!(c.transition_cost(Turn::Straight, false, false), 0.0);
        assert_eq!(c.transition_cost(Turn::SlightRight, false, false), 60.0);
        assert_eq!(c.transition_cost(Turn::Straight, true, false), 15.0);
        assert_eq!(c.transition_cost(Turn::Straight, false, true), 30.0);
    }
}
