// SPDX-License-Identifier: GPL-3.0-or-later
//! Place search for the phone apps: the pack's search index, ranked near a
//! reference point.
//!
//! Nothing here logs: a query, a hit and the reference point are private
//! (project rule 1), and [`SearchHit`]'s `Debug` hides its position and
//! its text (an address is a position too).

use brumie_core::geo::LonLat;
use brumie_core::search::{SearchIndex, SearchScratch, format_house, search};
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
    /// What the pack gives as context (category, commune).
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
            name.push_str(r.entry.name);
            SearchHit {
                name,
                context: r.entry.context.to_string(),
                place: GeoPoint::from(r.pos),
                distance_m: great_circle_m(near, r.pos),
            }
        })
        .collect()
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
