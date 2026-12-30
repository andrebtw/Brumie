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
    Graph, RoadClass, RouteError, RouteOptions, RouteRequest, RouteType, RoutingSection,
    SearchScratch, route, route_choices, snap, snap_origin,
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
                options: RouteOptions::ALLOW_ALL,
            };
            if route(&section, &req, &mut scratch).is_ok() {
                println!("candidate pair nw#{i} se#{j} routes");
                chosen = Some((req.origin, req.destination));
                break 'find;
            }
        }
    }
    let (o, d) = chosen.expect("no candidate pair routes");

    // Snapping both ends with a fresh graph, as `route` does. The search time
    // printed per type is the route time minus this.
    let runs = 5;
    let start = Instant::now();
    for _ in 0..runs {
        let mut g = Graph::new(&section);
        assert!(snap_origin(&mut g, o).is_some() && snap(&mut g, d).is_some());
    }
    let snap_time = start.elapsed() / runs;
    println!("snap (both ends): {snap_time:?}");

    for t in RouteType::ALL {
        let req = RouteRequest {
            origin: o,
            destination: d,
            route_type: t,
            options: RouteOptions::ALLOW_ALL,
        };
        let start = Instant::now();
        let r = route(&section, &req, &mut scratch).expect("route");
        let total = start.elapsed();
        println!(
            "{t:?}: {total:?} (search {:?}), {:.1} km, {:.0} min",
            total.saturating_sub(snap_time),
            r.length_m / 1000.0,
            r.duration_s / 60.0
        );
    }
    let start = Instant::now();
    let cards = route_choices(&section, o, d, RouteOptions::ALLOW_ALL, &mut scratch)
        .expect("route choices");
    println!(
        "route_choices: {:?}, {} cards",
        start.elapsed(),
        cards.len()
    );

    // A short city route (Jaude to the station in Clermont-Ferrand), where
    // snapping is most of the time.
    let (o, d) = (
        LonLat {
            lon: 3.0822,
            lat: 45.7772,
        },
        LonLat {
            lon: 3.1003,
            lat: 45.7787,
        },
    );
    let req = RouteRequest {
        origin: o,
        destination: d,
        route_type: RouteType::Fastest,
        options: RouteOptions::ALLOW_ALL,
    };
    let start = Instant::now();
    let r = route(&section, &req, &mut scratch).expect("city route");
    let total = start.elapsed();
    let start = Instant::now();
    let mut g = Graph::new(&section);
    assert!(snap_origin(&mut g, o).is_some() && snap(&mut g, d).is_some());
    let city_snap = start.elapsed();
    println!(
        "city Fastest: {total:?} (snap {city_snap:?}), {:.1} km",
        r.length_m / 1000.0
    );
    let start = Instant::now();
    let cards =
        route_choices(&section, o, d, RouteOptions::ALLOW_ALL, &mut scratch).expect("city choices");
    println!(
        "city route_choices: {:?}, {} cards",
        start.elapsed(),
        cards.len()
    );

    // Destinations on a 15x15 grid over central Clermont, from Jaude: counts
    // and times only.
    let (mut ok, mut no_route, mut other) = (0, 0, 0);
    let mut slowest = std::time::Duration::ZERO;
    let start = Instant::now();
    for i in 0..15 {
        for j in 0..15 {
            let dest = LonLat {
                lon: 3.05 + 0.07 * f64::from(i) / 14.0,
                lat: 45.76 + 0.04 * f64::from(j) / 14.0,
            };
            let req = RouteRequest {
                origin: o,
                destination: dest,
                route_type: RouteType::Fastest,
                options: RouteOptions::ALLOW_ALL,
            };
            let t = Instant::now();
            match route(&section, &req, &mut scratch) {
                Ok(_) => ok += 1,
                Err(RouteError::NoRoute) => no_route += 1,
                Err(_) => other += 1,
            }
            slowest = slowest.max(t.elapsed());
        }
    }
    println!(
        "city grid: {ok} ok, {no_route} no route, {other} other errors, total {:?}, slowest {slowest:?}",
        start.elapsed()
    );

    // Destinations snapped onto a motorway (within 15 m), from Jaude.
    let mut found = 0;
    'scan: for i in 0..40 {
        for j in 0..40 {
            let dest = LonLat {
                lon: 2.95 + 0.01 * f64::from(i),
                lat: 45.60 + 0.01 * f64::from(j),
            };
            let mut g = Graph::new(&section);
            let Some(sn) = snap(&mut g, dest) else {
                continue;
            };
            let on_motorway = g
                .edge(sn.candidates[0].edge)
                .is_some_and(|r| r.class == RoadClass::Motorway && !r.link);
            if !on_motorway || sn.distance_m > 15.0 {
                continue;
            }
            found += 1;
            let no_highways = RouteOptions {
                highways_allowed: false,
                ..RouteOptions::ALLOW_ALL
            };
            let no_tolls = RouteOptions {
                tolls_allowed: false,
                ..RouteOptions::ALLOW_ALL
            };
            for (name, options) in [
                ("highways off", no_highways),
                ("tolls off", no_tolls),
                ("all allowed", RouteOptions::ALLOW_ALL),
            ] {
                let req = RouteRequest {
                    origin: o,
                    destination: dest,
                    route_type: RouteType::Fastest,
                    options,
                };
                let start = Instant::now();
                let r = route(&section, &req, &mut scratch);
                let last_class = r
                    .as_ref()
                    .ok()
                    .and_then(|r| r.edges.last().copied())
                    .and_then(|e| g.edge(e))
                    .map(|e| e.class);
                println!(
                    "motorway dest #{found} {name}: {:?} in {:?}, arrives on {last_class:?}",
                    r.as_ref().map(|_| ()).map_err(|e| *e),
                    start.elapsed()
                );
            }
            let start = Instant::now();
            let cards = route_choices(&section, o, dest, RouteOptions::ALLOW_ALL, &mut scratch)
                .map(|c| c.len());
            println!(
                "motorway dest #{found} route_choices: {cards:?} cards in {:?}",
                start.elapsed()
            );
            if found == 3 {
                break 'scan;
            }
        }
    }
}
