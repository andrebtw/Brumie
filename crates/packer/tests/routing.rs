// SPDX-License-Identifier: GPL-3.0-or-later
//! OSM data in memory, through the packer, into core's router.

use brumie_core::geo::LonLat;
use brumie_core::routing::{
    ManeuverKind, RouteError, RouteOptions, RouteRequest, RouteType, RoutingSection, SearchScratch,
    route,
};
use brumie_packer::osm::graph::{MIN_COMPONENT_EDGES, build};
use brumie_packer::osm::{OsmData, OsmNode, OsmRestriction, OsmWay, RestrictionKind};

const N: i64 = 8;
const LON0: f64 = 3.0;
const LAT0: f64 = 45.7;
const DLON: f64 = 0.002;
const DLAT: f64 = 0.0015;

fn id(r: i64, c: i64) -> i64 {
    100 + r * 100 + c
}

fn pos(r: i64, c: i64) -> LonLat {
    LonLat {
        lon: LON0 + c as f64 * DLON,
        lat: LAT0 + r as f64 * DLAT,
    }
}

fn tags(p: &[(&str, &str)]) -> Vec<(String, String)> {
    p.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// An 8x8 grid: row 0 ("Rue Basse") and column 7 ("Rue Est") are primary
/// roads, the rest residential streets. Each row and column is one way.
fn grid() -> OsmData {
    let mut d = OsmData::default();
    for r in 0..N {
        for c in 0..N {
            let p = pos(r, c);
            d.nodes.push(OsmNode {
                id: id(r, c),
                lon: p.lon,
                lat: p.lat,
                tags: vec![],
            });
        }
    }
    for r in 0..N {
        let (hw, name) = if r == 0 {
            ("primary", "Rue Basse".to_string())
        } else {
            ("residential", format!("Rue L{r}"))
        };
        d.ways.push(OsmWay {
            id: 1000 + r,
            nodes: (0..N).map(|c| id(r, c)).collect(),
            tags: tags(&[("highway", hw), ("name", &name)]),
        });
    }
    for c in 0..N {
        let (hw, name) = if c == N - 1 {
            ("primary", "Rue Est".to_string())
        } else {
            ("residential", format!("Rue C{c}"))
        };
        d.ways.push(OsmWay {
            id: 2000 + c,
            nodes: (0..N).map(|r| id(r, c)).collect(),
            tags: tags(&[("highway", hw), ("name", &name)]),
        });
    }
    // A stub street east of the corner: a turn is only announced where the
    // node has another option.
    let p = pos(0, N);
    d.nodes.push(OsmNode {
        id: id(0, N),
        lon: p.lon,
        lat: p.lat,
        tags: vec![],
    });
    d.ways.push(OsmWay {
        id: 4000,
        nodes: vec![id(0, N - 1), id(0, N)],
        tags: tags(&[("highway", "residential"), ("name", "Impasse")]),
    });
    d
}

fn streets(bytes: &[u8], from: LonLat, to: LonLat) -> Vec<(ManeuverKind, String)> {
    let section = RoutingSection::open(bytes).expect("section opens");
    let req = RouteRequest {
        origin: from,
        destination: to,
        route_type: RouteType::Fastest,
        options: RouteOptions::ALLOW_ALL,
    };
    let r = route(&section, &req, &mut SearchScratch::new()).expect("route found");
    r.maneuvers
        .iter()
        .map(|m| (m.kind, m.street.clone()))
        .collect()
}

#[test]
fn routes_over_the_built_graph() {
    let (bytes, stats) = build(&grid()).unwrap();
    // 8 rows and 8 columns of 7 edges each, plus the stub.
    assert_eq!(stats.edges, 2 * 8 * 7 + 1);
    assert!(stats.edges >= MIN_COMPONENT_EDGES);
    assert_eq!(stats.dropped_components, 0);
    let m = streets(&bytes, pos(0, 0), pos(7, 7));
    let names: Vec<&str> = m.iter().map(|(_, s)| s.as_str()).collect();
    assert_eq!(names, ["Rue Basse", "Rue Est", "Rue Est"], "{m:?}");
    assert_eq!(m[0].0, ManeuverKind::Depart);
    assert_eq!(m[1].0, ManeuverKind::Left);
    assert_eq!(m[2].0, ManeuverKind::Arrive);
}

#[test]
fn oneway_is_respected() {
    let mut d = grid();
    // Rue Basse becomes oneway westwards (against the way): the fast route
    // east along it is gone, the router must go round.
    d.ways[0].tags.push(("oneway".into(), "-1".into()));
    let (bytes, _) = build(&d).unwrap();
    let m = streets(&bytes, pos(0, 0), pos(0, 7));
    assert!(m.iter().any(|(_, s)| s != "Rue Basse"), "{m:?}");
}

#[test]
fn turn_restriction_is_honoured() {
    // No turn from Rue Basse onto Rue Est at the corner (0,7). Both ways end
    // at that node, as OSM mappers are asked to cut them.
    let mut d = grid();
    let corner = id(0, N - 1);
    d.restrictions.push(OsmRestriction {
        kind: RestrictionKind::No,
        from_way: 1000,
        via_node: Some(corner),
        to_way: 2000 + N - 1,
    });
    let (bytes, stats) = build(&d).unwrap();
    assert_eq!(stats.restrictions, 1);
    assert_eq!(stats.dropped_restrictions, 0);
    let m = streets(&bytes, pos(0, 0), pos(7, 7));
    // The turn at the corner is forbidden, so the route does not take Rue
    // Est straight from Rue Basse's end.
    let names: Vec<&str> = m.iter().map(|(_, s)| s.as_str()).collect();
    assert_ne!(names, ["Rue Basse", "Rue Est", "Rue Est"], "{m:?}");
}

#[test]
fn a_small_island_is_not_routable() {
    let mut d = grid();
    for i in 0..4 {
        d.nodes.push(OsmNode {
            id: 900_000 + i,
            lon: 5.0 + i as f64 * 0.001,
            lat: 46.0,
            tags: vec![],
        });
    }
    d.ways.push(OsmWay {
        id: 9000,
        nodes: (0..4).map(|i| 900_000 + i).collect(),
        tags: tags(&[("highway", "residential")]),
    });
    let (bytes, stats) = build(&d).unwrap();
    assert_eq!(stats.dropped_components, 1);
    let section = RoutingSection::open(&bytes).unwrap();
    let req = RouteRequest {
        origin: LonLat {
            lon: 5.0005,
            lat: 46.0,
        },
        destination: pos(7, 7),
        route_type: RouteType::Fastest,
        options: RouteOptions::ALLOW_ALL,
    };
    // The origin is on the island's road (well within 500 m of it): had the
    // island been kept, snapping would have found it.
    let err = route(&section, &req, &mut SearchScratch::new()).unwrap_err();
    assert!(matches!(err, RouteError::NoRoadNearOrigin), "{err:?}");
}

#[test]
fn a_bollard_closes_the_road() {
    // A bollard on Rue Basse at column 3: the route east along it must leave
    // it before the bollard and come back after.
    let mut d = grid();
    let b = d.nodes.iter_mut().find(|n| n.id == id(0, 3)).unwrap();
    b.tags = tags(&[("barrier", "bollard")]);
    let (bytes, _) = build(&d).unwrap();
    let m = streets(&bytes, pos(0, 0), pos(0, 7));
    assert!(m.iter().any(|(_, s)| s != "Rue Basse"), "{m:?}");

    // The same node open to motor vehicles changes nothing.
    let mut d = grid();
    let b = d.nodes.iter_mut().find(|n| n.id == id(0, 3)).unwrap();
    b.tags = tags(&[("barrier", "bollard"), ("motor_vehicle", "yes")]);
    let (bytes, _) = build(&d).unwrap();
    let m = streets(&bytes, pos(0, 0), pos(0, 7));
    assert!(m.iter().all(|(_, s)| s == "Rue Basse"), "{m:?}");
}
