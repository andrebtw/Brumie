// SPDX-License-Identifier: GPL-3.0-or-later
//! Search section assembly from synthetic BAN rows and OSM search data.
//! Assertion messages name the case only, never positions.

use brumie_core::geo::LonLat;
use brumie_core::search::{
    CATEGORIES, Entry, EntryKind, HouseNumber, SearchIndex, SearchScratch, search,
};
use brumie_packer::ban::BanRow;
use brumie_packer::osm::places::{OsmAddress, OsmPlace, OsmPoi, OsmRoad, OsmSearchData};
use brumie_packer::search::build_search;

/// Clermont-Ferrand, Place de Jaude area.
const P: LonLat = LonLat {
    lon: 3.0830,
    lat: 45.7772,
};
/// Degrees of latitude per metre.
const LAT_PER_M: f64 = 1.0 / 111_195.0;

fn north(p: LonLat, m: f64) -> LonLat {
    LonLat {
        lon: p.lon,
        lat: p.lat + m * LAT_PER_M,
    }
}

fn row(
    numero: u32,
    rep: &str,
    voie: &str,
    cp: &str,
    insee: &str,
    commune: &str,
    at: LonLat,
) -> BanRow {
    BanRow {
        numero,
        rep: rep.into(),
        nom_voie: voie.into(),
        code_postal: cp.into(),
        code_insee: insee.into(),
        nom_commune: commune.into(),
        lon: at.lon,
        lat: at.lat,
        nom_ld: String::new(),
    }
}

fn clermont(numero: u32, rep: &str, voie: &str, at: LonLat) -> BanRow {
    row(numero, rep, voie, "63000", "63113", "Clermont-Ferrand", at)
}

fn chamalieres(numero: u32, voie: &str, at: LonLat) -> BanRow {
    row(numero, "", voie, "63400", "63075", "Chamalières", at)
}

fn entries<'a>(idx: &SearchIndex<'a>) -> Vec<(u32, Entry<'a>)> {
    (0..idx.entry_count())
        .map(|id| (id, idx.entry(id).expect("valid entry")))
        .collect()
}

fn named<'a>(idx: &SearchIndex<'a>, kind: EntryKind, name: &str) -> Vec<(u32, Entry<'a>)> {
    entries(idx)
        .into_iter()
        .filter(|(_, e)| e.kind == kind && e.name == name)
        .collect()
}

fn numbers(idx: &SearchIndex, id: u32) -> Vec<HouseNumber> {
    idx.house_numbers(id).collect()
}

fn close(a: LonLat, b: LonLat) -> bool {
    (a.lon - b.lon).abs() < 1e-6 && (a.lat - b.lat).abs() < 1e-6
}

fn commune_name<'a>(idx: &SearchIndex<'a>, e: &Entry) -> &'a str {
    idx.entry(e.commune.expect("has a commune")).unwrap().name
}

fn place(name: &str, kind: &str, at: LonLat) -> OsmPlace {
    OsmPlace {
        name: name.into(),
        place: kind.into(),
        pos: at,
        feature_id: None,
    }
}

fn address(number: &str, street: &str, at: LonLat) -> OsmAddress {
    OsmAddress {
        housenumber: number.into(),
        street: street.into(),
        city: None,
        postcode: None,
        pos: at,
    }
}

fn category_id(word: &str) -> u16 {
    CATEGORIES
        .iter()
        .find(|c| c.words.contains(&word))
        .expect("category")
        .id
}

#[test]
fn ban_groups_streets() {
    let ban = vec![
        clermont(10, "", "Rue Blatin", P),
        clermont(10, "bis", "Rue Blatin", north(P, 5.0)),
        clermont(12, "", "Rue Blatin", north(P, 20.0)),
        // Same number again (another position for the same address): deduped.
        clermont(10, "", "Rue Blatin", north(P, 2.0)),
        // Same street, other spelling: same group.
        clermont(14, "", "rue  BLATIN", north(P, 30.0)),
        clermont(3, "", "Place de Jaude", north(P, 300.0)),
    ];
    let (bytes, stats) = build_search(&ban, &OsmSearchData::default());
    let idx = SearchIndex::open(&bytes).expect("open");

    let communes = named(&idx, EntryKind::Commune, "Clermont-Ferrand");
    assert_eq!(communes.len(), 1, "one commune");
    assert_eq!(communes[0].1.detail, "Puy-de-Dôme");

    let streets = named(&idx, EntryKind::Street, "Rue Blatin");
    assert_eq!(streets.len(), 1, "one Rue Blatin");
    let (id, e) = streets[0];
    assert_eq!(e.detail, "63000");
    assert_eq!(e.commune, Some(communes[0].0));
    let nums: Vec<(u16, u8)> = numbers(&idx, id)
        .iter()
        .map(|n| (n.number, n.suffix))
        .collect();
    assert_eq!(nums, vec![(10, 0), (10, 1), (12, 0), (14, 0)]);
    // Position: the number closest to the median number.
    assert!(close(e.pos, north(P, 20.0)), "street position");
    assert_eq!(named(&idx, EntryKind::Street, "Place de Jaude").len(), 1);
    assert_eq!(stats.communes, 1);
    assert_eq!(stats.streets, 2);
}

#[test]
fn lieu_dit_entry() {
    let mut ld = clermont(99999, "", "Les Gravouses", north(P, 2000.0));
    ld.nom_ld = "Lieu-dit les Gravouses".into();
    let mut bare = clermont(99999, "", "Le Bourg", north(P, 3000.0));
    bare.nom_ld = String::new();
    let ban = vec![clermont(1, "", "Rue Blatin", P), ld, bare];
    let (bytes, _) = build_search(&ban, &OsmSearchData::default());
    let idx = SearchIndex::open(&bytes).expect("open");

    let found = named(&idx, EntryKind::Street, "Lieu-dit les Gravouses");
    assert_eq!(found.len(), 1, "lieu-dit from nom_ld");
    assert!(numbers(&idx, found[0].0).is_empty(), "no numbers");
    assert!(close(found[0].1.pos, north(P, 2000.0)), "row position");
    assert_eq!(commune_name(&idx, &found[0].1), "Clermont-Ferrand");
    assert_eq!(
        named(&idx, EntryKind::Street, "Le Bourg").len(),
        1,
        "lieu-dit from nom_voie"
    );
}

#[test]
fn osm_road_added_only_without_ban_twin() {
    let ban = vec![clermont(10, "", "Rue Blatin", P)];
    let osm = OsmSearchData {
        roads: vec![
            OsmRoad {
                name: "Rue BLATIN".into(),
                pos: north(P, 100.0),
                length_m: 400.0,
            },
            OsmRoad {
                name: "Avenue de l'Europe".into(),
                pos: north(P, 500.0),
                length_m: 100.0,
            },
            OsmRoad {
                name: "Av. de l'Europe".into(),
                pos: north(P, 700.0),
                length_m: 300.0,
            },
        ],
        ..OsmSearchData::default()
    };
    let (bytes, stats) = build_search(&ban, &osm);
    let idx = SearchIndex::open(&bytes).expect("open");

    let blatin: Vec<_> = entries(&idx)
        .into_iter()
        .filter(|(_, e)| e.kind == EntryKind::Street && e.name.to_lowercase() == "rue blatin")
        .collect();
    assert_eq!(blatin.len(), 1, "BAN twin skipped");
    assert_eq!(blatin[0].1.name, "Rue Blatin");

    let europe: Vec<_> = entries(&idx)
        .into_iter()
        .filter(|(_, e)| e.kind == EntryKind::Street && e.name.contains("Europe"))
        .collect();
    assert_eq!(europe.len(), 1, "one entry per normalized name");
    assert_eq!(europe[0].1.name, "Av. de l'Europe", "longest way's name");
    assert!(
        close(europe[0].1.pos, north(P, 700.0)),
        "longest way's point"
    );
    assert_eq!(commune_name(&idx, &europe[0].1), "Clermont-Ferrand");
    assert_eq!(europe[0].1.detail, "63000");
    assert_eq!(stats.osm_roads, 1);
}

#[test]
fn osm_address_dedup_200m() {
    // Clermont is centred on P, Chamalières 800 m north of it: a point 500 m
    // north of P is nearer Chamalières.
    let ban = vec![
        clermont(10, "", "Rue Blatin", P),
        chamalieres(1, "Avenue de Royat", north(P, 800.0)),
    ];
    let osm = OsmSearchData {
        addresses: vec![
            address("10", "Rue Blatin", north(P, 50.0)),
            // 500 m away: not a twin. Its addr:city keeps it out of the BAN
            // street 500 m away (which would absorb the same number).
            OsmAddress {
                city: Some("Chamalières".into()),
                ..address("10", "Rue Blatin", north(P, 500.0))
            },
            // Not in BAN: goes into the BAN street's table.
            address("12bis", "rue blatin", north(P, 30.0)),
            // Not parseable as a house number: ignored.
            address("10-12", "Rue Blatin", north(P, 40.0)),
        ],
        ..OsmSearchData::default()
    };
    let (bytes, stats) = build_search(&ban, &osm);
    let idx = SearchIndex::open(&bytes).expect("open");

    let streets = named(&idx, EntryKind::Street, "Rue Blatin");
    assert_eq!(streets.len(), 2, "BAN street plus one new OSM street");
    let in_clermont = streets
        .iter()
        .find(|(_, e)| commune_name(&idx, e) == "Clermont-Ferrand")
        .expect("Clermont street");
    let nums = numbers(&idx, in_clermont.0);
    let keys: Vec<(u16, u8)> = nums.iter().map(|n| (n.number, n.suffix)).collect();
    assert_eq!(
        keys,
        vec![(10, 0), (12, 1)],
        "50 m twin dropped, 12 bis added"
    );
    assert!(close(nums[0].pos, P), "BAN position kept");

    let in_chamalieres = streets
        .iter()
        .find(|(_, e)| commune_name(&idx, e) == "Chamalières")
        .expect("street in the nearest commune");
    let nums = numbers(&idx, in_chamalieres.0);
    assert_eq!(nums.len(), 1, "500 m away kept");
    assert_eq!((nums[0].number, nums[0].suffix), (10, 0));
    assert!(close(nums[0].pos, north(P, 500.0)), "OSM position");
    assert!(
        close(in_chamalieres.1.pos, north(P, 500.0)),
        "street position"
    );
    assert_eq!(stats.osm_addresses, 2);
    assert_eq!(stats.osm_address_twins, 1);
}

#[test]
fn osm_address_city_picks_commune() {
    let ban = vec![
        clermont(10, "", "Rue Blatin", P),
        chamalieres(1, "Avenue de Royat", north(P, 3000.0)),
    ];
    let mut a = address("5", "Rue des Lilas", north(P, 100.0));
    a.city = Some("CHAMALIERES".into());
    let osm = OsmSearchData {
        addresses: vec![a, address("7", "Rue des Lilas", north(P, 120.0))],
        ..OsmSearchData::default()
    };
    let (bytes, _) = build_search(&ban, &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    let lilas = named(&idx, EntryKind::Street, "Rue des Lilas");
    let communes: Vec<&str> = lilas.iter().map(|(_, e)| commune_name(&idx, e)).collect();
    // The first address names its city; the second has none and takes the
    // nearest commune (Clermont).
    assert_eq!(communes.len(), 2, "two streets");
    assert!(communes.contains(&"Chamalières"), "addr:city commune");
    assert!(communes.contains(&"Clermont-Ferrand"), "nearest commune");
}

#[test]
fn osm_town_without_ban_commune() {
    let ban = vec![clermont(10, "", "Rue Blatin", P)];
    let town = north(P, 40_000.0);
    let osm = OsmSearchData {
        places: vec![
            // Same name as the BAN commune, 2 km away: becomes its position.
            place("Clermont-Ferrand", "city", north(P, 2000.0)),
            // No BAN commune of that name: a commune entry of its own.
            place("Riom", "town", town),
            // A same-named village far away is a separate commune.
            place("Clermont-Ferrand", "village", north(P, 60_000.0)),
            place("Montferrand", "suburb", north(P, 1500.0)),
        ],
        ..OsmSearchData::default()
    };
    let (bytes, stats) = build_search(&ban, &osm);
    let idx = SearchIndex::open(&bytes).expect("open");

    let clermont = named(&idx, EntryKind::Commune, "Clermont-Ferrand");
    assert_eq!(clermont.len(), 2, "BAN commune and the far village");
    assert!(
        clermont.iter().any(|(_, e)| close(e.pos, north(P, 2000.0))),
        "OSM node position"
    );
    let riom = named(&idx, EntryKind::Commune, "Riom");
    assert_eq!(riom.len(), 1, "OSM-only commune");
    assert!(close(riom[0].1.pos, town), "town position");
    assert_eq!(riom[0].1.detail, "Puy-de-Dôme", "département of nearest");
    assert_eq!(riom[0].1.commune, None);

    let suburb = named(&idx, EntryKind::Locality, "Montferrand");
    assert_eq!(suburb.len(), 1, "locality");
    assert_eq!(suburb[0].1.detail, "");
    assert_eq!(commune_name(&idx, &suburb[0].1), "Clermont-Ferrand");
    assert_eq!(stats.communes, 3);
    assert_eq!(stats.osm_communes, 2);
    assert_eq!(stats.localities, 1);
}

#[test]
fn places_get_nearest_commune() {
    let ban = vec![
        clermont(10, "", "Rue Blatin", P),
        chamalieres(1, "Avenue de Royat", north(P, 3000.0)),
    ];
    let pharmacy = category_id("pharmacie");
    let fuel = category_id("essence");
    let osm = OsmSearchData {
        pois: vec![
            OsmPoi {
                name: Some("Pharmacie du Centre".into()),
                category: pharmacy,
                pos: north(P, 2600.0),
                feature_id: None,
                street: None,
                housenumber: None,
            },
            OsmPoi {
                name: None,
                category: fuel,
                pos: north(P, 400.0),
                feature_id: None,
                street: None,
                housenumber: None,
            },
        ],
        ..OsmSearchData::default()
    };
    let (bytes, stats) = build_search(&ban, &osm);
    let idx = SearchIndex::open(&bytes).expect("open");

    let ph = named(&idx, EntryKind::Place, "Pharmacie du Centre");
    assert_eq!(ph.len(), 1, "named place");
    assert_eq!(ph[0].1.category, pharmacy);
    assert_eq!(commune_name(&idx, &ph[0].1), "Chamalières");
    assert_eq!(ph[0].1.detail, "");
    // The nearest BAN row is 400 m away: no street.
    assert_eq!((ph[0].1.street, ph[0].1.house), ("", None));

    let st = named(&idx, EntryKind::Place, "");
    assert_eq!(st.len(), 1, "unnamed place has no name");
    assert_eq!(st[0].1.category, fuel);
    assert_eq!(commune_name(&idx, &st[0].1), "Clermont-Ferrand");
    assert_eq!(stats.places, 2);
}

#[test]
fn end_to_end_searchable() {
    let ban = vec![
        clermont(8, "", "Rue Blatin", P),
        clermont(10, "", "Rue Blatin", north(P, 15.0)),
        clermont(12, "", "Rue Blatin", north(P, 30.0)),
        clermont(10, "", "Rue Bansac", north(P, 900.0)),
        chamalieres(10, "Avenue de Royat", north(P, 3000.0)),
    ];
    let (bytes, _) = build_search(&ban, &OsmSearchData::default());
    let idx = SearchIndex::open(&bytes).expect("open");
    let mut scratch = SearchScratch::new();

    let r = search(&idx, "10 rue blatin", P, &mut scratch, 8);
    let first = r.first().expect("a result");
    assert_eq!(first.entry.name, "Rue Blatin");
    assert_eq!(first.house, Some((10, 0)));
    assert!(first.number_found, "number found");
    assert!(close(first.pos, north(P, 15.0)), "number position");

    // A postcode finds its commune.
    let r = search(&idx, "63400", P, &mut scratch, 8);
    assert_eq!(
        r.first().map(|r| (r.entry.kind, r.entry.name)),
        Some((EntryKind::Commune, "Chamalières"))
    );
    // Street found through its commune name (context token).
    let r = search(&idx, "royat chamalieres", P, &mut scratch, 8);
    assert_eq!(r.first().map(|r| r.entry.name), Some("Avenue de Royat"));
}

#[test]
fn no_commune_at_all() {
    let pharmacy = category_id("pharmacie");
    let osm = OsmSearchData {
        pois: vec![OsmPoi {
            name: Some("Pharmacie du Centre".into()),
            category: pharmacy,
            pos: P,
            feature_id: None,
            street: None,
            housenumber: None,
        }],
        places: vec![place("Montferrand", "suburb", P)],
        roads: vec![OsmRoad {
            name: "Rue Blatin".into(),
            pos: P,
            length_m: 10.0,
        }],
        addresses: vec![address("10", "Rue Blatin", P)],
    };
    let (bytes, stats) = build_search(&[], &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    let ph = named(&idx, EntryKind::Place, "Pharmacie du Centre");
    assert_eq!(ph.len(), 1, "place kept");
    assert_eq!(ph[0].1.commune, None);
    assert_eq!(ph[0].1.detail, "");
    assert_eq!(stats.localities, 1);
    assert_eq!(stats.streets, 0);
}

/// West of P by `m` metres.
fn west(p: LonLat, m: f64) -> LonLat {
    LonLat {
        lon: p.lon - m * LAT_PER_M / p.lat.to_radians().cos(),
        lat: p.lat,
    }
}

/// Clermont's BAN rows are spread so its centre is at P; Chamalières is
/// centred 2 km west. "Rue Blatin" lies in western Clermont, 1.4 km west of
/// P: nearer Chamalières' centre.
fn border_ban() -> Vec<BanRow> {
    vec![
        clermont(10, "", "Rue Blatin", west(P, 1400.0)),
        clermont(1, "", "Rue Bansac", west(P, -1400.0)),
        chamalieres(1, "Avenue de Royat", west(P, 2000.0)),
    ]
}

fn road(name: &str, at: LonLat) -> OsmRoad {
    OsmRoad {
        name: name.into(),
        pos: at,
        length_m: 100.0,
    }
}

#[test]
fn border_road_with_ban_twin_in_other_commune_skipped() {
    let osm = OsmSearchData {
        // 1.5 km west of P: nearest centre is Chamalières; BAN twin 100 m away.
        roads: vec![road("Rue Blatin", west(P, 1500.0))],
        ..OsmSearchData::default()
    };
    let (bytes, stats) = build_search(&border_ban(), &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    let blatin = named(&idx, EntryKind::Street, "Rue Blatin");
    assert_eq!(blatin.len(), 1, "no second entry");
    assert_eq!(commune_name(&idx, &blatin[0].1), "Clermont-Ferrand");
    assert_eq!(stats.osm_roads, 0);
}

#[test]
fn road_far_from_ban_twin_still_added() {
    let osm = OsmSearchData {
        // 3 km west of the BAN twin, in Chamalières' area.
        roads: vec![road("Rue Blatin", west(P, 4400.0))],
        ..OsmSearchData::default()
    };
    let (bytes, stats) = build_search(&border_ban(), &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    let blatin = named(&idx, EntryKind::Street, "Rue Blatin");
    assert_eq!(blatin.len(), 2, "far road added");
    assert_eq!(stats.osm_roads, 1);
}

#[test]
fn border_address_joins_ban_street_in_other_commune() {
    let osm = OsmSearchData {
        addresses: vec![
            // Nearest centre is Chamalières, no addr:city: joins Clermont's street.
            address("14", "Rue Blatin", west(P, 1600.0)),
            // 3 km from the BAN street: a new street in the nearest commune.
            address("16", "Rue Blatin", west(P, 4400.0)),
        ],
        ..OsmSearchData::default()
    };
    let (bytes, stats) = build_search(&border_ban(), &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    let blatin = named(&idx, EntryKind::Street, "Rue Blatin");
    assert_eq!(blatin.len(), 2, "BAN street plus the far one");
    let ban = blatin
        .iter()
        .find(|(_, e)| commune_name(&idx, e) == "Clermont-Ferrand")
        .expect("BAN street");
    let keys: Vec<u16> = numbers(&idx, ban.0).iter().map(|n| n.number).collect();
    assert_eq!(keys, vec![10, 14], "border address joined");
    assert_eq!(stats.osm_address_streets, 1);
}

#[test]
fn ban_names_start_uppercase() {
    let mut ld = clermont(99999, "", "les gravouses", north(P, 2000.0));
    ld.nom_ld = String::new();
    let mut numbered = clermont(4, "", "rue Blatin", north(P, 10.0));
    numbered.nom_ld = "les granges".into();
    let ban = vec![
        clermont(3, "", "place de Jaude", P),
        numbered,
        clermont(1, "", "1ère allée", north(P, 500.0)),
        ld,
    ];
    let (bytes, _) = build_search(&ban, &OsmSearchData::default());
    let idx = SearchIndex::open(&bytes).expect("open");
    for name in [
        "Place de Jaude",
        "Rue Blatin",
        "1ère allée",
        "Les gravouses",
        "Les granges",
    ] {
        assert_eq!(named(&idx, EntryKind::Street, name).len(), 1, "{name}");
    }
}

#[test]
fn objects_take_commune_of_nearest_ban_address() {
    // 50 m from Clermont's western BAN row, 550 m from Chamalières' centre
    // (and 1.45 km from Clermont's): inside Clermont's addresses.
    let inside = west(P, 1450.0);
    // 1.1 km from the nearest BAN row (Clermont's): no row within 1 km, so
    // the nearest commune centre (Chamalières) decides.
    let beyond = west(north(P, 1100.0), 1400.0);
    let pharmacy = category_id("pharmacie");
    let poi = |name: &str, pos| OsmPoi {
        name: Some(name.into()),
        category: pharmacy,
        pos,
        feature_id: None,
        street: None,
        housenumber: None,
    };
    let osm = OsmSearchData {
        pois: vec![
            poi("Pharmacie Inside", inside),
            poi("Pharmacie Beyond", beyond),
        ],
        places: vec![place("Les Salins", "neighbourhood", inside)],
        roads: vec![road("Rue Nouvelle", inside)],
        addresses: vec![address("3", "Rue Neuve", inside)],
    };
    let (bytes, _) = build_search(&border_ban(), &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    for (kind, name, want) in [
        (EntryKind::Place, "Pharmacie Inside", "Clermont-Ferrand"),
        (EntryKind::Locality, "Les Salins", "Clermont-Ferrand"),
        (EntryKind::Street, "Rue Nouvelle", "Clermont-Ferrand"),
        (EntryKind::Street, "Rue Neuve", "Clermont-Ferrand"),
        (EntryKind::Place, "Pharmacie Beyond", "Chamalières"),
    ] {
        let found = named(&idx, kind, name);
        assert_eq!(found.len(), 1, "{name}");
        assert_eq!(commune_name(&idx, &found[0].1), want, "{name}");
    }
}

#[test]
fn nom_ld_becomes_lieu_dit() {
    let mut rows = vec![
        clermont(1, "", "Route de Royat", north(P, 1000.0)),
        clermont(2, "", "Route de Royat", north(P, 1010.0)),
        clermont(5, "", "Chemin des Prés", north(P, 1100.0)),
    ];
    for r in &mut rows {
        r.nom_ld = "Les Granges".into();
    }
    // nom_ld equal to nom_voie: nothing extra.
    let mut same = clermont(3, "", "Le Bourg", north(P, 2000.0));
    same.nom_ld = "LE BOURG".into();
    rows.push(same);
    let (bytes, stats) = build_search(&rows, &OsmSearchData::default());
    let idx = SearchIndex::open(&bytes).expect("open");

    let granges = named(&idx, EntryKind::Street, "Les Granges");
    assert_eq!(granges.len(), 1, "one lieu-dit from nom_ld");
    assert!(numbers(&idx, granges[0].0).is_empty(), "no numbers");
    // Mean of the rows is ~1037 m north: the nearest row is the 1010 m one.
    assert!(
        close(granges[0].1.pos, north(P, 1010.0)),
        "row nearest the mean"
    );
    assert_eq!(granges[0].1.detail, "63000");
    assert_eq!(named(&idx, EntryKind::Street, "Le Bourg").len(), 1);
    assert_eq!(named(&idx, EntryKind::Street, "Route de Royat").len(), 1);
    assert_eq!(stats.nom_ld_streets, 1);
    // Found by its name and commune.
    let mut scratch = SearchScratch::new();
    let r = search(&idx, "les granges clermont", P, &mut scratch, 8);
    assert_eq!(r.first().map(|r| r.entry.name), Some("Les Granges"));
}

#[test]
fn same_named_places_within_300m_merge() {
    let bus = category_id("bus");
    let station = category_id("gare");
    let fuel = category_id("essence");
    let poi = |name: Option<&str>, category: u16, pos: LonLat| OsmPoi {
        name: name.map(Into::into),
        category,
        pos,
        feature_id: None,
        street: None,
        housenumber: None,
    };
    let osm = OsmSearchData {
        pois: vec![
            // One stop: three objects within 300 m of the first, spelled
            // with different case and accents.
            poi(Some("Gare Routière"), bus, P),
            poi(Some("GARE ROUTIERE"), bus, north(P, 120.0)),
            poi(Some("Gare routière"), bus, north(P, 290.0)),
            // 500 m from the first: a stop of its own.
            poi(Some("Gare Routière"), bus, north(P, 500.0)),
            // Same name, other category: kept.
            poi(Some("Gare Routière"), station, north(P, 50.0)),
            // Same name far away: kept.
            poi(Some("Gare Routière"), bus, north(P, 5000.0)),
            // Unnamed places never merge.
            poi(None, fuel, north(P, 1000.0)),
            poi(None, fuel, north(P, 1020.0)),
        ],
        ..OsmSearchData::default()
    };
    let ban = vec![clermont(10, "", "Rue Blatin", P)];
    let (bytes, stats) = build_search(&ban, &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    let places: Vec<_> = entries(&idx)
        .into_iter()
        .filter(|(_, e)| e.kind == EntryKind::Place)
        .collect();
    let stops: Vec<_> = places.iter().filter(|(_, e)| e.category == bus).collect();
    assert_eq!(stops.len(), 3, "bus stops after merging");
    assert!(close(stops[0].1.pos, P), "merged stop at the first object");
    assert_eq!(stops[0].1.name, "Gare Routière", "first object's name");
    assert!(close(stops[1].1.pos, north(P, 500.0)), "500 m stop kept");
    assert_eq!(
        places.iter().filter(|(_, e)| e.category == station).count(),
        1,
        "other category kept"
    );
    assert_eq!(
        places.iter().filter(|(_, e)| e.category == fuel).count(),
        2,
        "unnamed kept"
    );
    assert_eq!(stats.places, 6);
    assert_eq!(stats.places_merged, 2);

    // Search shows the stop once.
    let mut scratch = SearchScratch::new();
    let r = search(&idx, "gare routiere", P, &mut scratch, 8);
    let near: Vec<_> = r
        .iter()
        .filter(|r| r.entry.category == bus && r.entry.name == "Gare Routière")
        .collect();
    assert_eq!(near.len(), 3, "one row per merged stop");
}

/// A POI with this feature id.
fn tagged(name: Option<&str>, category: u16, pos: LonLat, feature: u64) -> OsmPoi {
    OsmPoi {
        name: name.map(Into::into),
        category,
        pos,
        feature_id: Some(feature),
        street: None,
        housenumber: None,
    }
}

#[test]
fn merged_places_keep_every_feature_id() {
    let bus = category_id("bus");
    let osm = OsmSearchData {
        pois: vec![
            tagged(Some("Gare Routière"), bus, P, 11),
            tagged(Some("Jaude"), bus, north(P, 2000.0), 21),
            tagged(Some("gare routiere"), bus, north(P, 100.0), 31),
        ],
        ..OsmSearchData::default()
    };
    let (bytes, stats) = build_search(&[], &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    assert_eq!(stats.places_merged, 1);
    let stop = named(&idx, EntryKind::Place, "Gare Routière");
    assert_eq!(stop.len(), 1, "one entry");
    assert_eq!(idx.entry_of_feature(11), Some(stop[0].0));
    assert_eq!(idx.entry_of_feature(31), Some(stop[0].0));
    let other = named(&idx, EntryKind::Place, "Jaude");
    assert_eq!(idx.entry_of_feature(21), Some(other[0].0));
}

#[test]
fn unnamed_place_has_no_name() {
    let parking = category_id("parking");
    let osm = OsmSearchData {
        pois: vec![tagged(None, parking, P, 12)],
        ..OsmSearchData::default()
    };
    let (bytes, _) = build_search(&[], &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    let id = idx.entry_of_feature(12).expect("by feature");
    assert_eq!(idx.entry(id).expect("entry").name, "");
    let mut scratch = SearchScratch::new();
    let r = search(&idx, "parking", P, &mut scratch, 8);
    assert_eq!(r.first().map(|r| r.id), Some(id), "found by its category");
}

#[test]
fn places_carry_street_and_number() {
    let pharmacy = category_id("pharmacie");
    let mut own = tagged(Some("Own Address"), pharmacy, north(P, 500.0), 11);
    own.street = Some("Rue Neuve".into());
    own.housenumber = Some("4 bis".into());
    let osm = OsmSearchData {
        pois: vec![own, tagged(Some("Near BAN"), pharmacy, north(P, 5.0), 21)],
        ..OsmSearchData::default()
    };
    let ban = vec![clermont(10, "", "Rue Blatin", P)];
    let (bytes, _) = build_search(&ban, &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    for (feature, want) in [
        (11, ("Rue Neuve", Some((4, 1)))),
        (21, ("Rue Blatin", Some((10, 0)))),
    ] {
        let e = idx.entry(idx.entry_of_feature(feature).unwrap()).unwrap();
        assert_eq!((e.street, e.house), want, "{feature}");
    }
    // The street is display only: no new token finds the place.
    let mut scratch = SearchScratch::new();
    let r = search(&idx, "neuve", P, &mut scratch, 8);
    assert!(r.iter().all(|r| r.entry.kind != EntryKind::Place));
}

#[test]
fn commune_carries_its_town_feature() {
    let town = |name: &str, kind: &str, at, feature| OsmPlace {
        feature_id: Some(feature),
        ..place(name, kind, at)
    };
    let osm = OsmSearchData {
        places: vec![
            town("Clermont-Ferrand", "city", north(P, 2000.0), 11),
            town("Riom", "town", north(P, 40_000.0), 21),
            town("Montferrand", "suburb", north(P, 1500.0), 31),
        ],
        ..OsmSearchData::default()
    };
    let ban = vec![clermont(10, "", "Rue Blatin", P)];
    let (bytes, _) = build_search(&ban, &osm);
    let idx = SearchIndex::open(&bytes).expect("open");
    for (feature, kind, name) in [
        (11, EntryKind::Commune, "Clermont-Ferrand"),
        (21, EntryKind::Commune, "Riom"),
        (31, EntryKind::Locality, "Montferrand"),
    ] {
        let found = named(&idx, kind, name);
        assert_eq!(idx.entry_of_feature(feature), Some(found[0].0), "{name}");
    }
}
