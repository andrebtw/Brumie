// SPDX-License-Identifier: GPL-3.0-or-later
//! Searches on the committed Clermont-Ferrand fixture (BAN addresses and OSM
//! places). Assertion messages name the case only: never coordinates, never
//! result lists.
use std::path::PathBuf;

use brumie_core::geo::LonLat;
use brumie_core::pack::{Pack, PublicKey, SectionKind};
use brumie_core::search::{
    CATEGORIES, EntryKind, SearchIndex, SearchResult, SearchScratch, search,
};

/// Reference point: Place de Jaude.
const JAUDE: LonLat = LonLat {
    lon: 3.0822,
    lat: 45.7772,
};
const MAX: usize = 8;

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name)
}

/// Runs `f` on the fixture's Search section.
fn with_index(f: impl FnOnce(&SearchIndex<'_>, &mut SearchScratch)) {
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let key: [u8; 32] = std::fs::read(testdata("dev.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(key))]).expect("open fixture");
    pack.verify_sections().expect("verify fixture");
    let section = pack
        .section(SectionKind::Search)
        .expect("fixture has a Search section");
    let index = SearchIndex::open(section).expect("search section opens");
    f(&index, &mut SearchScratch::new());
}

/// The id of the category mapped from this OSM tag.
fn category_of(key: &str, value: &str) -> u16 {
    CATEGORIES
        .iter()
        .find(|c| c.osm.contains(&(key, value)))
        .map(|c| c.id)
        .expect("category exists")
}

/// BAN keeps each commune's spelling of street types ("place de Jaude" in
/// Clermont-Ferrand), so street names compare case-insensitively.
fn is_street(r: &SearchResult<'_>, name: &str) -> bool {
    r.entry.kind == EntryKind::Street && r.entry.name.eq_ignore_ascii_case(name)
}

#[test]
fn fixture_credits_ban() {
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let key: [u8; 32] = std::fs::read(testdata("dev.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(key))]).expect("open fixture");
    let m = pack.manifest();
    assert_eq!(
        m.attribution,
        "© OpenStreetMap contributors · Base Adresse Nationale"
    );
    assert_ne!(m.ban_date, 0, "fixture has a BAN date");
}

#[test]
fn street_exact() {
    with_index(|i, sc| {
        let r = search(i, "place de jaude", JAUDE, sc, MAX);
        assert!(
            r.first().is_some_and(|r| is_street(r, "Place de Jaude")),
            "place de jaude: first result is not the street Place de Jaude"
        );
    });
}

#[test]
fn street_with_typos() {
    with_index(|i, sc| {
        let r = search(i, "plce de jaud", JAUDE, sc, MAX);
        assert!(
            r.first().is_some_and(|r| is_street(r, "Place de Jaude")),
            "plce de jaud: first result is not the street Place de Jaude"
        );
    });
}

#[test]
fn commune_first() {
    with_index(|i, sc| {
        let r = search(i, "clermont", JAUDE, sc, MAX);
        assert!(
            r.first().is_some_and(
                |r| r.entry.kind == EntryKind::Commune && r.entry.name == "Clermont-Ferrand"
            ),
            "clermont: first result is not the commune Clermont-Ferrand"
        );
    });
}

#[test]
fn street_in_top_three() {
    with_index(|i, sc| {
        let r = search(i, "rue blatin", JAUDE, sc, MAX);
        assert!(
            r.iter().take(3).any(|r| is_street(r, "Rue Blatin")),
            "rue blatin: Rue Blatin not in the top 3"
        );
    });
}

#[test]
fn house_number_found() {
    with_index(|i, sc| {
        let r = search(i, "10 rue blatin", JAUDE, sc, MAX);
        let hit = r.iter().find(|r| is_street(r, "Rue Blatin"));
        assert!(
            hit.is_some_and(|r| r.house == Some((10, 0)) && r.number_found),
            "10 rue blatin: house 10 of Rue Blatin not found"
        );
    });
}

#[test]
fn house_number_missing() {
    with_index(|i, sc| {
        let r = search(i, "999 rue blatin", JAUDE, sc, MAX);
        let hit = r.iter().find(|r| is_street(r, "Rue Blatin"));
        assert!(
            hit.is_some_and(|r| r.house == Some((999, 0)) && !r.number_found),
            "999 rue blatin: Rue Blatin not returned with number not found"
        );
    });
}

#[test]
fn pharmacy_category() {
    let pharmacy = category_of("amenity", "pharmacy");
    with_index(|i, sc| {
        let r = search(i, "pharmacie", JAUDE, sc, MAX);
        assert!(
            r.iter()
                .take(3)
                .any(|r| r.entry.kind == EntryKind::Place && r.entry.category == pharmacy),
            "pharmacie: no pharmacy in the top 3"
        );
    });
}

#[test]
fn fuel_category() {
    let fuel = category_of("amenity", "fuel");
    with_index(|i, sc| {
        let r = search(i, "station essence", JAUDE, sc, MAX);
        assert!(
            r.iter()
                .any(|r| r.entry.kind == EntryKind::Place && r.entry.category == fuel),
            "station essence: no fuel station"
        );
    });
}
