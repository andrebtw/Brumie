// SPDX-License-Identifier: GPL-3.0-or-later
//! Place search for the phone apps: the pack's search index, ranked near a
//! reference point. The app builds the texts it shows from the fields.
//!
//! Nothing here logs: a query, a hit and the reference point are private
//! (project rule 1), and the `Debug` of [`SearchHit`], [`SearchAnswer`] and
//! [`MapLabel`] hides everything that tells which place it is.

use brumie_core::geo::LonLat;
use brumie_core::labels::PoiClass;
use brumie_core::search::{
    Entry, EntryKind, SearchIndex, SearchScratch, category_class, format_house,
    nearest_in_category, search,
};
use std::fmt;

use crate::nav::GeoPoint;

/// Most hits one search returns (core caps it lower still).
const MAX_SEARCH_HITS: u32 = 20;
/// A label this far (m) from its entry keeps the entry's address, as the
/// packer gives a place the street within its own `PLACE_STREET_NEAR_M`.
const SAME_ADDRESS_M: f64 = 50.0;
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// What a hit is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum HitKind {
    /// A commune.
    Town,
    Street,
    /// A house number on a street.
    Address,
    /// A locality.
    Area,
    Place,
    /// A point picked on the map.
    Point,
}

/// The icon class of a place. Mirrors core's `PoiClass`, same order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PlaceIcon {
    Pharmacy,
    Grocery,
    Bakery,
    Restaurant,
    Fuel,
    Parking,
    Other,
}

impl From<PoiClass> for PlaceIcon {
    fn from(c: PoiClass) -> Self {
        match c {
            PoiClass::Pharmacy => PlaceIcon::Pharmacy,
            PoiClass::Grocery => PlaceIcon::Grocery,
            PoiClass::Bakery => PlaceIcon::Bakery,
            PoiClass::Restaurant => PlaceIcon::Restaurant,
            PoiClass::Fuel => PlaceIcon::Fuel,
            PoiClass::Parking => PlaceIcon::Parking,
            PoiClass::Other => PlaceIcon::Other,
        }
    }
}

/// One place to show or go to. A text is empty when it is unknown.
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct SearchHit {
    pub kind: HitKind,
    /// Category id of a place; 0 without one.
    pub category: u16,
    pub icon: PlaceIcon,
    /// Empty for an address (see `house` and `street`), a point and an
    /// unnamed place.
    pub name: String,
    /// The house number of an address or a place ("12", "3 bis").
    pub house: String,
    /// The street of an address or a place.
    pub street: String,
    /// The commune of anything but a town.
    pub town: String,
    /// A town's département; a street's or an address's postcode.
    pub detail: String,
    pub place: GeoPoint,
    /// Great-circle distance from the reference point.
    pub distance_m: f64,
}

impl fmt::Debug for SearchHit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SearchHit(<hidden>)")
    }
}

/// What a query found.
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct SearchAnswer {
    /// Best first.
    pub hits: Vec<SearchHit>,
    /// The category the query names, if it names one.
    pub category: Option<u16>,
}

impl fmt::Debug for SearchAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SearchAnswer(<hidden>)")
    }
}

/// A label tapped on the map.
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct MapLabel {
    /// The name of a town or a village.
    pub town: bool,
    /// The name of a part of a town.
    pub area: bool,
    pub icon: PlaceIcon,
    /// Empty for an unnamed fuel station or parking.
    pub text: String,
    pub place: GeoPoint,
    pub feature_id: Option<u64>,
}

impl fmt::Debug for MapLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MapLabel(<hidden>)")
    }
}

/// Searches `index` for `query` near `near`: at most `max` hits (clamped to
/// [`MAX_SEARCH_HITS`]), best first.
pub(crate) fn hits(
    index: &SearchIndex<'_>,
    scratch: &mut SearchScratch,
    query: &str,
    near: GeoPoint,
    max: u32,
) -> Vec<SearchHit> {
    let max = max.min(MAX_SEARCH_HITS) as usize;
    search(index, query, near.into(), scratch, max)
        .into_iter()
        .map(|r| {
            let street = entry_hit(index, &r.entry, near);
            match r.house {
                Some((number, suffix)) if r.number_found => SearchHit {
                    kind: HitKind::Address,
                    house: house_text(number, suffix),
                    street: street.name,
                    name: String::new(),
                    place: r.pos.into(),
                    distance_m: great_circle_m(near.into(), r.pos),
                    ..street
                },
                // The street lacks the number: no made-up address.
                _ => street,
            }
        })
        .collect()
}

/// The places of `category` nearest to `near`, nearest first.
pub(crate) fn nearby(
    index: &SearchIndex<'_>,
    category: u16,
    near: GeoPoint,
    max: u32,
) -> Vec<SearchHit> {
    nearest_in_category(index, category, near.into(), max as usize)
        .into_iter()
        .filter_map(|id| index.entry(id))
        .map(|e| entry_hit(index, &e, near))
        .collect()
}

/// The place `label` names, where the label is: what its entry in `index`
/// says, else what the label shows. The packer merges places of one name
/// that are near each other into one entry, at the first one: farther than
/// [`SAME_ADDRESS_M`] from there, the entry's address is not the label's.
pub(crate) fn of_label(
    index: Option<&SearchIndex<'_>>,
    label: MapLabel,
    near: GeoPoint,
) -> SearchHit {
    let entry = index.zip(label.feature_id).and_then(|(index, feature)| {
        let e = index.entry(index.entry_of_feature(feature)?)?;
        let mut hit = SearchHit {
            place: label.place,
            distance_m: great_circle_m(near.into(), label.place.into()),
            ..entry_hit(index, &e, near)
        };
        if great_circle_m(e.pos, label.place.into()) > SAME_ADDRESS_M {
            hit.house.clear();
            hit.street.clear();
        }
        Some(hit)
    });
    entry.unwrap_or_else(|| SearchHit {
        kind: if label.town {
            HitKind::Town
        } else if label.area {
            HitKind::Area
        } else {
            HitKind::Place
        },
        icon: label.icon,
        name: label.text,
        ..point(label.place, near)
    })
}

/// The point `at` alone.
pub(crate) fn point(at: GeoPoint, near: GeoPoint) -> SearchHit {
    SearchHit {
        kind: HitKind::Point,
        category: 0,
        icon: PlaceIcon::Other,
        name: String::new(),
        house: String::new(),
        street: String::new(),
        town: String::new(),
        detail: String::new(),
        place: at,
        distance_m: great_circle_m(near.into(), at.into()),
    }
}

fn entry_hit(index: &SearchIndex<'_>, e: &Entry<'_>, near: GeoPoint) -> SearchHit {
    let commune = e.commune.and_then(|id| index.entry(id));
    SearchHit {
        kind: match e.kind {
            EntryKind::Commune => HitKind::Town,
            EntryKind::Street => HitKind::Street,
            EntryKind::Locality => HitKind::Area,
            EntryKind::Place => HitKind::Place,
        },
        category: e.category,
        icon: category_class(e.category).into(),
        name: e.name.into(),
        house: e.house.map_or_else(String::new, |(n, s)| house_text(n, s)),
        street: e.street.into(),
        town: commune.map_or("", |c| c.name).into(),
        detail: e.detail.into(),
        ..point(e.pos.into(), near)
    }
}

fn house_text(number: u16, suffix: u8) -> String {
    let mut text = String::new();
    format_house(number, suffix, &mut text);
    text
}

/// Haversine distance in metres.
fn great_circle_m(a: LonLat, b: LonLat) -> f64 {
    let (la, lb) = (a.lat.to_radians(), b.lat.to_radians());
    let dlat = lb - la;
    let dlon = (b.lon - a.lon).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + la.cos() * lb.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nav::Navigator;
    use crate::nav::tests::{JAUDE, nav, resigned_with_search_version};
    use brumie_core::geo::{project, tile_containing, unproject};
    use brumie_core::labels::{LabelKind, extract};
    use brumie_core::mvt;
    use brumie_core::search::{BuildEntry, IndexBuilder};
    use brumie_render_wgpu::TileSource;

    const PHARMACY: u16 = 8;
    const PARKING: u16 = 29;
    const STATION_CATEGORY: u16 = 37;

    fn search(nav: &Navigator, query: &str) -> SearchAnswer {
        nav.search(query.into(), JAUDE, 20)
    }

    #[test]
    fn search_finds_a_clermont_place() {
        let n = nav();
        assert!(n.has_search());
        let answer = search(&n, "jaude");
        let first = answer.hits.first().expect("a hit");
        assert!(first.name.contains("Jaude"));
        assert!((0.0..2000.0).contains(&first.distance_m));
        assert_eq!(answer.category, None);
        n.close();
    }

    #[test]
    fn search_max_is_clamped() {
        let n = nav();
        assert!(n.search("rue".into(), JAUDE, 0).hits.is_empty());
        let many = n.search("rue".into(), JAUDE, 1000).hits.len();
        assert!((1..=20).contains(&many), "{many}");
        assert!(!n.places_in_category(PHARMACY, JAUDE, 5).is_empty());
        n.close();
        let answer = search(&n, "pharmacie");
        assert!(answer.hits.is_empty() && answer.category.is_none());
        assert!(n.places_in_category(PHARMACY, JAUDE, 5).is_empty());
    }

    #[test]
    fn hit_has_its_fields() {
        let n = nav();
        let answer = search(&n, "12 rue blatin");
        let hit = answer.hits.first().expect("a hit");
        assert_eq!(hit.kind, HitKind::Address);
        assert_eq!(
            (hit.house.as_str(), hit.street.as_str()),
            ("12", "Rue Blatin")
        );
        assert_eq!((hit.name.as_str(), hit.category), ("", 0));
        assert_eq!(hit.town, "Clermont-Ferrand");
        assert_eq!(hit.detail, "63000");

        let answer = search(&n, "pharmacie");
        assert_eq!(answer.category, Some(PHARMACY));
        let hit = answer
            .hits
            .iter()
            .find(|h| h.kind == HitKind::Place && h.category == PHARMACY)
            .expect("a pharmacy");
        assert_eq!(hit.icon, PlaceIcon::Pharmacy);
        assert_eq!(hit.town, "Clermont-Ferrand");
        n.close();
    }

    #[test]
    fn missing_house_number_gives_the_street() {
        let n = nav();
        let numbered = search(&n, "9999 rue blatin").hits.remove(0);
        assert_eq!(numbered.kind, HitKind::Street);
        assert_eq!(numbered.house, "");
        assert_eq!(numbered.name, "Rue Blatin");
        // At the street, not at its nearest number.
        assert_eq!(numbered, search(&n, "rue blatin").hits.remove(0));
        n.close();
    }

    #[test]
    fn hits_are_built_from_the_entry_fields() {
        let mut b = IndexBuilder::new();
        let mut add =
            |kind, name: &str, detail: &str, commune, category, house: Option<(u16, u8)>| {
                b.add(BuildEntry {
                    kind,
                    category,
                    commune,
                    pos: LonLat::from(JAUDE),
                    name: name.into(),
                    detail: detail.into(),
                    street: if house.is_none() { "" } else { "Rue Test" }.into(),
                    house,
                    features: vec![],
                    search_context: vec![],
                    numbers: vec![],
                })
            };
        let c = add(
            EntryKind::Commune,
            "Chamalières",
            "Puy-de-Dôme",
            None,
            0,
            None,
        );
        add(EntryKind::Street, "Rue Test", "63400", Some(c), 0, None);
        add(EntryKind::Locality, "Le Colombier", "", Some(c), 0, None);
        add(EntryKind::Place, "", "", Some(c), PARKING, Some((3, 1)));
        let bytes = b.finish();
        let index = SearchIndex::open(&bytes).unwrap();
        let mut scratch = SearchScratch::new();
        let mut first = |q| hits(&index, &mut scratch, q, JAUDE, 1).remove(0);
        let hit = |kind, name: &str, street: &str, town: &str, detail: &str| SearchHit {
            kind,
            category: 0,
            icon: PlaceIcon::Other,
            name: name.into(),
            house: String::new(),
            street: street.into(),
            town: town.into(),
            detail: detail.into(),
            place: JAUDE,
            distance_m: 0.0,
        };
        assert_eq!(
            first("chamalieres"),
            hit(HitKind::Town, "Chamalières", "", "", "Puy-de-Dôme")
        );
        assert_eq!(
            first("rue test"),
            hit(HitKind::Street, "Rue Test", "", "Chamalières", "63400")
        );
        assert_eq!(
            first("colombier"),
            hit(HitKind::Area, "Le Colombier", "", "Chamalières", "")
        );
        assert_eq!(
            first("parking"),
            SearchHit {
                category: PARKING,
                icon: PlaceIcon::Parking,
                house: "3 bis".into(),
                ..hit(HitKind::Place, "", "Rue Test", "Chamalières", "")
            }
        );
    }

    #[test]
    fn places_in_category_come_nearest_first() {
        let n = nav();
        let hits = n.places_in_category(PHARMACY, JAUDE, 1000);
        assert!((2..=100).contains(&hits.len()), "{}", hits.len());
        assert!(
            hits.iter()
                .all(|h| h.kind == HitKind::Place && h.category == PHARMACY)
        );
        assert!(
            hits.windows(2)
                .all(|w| w[0].distance_m <= w[1].distance_m + 0.01)
        );
        assert_eq!(n.places_in_category(PHARMACY, JAUDE, 2), hits[..2]);
        assert!(n.places_in_category(u16::MAX, JAUDE, 10).is_empty());
        n.close();
    }

    /// Named places on the map around [`JAUDE`], as a tap gives them. The
    /// fixture's tiles stop at zoom 13: they hold railway stations only.
    fn places_on_the_map(pack: &crate::pack::PackHandle) -> Vec<MapLabel> {
        let id = tile_containing(project(JAUDE.into()), pack.zoom_range().1);
        let tile = mvt::decode(&pack.tile(id).expect("a tile")).expect("decodes");
        extract(&tile, id)
            .into_iter()
            .filter(|l| matches!(l.kind, LabelKind::Poi(_)) && !l.text.is_empty())
            .map(|l| MapLabel {
                town: false,
                area: false,
                icon: PlaceIcon::Other,
                place: unproject(l.anchor().expect("an anchor")).into(),
                text: l.text,
                feature_id: l.feature_id,
            })
            .collect()
    }

    #[test]
    fn describe_finds_the_entry_by_feature() {
        let pack = crate::pack::PackHandle::test_fixture();
        let n = Navigator::new(pack.clone());
        let station = places_on_the_map(&pack)
            .into_iter()
            .find(|l| l.text == "Clermont-Ferrand")
            .expect("the main station is on the map");
        assert!(station.feature_id.is_some());
        let at = station.place;
        let hit = n.describe(
            // What the label shows is not needed to find the entry.
            MapLabel {
                text: "other".into(),
                icon: PlaceIcon::Fuel,
                ..station
            },
            JAUDE,
        );
        assert_eq!((hit.kind, hit.category), (HitKind::Place, STATION_CATEGORY));
        assert_eq!(hit.name, "Clermont-Ferrand");
        // Where the map shows it, and the rest as search gives it.
        assert!(hit.place == at);
        let found = search(&n, "gare clermont-ferrand").hits;
        let same = found.iter().any(|f| {
            !f.street.is_empty()
                && *f
                    == SearchHit {
                        place: f.place,
                        distance_m: f.distance_m,
                        ..hit.clone()
                    }
        });
        assert!(same, "the same as its search hit");
        n.close();
    }

    /// The packer gives objects of one name up to 300 m apart one entry, at
    /// the first one: the others keep the place they have on the map.
    #[test]
    fn a_merged_label_stays_where_it_was_tapped() {
        let mut b = IndexBuilder::new();
        let mut add = |kind, commune, name: &str, street: &str, house, features| {
            b.add(BuildEntry {
                kind,
                category: PARKING,
                commune,
                pos: JAUDE.into(),
                name: name.into(),
                detail: String::new(),
                street: street.into(),
                house,
                features,
                search_context: vec![],
                numbers: vec![],
            })
        };
        let town = add(EntryKind::Commune, None, "Chamalières", "", None, vec![]);
        add(
            EntryKind::Place,
            Some(town),
            "Parking Test",
            "Rue Test",
            Some((3, 0)),
            vec![11, 12],
        );
        let bytes = b.finish();
        let index = SearchIndex::open(&bytes).unwrap();
        // North of the entry, in metres.
        let tapped = |feature_id, north_m: f64| {
            let place = GeoPoint {
                lat: JAUDE.lat + north_m / 111_195.0,
                ..JAUDE
            };
            let l = MapLabel {
                place,
                ..label(Some(feature_id))
            };
            let hit = of_label(Some(&index), l, JAUDE);
            assert!(hit.place == place, "{north_m} m: another place");
            assert!((hit.distance_m - north_m).abs() < 0.5, "{north_m} m");
            assert_eq!(
                (hit.kind, hit.category, hit.icon),
                (HitKind::Place, PARKING, PlaceIcon::Parking)
            );
            assert_eq!(hit.name, "Parking Test");
            assert_eq!(hit.town, "Chamalières");
            (hit.house, hit.street)
        };
        let address = ("3".to_string(), "Rue Test".to_string());
        assert_eq!(tapped(11, 0.0), address);
        assert_eq!(tapped(12, 45.0), address);
        // The address is the other object's.
        assert_eq!(tapped(12, 55.0), Default::default());
        assert_eq!(tapped(12, 290.0), Default::default());
    }

    fn label(feature_id: Option<u64>) -> MapLabel {
        MapLabel {
            town: false,
            area: false,
            icon: PlaceIcon::Fuel,
            text: "Station Test".into(),
            place: JAUDE,
            feature_id,
        }
    }

    #[test]
    fn label_without_an_entry_still_gives_a_hit() {
        let n = nav();
        for id in [Some(u64::MAX), None] {
            let hit = n.describe(label(id), JAUDE);
            assert_eq!(hit.kind, HitKind::Place);
            assert_eq!((hit.category, hit.icon), (0, PlaceIcon::Fuel));
            assert_eq!(hit.name, "Station Test");
            assert_eq!((hit.place, hit.distance_m), (JAUDE, 0.0));
        }
        let town = MapLabel {
            town: true,
            ..label(None)
        };
        assert_eq!(n.describe(town, JAUDE).kind, HitKind::Town);
        let area = MapLabel {
            area: true,
            ..label(None)
        };
        assert_eq!(n.describe(area, JAUDE).kind, HitKind::Area);
        n.close();
        assert_eq!(n.describe(label(None), JAUDE).name, "Station Test");
    }

    #[test]
    fn point_has_a_position_only() {
        let n = nav();
        let near = GeoPoint {
            lat: JAUDE.lat + 0.01,
            ..JAUDE
        };
        let hit = n.point(JAUDE, near);
        assert_eq!((hit.kind, hit.place), (HitKind::Point, JAUDE));
        assert!((hit.distance_m - 1112.0).abs() < 1.0, "{}", hit.distance_m);
        let texts = [&hit.name, &hit.house, &hit.street, &hit.town, &hit.detail];
        assert!(texts.iter().all(|t| t.is_empty()));
        n.close();
    }

    #[test]
    fn old_search_section_is_reported() {
        let pack = resigned_with_search_version(1);
        assert!(!pack.info().attribution.is_empty(), "map opens");
        let n = Navigator::new(pack);
        assert!(!n.has_search());
        let answer = search(&n, "pharmacie");
        assert!(answer.hits.is_empty() && answer.category.is_none());
        assert!(n.places_in_category(PHARMACY, JAUDE, 10).is_empty());
        assert_eq!(n.describe(label(Some(1)), JAUDE).name, "Station Test");
        assert!(n.has_routing());
        crate::nav::tests::planned(&n);
        n.close();
    }

    #[test]
    fn new_records_hide_their_debug() {
        let n = nav();
        let answer = search(&n, "12 rue blatin");
        assert!(!answer.hits.is_empty());
        let pharmacies = SearchAnswer {
            hits: n.places_in_category(PHARMACY, JAUDE, 3),
            category: Some(PHARMACY),
        };
        let label = MapLabel {
            text: "Rue Blatin".into(),
            ..label(Some(987_654))
        };
        let plan = n.plan_routes(Some(JAUDE), JAUDE).expect("a plan");
        let text = format!(
            "{answer:?} {:?} {pharmacies:?} {label:?} {plan:?}",
            answer.hits
        );
        for hidden in [
            "3.0", "45.7", "Blatin", "12", "Clermont", "63", "987", "8", "harmac",
        ] {
            assert!(!text.contains(hidden), "{hidden} is printed");
        }
        for name in ["SearchAnswer", "SearchHit", "MapLabel", "RoutePlan"] {
            assert!(text.contains(name), "{name}");
        }
        assert!(text.contains("<hidden>"));
        n.close();
    }

    #[test]
    fn great_circle_of_a_known_pair() {
        // One degree of latitude is about 111.2 km.
        let a = LonLat {
            lon: 3.0,
            lat: 45.0,
        };
        let b = LonLat {
            lon: 3.0,
            lat: 46.0,
        };
        assert!((great_circle_m(a, b) - 111_195.0).abs() < 10.0);
        assert_eq!(great_circle_m(a, a), 0.0);
    }
}
