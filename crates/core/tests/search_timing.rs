// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-keystroke search timing on the large Puy-de-Dome pack (git-ignored, so
//! the test is `#[ignore]`d and skips when the file is missing). Run with:
//! `cargo test --release -p brumie-core --test search_timing -- --ignored --nocapture`
//! Prints durations and counts only, never a query, a result or a coordinate
//! (queries are named by their index in `QUERIES`).
use std::path::PathBuf;
use std::time::{Duration, Instant};

use brumie_core::geo::LonLat;
use brumie_core::pack::{Pack, PublicKey, SectionKind};
use brumie_core::search::{SearchIndex, SearchScratch, search};

/// Reference point: Place de Jaude, Clermont-Ferrand.
const JAUDE: LonLat = LonLat {
    lon: 3.0822,
    lat: 45.7772,
};
/// Results asked per keystroke, as in the viewer.
const MAX: usize = 8;

/// Streets with numbers, typos, places, categories, communes and very common
/// words ("rue", "de").
const QUERIES: [&str; 20] = [
    "10 rue blatin",
    "place de jaude",
    "plce de jaud",
    "12 avenue jean jaures",
    "avenue de la republique clermont",
    "rue",
    "de",
    "pharmacie",
    "station essence",
    "boulangerie chamalieres",
    "clermont ferrand",
    "riom",
    "issoire",
    "puy de dome",
    "montferrand",
    "avenue des etats unis",
    "rue du 8 mai 1945",
    "rue du 11 novembre 63000",
    "boulevard lafayete",
    "chemin de la croix",
];

fn root(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

/// Every prefix of `q` ending on a char boundary, as typed one char at a time.
fn keystrokes(q: &str) -> impl Iterator<Item = &str> {
    q.char_indices().map(move |(i, c)| &q[..i + c.len_utf8()])
}

#[test]
#[ignore = "needs data/puy-de-dome.brumiepack"]
fn puy_de_dome_per_keystroke() {
    let Ok(bytes) = std::fs::read(root("data/puy-de-dome.brumiepack")) else {
        println!("pack missing, skipping");
        return;
    };
    let key: [u8; 32] = std::fs::read(root("testdata/dev.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(key))]).expect("open pack");
    let Some(section) = pack.section(SectionKind::Search) else {
        println!("pack has no Search section, skipping");
        return;
    };
    let start = Instant::now();
    let index = SearchIndex::open(section).expect("search section opens");
    println!(
        "search section: {} bytes, {} entries, {} tokens, opened in {:?}",
        section.len(),
        index.entry_count(),
        index.token_count(),
        start.elapsed()
    );
    let mut scratch = SearchScratch::new();

    // Warm-up pass, untimed.
    for q in QUERIES {
        for k in keystrokes(q) {
            search(&index, k, JAUDE, &mut scratch, MAX);
        }
    }

    let (mut total, mut max, mut count) = (Duration::ZERO, Duration::ZERO, 0u32);
    let mut slowest = (0, 0);
    for (qi, q) in QUERIES.iter().enumerate() {
        let (mut q_max, mut q_total, mut last_results) = (Duration::ZERO, Duration::ZERO, 0);
        for (ki, k) in keystrokes(q).enumerate() {
            let t = Instant::now();
            let r = search(&index, k, JAUDE, &mut scratch, MAX);
            let d = t.elapsed();
            last_results = r.len();
            q_total += d;
            q_max = q_max.max(d);
            if d > max {
                max = d;
                slowest = (qi, ki + 1);
            }
            count += 1;
        }
        total += q_total;
        println!(
            "query #{qi}: {} keystrokes, max {:.2} ms, mean {:.2} ms, {last_results} results at the end",
            keystrokes(q).count(),
            ms(q_max),
            ms(q_total) / keystrokes(q).count() as f64
        );
    }
    println!(
        "{count} keystrokes: max {:.2} ms (query #{} at keystroke {}), mean {:.2} ms (target max < 20 ms)",
        ms(max),
        slowest.0,
        slowest.1,
        ms(total) / f64::from(count)
    );
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}
