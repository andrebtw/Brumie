// SPDX-License-Identifier: GPL-3.0-or-later
//! Timing baseline on the large Puy-de-Dome pack (git-ignored, so the test is
//! `#[ignore]`d and skips when the file is missing). Run with:
//! `cargo test --release -p brumie-core --test routing_timing -- --ignored --nocapture`
//! Prints durations, lengths and counts only, never coordinates.
use std::path::PathBuf;
use std::time::Instant;

use brumie_core::geo::LonLat;
use brumie_core::pack::{Pack, PublicKey, SectionKind};
use brumie_core::routing::{
    RouteRequest, RouteType, RoutingSection, SearchScratch, route, route_choices,
};

fn root(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

#[test]
#[ignore = "needs data/puy-de-dome.brumiepack"]
fn puy_de_dome_corner_to_corner() {
    let Ok(bytes) = std::fs::read(root("data/puy-de-dome.brumiepack")) else {
        println!("pack missing, skipping");
        return;
    };
    let key: [u8; 32] = std::fs::read(root("testdata/dev.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(key))]).expect("open pack");
    let section =
        RoutingSection::open(pack.section(SectionKind::Routing).expect("routing section"))
            .expect("routing section opens");
    let mut scratch = SearchScratch::new();

    // Candidates ordered from the corners inward (towns). Only indices are printed.
    let nw = [(2.42, 46.22), (2.60, 46.18), (2.84, 46.16)];
    let se = [(3.95, 45.31), (3.74, 45.55), (3.38, 45.29)];
    let mut chosen = None;
    'find: for (i, n) in nw.iter().enumerate() {
        for (j, s) in se.iter().enumerate() {
            let req = RouteRequest {
                origin: LonLat { lon: n.0, lat: n.1 },
                destination: LonLat { lon: s.0, lat: s.1 },
                route_type: RouteType::Fastest,
                tolls_allowed: true,
            };
            if route(&section, &req, &mut scratch).is_ok() {
                println!("candidate pair nw#{i} se#{j} routes");
                chosen = Some((req.origin, req.destination));
                break 'find;
            }
        }
    }
    let (o, d) = chosen.expect("no candidate pair routes");

    for t in RouteType::ALL {
        let req = RouteRequest {
            origin: o,
            destination: d,
            route_type: t,
            tolls_allowed: true,
        };
        let start = Instant::now();
        let r = route(&section, &req, &mut scratch).expect("route");
        println!(
            "{t:?}: {:?}, {:.1} km, {:.0} min",
            start.elapsed(),
            r.length_m / 1000.0,
            r.duration_s / 60.0
        );
    }
    let start = Instant::now();
    let cards = route_choices(&section, o, d, &mut scratch).expect("route choices");
    println!(
        "route_choices: {:?}, {} cards",
        start.elapsed(),
        cards.len()
    );
}
