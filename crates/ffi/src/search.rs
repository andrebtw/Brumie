// SPDX-License-Identifier: GPL-3.0-or-later
//! Place search for the phone apps: the pack's search index, ranked near a
//! reference point.
//!
//! Nothing here logs: a query, a hit and the reference point are private
//! (project rule 1), and [`SearchHit`]'s `Debug` hides its position and
//! its text (an address is a position too).

use brumie_core::geo::LonLat;
use brumie_core::search::{
    Entry, EntryKind, SearchIndex, SearchScratch, category, format_house, search,
};
use std::fmt;

use crate::nav::GeoPoint;

/// Most hits one search returns (core caps it lower still).
pub(crate) const MAX_SEARCH_HITS: u32 = 20;
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// One search result: what the row shows and where the place is.
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct SearchHit {
    /// The name, with the house number first for an address ("12 Rue
    /// Blatin").
    pub name: String,
    /// The context line (département, postcode, category, commune).
    pub context: String,
    pub place: GeoPoint,
    /// Great-circle distance from the search's reference point.
    pub distance_m: f64,
}

impl fmt::Debug for SearchHit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchHit")
            .field("name", &format_args!("<hidden>"))
            .field("context", &format_args!("<hidden>"))
            .field("place", &format_args!("<hidden>"))
            .field("distance_m", &self.distance_m)
            .finish()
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
    if max == 0 {
        return Vec::new();
    }
    let near = LonLat::from(near);
    search(index, query, near, scratch, max)
        .into_iter()
        .take(max)
        .map(|r| {
            let mut name = String::new();
            if let Some((number, suffix)) = r.house {
                format_house(number, suffix, &mut name);
                name.push(' ');
            }
            let label = category(r.entry.category).map_or("", |c| c.label);
            // An unnamed place shows its category.
            name.push_str(if r.entry.name.is_empty() {
                label
            } else {
                r.entry.name
            });
            SearchHit {
                name,
                context: context_line(index, &r.entry, label),
                place: GeoPoint::from(r.pos),
                distance_m: great_circle_m(near, r.pos),
            }
        })
        .collect()
}

/// The row's second line, from the entry's fields and its commune's name.
fn context_line(index: &SearchIndex<'_>, e: &Entry<'_>, label: &str) -> String {
    let commune = e
        .commune
        .and_then(|id| index.entry(id))
        .map_or("", |c| c.name);
    match e.kind {
        EntryKind::Commune => e.detail.to_string(),
        EntryKind::Street => format!("{} {commune}", e.detail).trim().to_string(),
        EntryKind::Locality => commune.to_string(),
        EntryKind::Place if commune.is_empty() => label.to_string(),
        EntryKind::Place => format!("{label}, {commune}"),
    }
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
    use crate::pack::PackHandle;

    const PLACE_DE_JAUDE: GeoPoint = GeoPoint {
        lon: 3.0822,
        lat: 45.7772,
    };

    #[test]
    fn search_finds_a_clermont_place() {
        let nav = Navigator::new(PackHandle::test_fixture());
        let hits = nav.search("jaude".into(), PLACE_DE_JAUDE, 20);
        let first = hits.first().expect("a hit");
        assert!(first.name.contains("Jaude"), "first hit: {}", first.name);
        assert!(first.distance_m < 2000.0, "{} m", first.distance_m);
        assert!(first.distance_m >= 0.0);
        nav.close();
    }

    #[test]
    fn search_max_is_clamped() {
        let nav = Navigator::new(PackHandle::test_fixture());
        assert!(nav.search("rue".into(), PLACE_DE_JAUDE, 0).is_empty());
        let many = nav.search("rue".into(), PLACE_DE_JAUDE, 1000);
        assert!(!many.is_empty() && many.len() <= 20, "{}", many.len());
        nav.close();
        assert!(nav.search("rue".into(), PLACE_DE_JAUDE, 5).is_empty());
    }

    #[test]
    fn rows_are_built_from_the_entry_fields() {
        use brumie_core::search::{BuildEntry, CATEGORIES, IndexBuilder};
        let parking = CATEGORIES
            .iter()
            .find(|c| c.words.contains(&"parking"))
            .unwrap()
            .id;
        let mut b = IndexBuilder::new();
        let mut add = |kind, name: &str, detail: &str, commune, category| {
            b.add(BuildEntry {
                kind,
                category,
                commune,
                pos: LonLat::from(PLACE_DE_JAUDE),
                name: name.into(),
                detail: detail.into(),
                street: String::new(),
                house: None,
                features: vec![],
                search_context: vec![],
                numbers: vec![],
            })
        };
        let c = add(EntryKind::Commune, "Chamalières", "Puy-de-Dôme", None, 0);
        add(EntryKind::Street, "Rue Test", "63400", Some(c), 0);
        add(EntryKind::Place, "", "", Some(c), parking);
        let bytes = b.finish();
        let index = SearchIndex::open(&bytes).unwrap();
        let mut scratch = SearchScratch::new();
        let mut first = |q| {
            let hit = hits(&index, &mut scratch, q, PLACE_DE_JAUDE, 1).remove(0);
            (hit.name, hit.context)
        };
        let row = |name: &str, context: &str| (name.to_string(), context.to_string());
        assert_eq!(first("chamalieres"), row("Chamalières", "Puy-de-Dôme"));
        assert_eq!(first("rue test"), row("Rue Test", "63400 Chamalières"));
        assert_eq!(first("parking"), row("Parking", "Parking, Chamalières"));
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
