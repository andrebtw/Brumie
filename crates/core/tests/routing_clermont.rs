// SPDX-License-Identifier: GPL-3.0-or-later
//! Routes on the committed Clermont-Ferrand fixture (real OSM data).
//! Assertion messages never contain coordinates or shapes.
use std::path::PathBuf;

use brumie_core::geo::LonLat;
use brumie_core::pack::{Pack, PublicKey, SectionKind};
use brumie_core::routing::{
    RouteError, RouteOptions, RouteRequest, RouteType, RoutingSection, SearchScratch, route,
    route_choices,
};

const JAUDE: LonLat = LonLat {
    lon: 3.0822,
    lat: 45.7772,
};
const STATION: LonLat = LonLat {
    lon: 3.1003,
    lat: 45.7787,
};

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name)
}

/// Runs `f` on the fixture's routing section.
fn with_section(f: impl FnOnce(&RoutingSection<'_>)) {
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let key: [u8; 32] = std::fs::read(testdata("dev.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(key))]).expect("open fixture");
    pack.verify_sections().expect("verify fixture");
    let routing = pack
        .section(SectionKind::Routing)
        .expect("fixture has a Routing section");
    let section = RoutingSection::open(routing).expect("routing section opens");
    f(&section);
}

#[test]
fn jaude_to_station() {
    with_section(|section| {
        let req = RouteRequest {
            origin: JAUDE,
            destination: STATION,
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        };
        let r = route(section, &req, &mut SearchScratch::new()).expect("route found");
        assert!(
            (1_400.0..=4_000.0).contains(&r.length_m),
            "length_m = {:.0}",
            r.length_m
        );
        assert!(
            (120.0..=900.0).contains(&r.duration_s),
            "duration_s = {:.0}",
            r.duration_s
        );
    });
}

#[test]
fn all_types_route() {
    with_section(|section| {
        let cards = route_choices(
            section,
            JAUDE,
            STATION,
            RouteOptions::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("route choices");
        assert!(!cards.is_empty());
        for t in RouteType::ALL {
            assert!(
                cards.iter().any(|c| c.types.contains(&t)),
                "{t:?} has no card"
            );
        }
        let length = |t: RouteType| {
            cards
                .iter()
                .find(|c| c.types.contains(&t))
                .map(|c| c.route.length_m)
                .unwrap()
        };
        let (shortest, fastest) = (length(RouteType::Shortest), length(RouteType::Fastest));
        assert!(
            shortest <= fastest,
            "Shortest {shortest:.0} m > Fastest {fastest:.0} m"
        );
    });
}

#[test]
fn far_point_errors() {
    with_section(|section| {
        let req = RouteRequest {
            origin: LonLat {
                lon: 3.0,
                lat: 45.0,
            },
            destination: STATION,
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        };
        let r = route(section, &req, &mut SearchScratch::new());
        assert_eq!(r.err(), Some(RouteError::NoRoadNearOrigin));
    });
}

/// Fewer than 50 junctions can be reached from the road nearest to Jaude, so
/// other trips start on another one.
#[test]
fn a_trip_to_the_same_spot_does_not_drive() {
    with_section(|section| {
        for t in RouteType::ALL {
            let req = RouteRequest {
                origin: JAUDE,
                destination: JAUDE,
                route_type: t,
                options: RouteOptions::ALLOW_ALL,
            };
            let r = route(section, &req, &mut SearchScratch::new()).expect("route found");
            assert!(r.length_m < 1.0, "{t:?}: a loop of {:.0} m", r.length_m);
        }
    });
}
