// SPDX-License-Identifier: GPL-3.0-or-later
//! Second PBF reader, for search only: POIs with a category, `place=*` nodes,
//! `addr:*` objects and one representative point per named car-routable road.
//! Relations (multipolygon POIs) are skipped in v0.1.

use std::path::Path;

use brumie_core::geo::LonLat;
use brumie_core::search::CATEGORIES;
use osmpbf::{Element, ElementReader};

use super::{Bounds, Tags, tags};

/// The OSM element types search reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OsmKind {
    Node,
    Way,
}

/// The map tiles' id of an OSM object: `id * 10 + 1` for a node, `+ 2` for a
/// way. None for a negative id.
pub fn feature_id(kind: OsmKind, id: i64) -> Option<u64> {
    let last = match kind {
        OsmKind::Node => 1,
        OsmKind::Way => 2,
    };
    u64::try_from(id).ok()?.checked_mul(10)?.checked_add(last)
}

#[derive(Clone, Debug, PartialEq)]
pub struct OsmPoi {
    pub name: Option<String>,
    pub category: u16,
    pub pos: LonLat,
    pub feature_id: Option<u64>,
    /// The object's own `addr:street`.
    pub street: Option<String>,
    /// The object's own `addr:housenumber`, as written.
    pub housenumber: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OsmPlace {
    pub name: String,
    pub place: String,
    pub pos: LonLat,
    pub feature_id: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OsmAddress {
    pub housenumber: String,
    pub street: String,
    pub city: Option<String>,
    pub postcode: Option<String>,
    pub pos: LonLat,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OsmRoad {
    pub name: String,
    /// The way's middle node (nearest resolved sample if it is missing).
    pub pos: LonLat,
    /// Approximation (chord sum over at most 16 evenly spaced nodes, a lower
    /// bound for curvy ways). Only for choosing the representative way of a
    /// name, not a real length.
    pub length_m: f64,
}

#[derive(Clone, Debug, Default)]
pub struct OsmSearchData {
    pub pois: Vec<OsmPoi>,
    pub places: Vec<OsmPlace>,
    pub addresses: Vec<OsmAddress>,
    pub roads: Vec<OsmRoad>,
}

/// Search-relevant tag values of one element, borrowed from the PBF block.
#[derive(Default)]
struct Fields<'a> {
    name: Option<&'a str>,
    /// Index into `CATEGORIES` of the first category the tags match (its
    /// `osm` tag, and its `also` tag when it has one).
    category: Option<usize>,
    place: Option<&'a str>,
    housenumber: Option<&'a str>,
    street: Option<&'a str>,
    city: Option<&'a str>,
    postcode: Option<&'a str>,
}

/// `place` values kept: communes (city, town, village) and localities.
const PLACE_KINDS: [&str; 9] = [
    "city",
    "town",
    "village",
    "suburb",
    "quarter",
    "neighbourhood",
    "hamlet",
    "isolated_dwelling",
    "locality",
];

/// Cap on node ids kept per area (POI or address): the centroid uses them.
const AREA_SAMPLES: usize = 16;
/// Cap on node ids kept per road (plus its middle node): approximate length.
const ROAD_SAMPLES: usize = 16;

fn scan<'a>(it: impl Iterator<Item = (&'a str, &'a str)>) -> Fields<'a> {
    // One bit per category: its `osm` tag seen, its `also` tag seen.
    const _: () = assert!(CATEGORIES.len() <= 64);
    let (mut main, mut also) = (0u64, 0u64);
    let mut f = Fields::default();
    for (k, v) in it {
        match k {
            "name" => f.name = Some(v),
            "place" => f.place = Some(v),
            "addr:housenumber" => f.housenumber = Some(v),
            "addr:street" => f.street = Some(v),
            "addr:city" => f.city = Some(v),
            "addr:postcode" => f.postcode = Some(v),
            _ => {}
        }
        for (i, c) in CATEGORIES.iter().enumerate() {
            if c.osm.contains(&(k, v)) {
                main |= 1 << i;
            }
            if c.also == Some((k, v)) {
                also |= 1 << i;
            }
        }
    }
    f.category = (0..CATEGORIES.len())
        .find(|&i| main & (1 << i) != 0 && (CATEGORIES[i].also.is_none() || also & (1 << i) != 0));
    f
}

fn non_empty(s: Option<&str>) -> Option<&str> {
    s.filter(|s| !s.is_empty())
}

/// Name (if any) and category id of a POI. Unnamed ones only when the
/// category is findable without a name.
fn poi_of(f: &Fields) -> Option<(Option<String>, u16)> {
    let c = &CATEGORIES[f.category?];
    let name = non_empty(f.name);
    if name.is_none() && !c.findable_unnamed {
        return None;
    }
    Some((name.map(str::to_string), c.id))
}

/// The POI of an element, if its tags make one.
fn new_poi(f: &Fields, pos: LonLat, feature_id: Option<u64>) -> Option<OsmPoi> {
    let (name, category) = poi_of(f)?;
    Some(OsmPoi {
        name,
        category,
        pos,
        feature_id,
        street: non_empty(f.street).map(str::to_string),
        housenumber: non_empty(f.housenumber).map(str::to_string),
    })
}

/// Name and `place` value of a kept place node.
fn place_of(f: &Fields) -> Option<(String, String)> {
    let p = f.place.filter(|p| PLACE_KINDS.contains(p))?;
    Some((non_empty(f.name)?.to_string(), p.to_string()))
}

fn address_of(f: &Fields, pos: LonLat) -> Option<OsmAddress> {
    Some(OsmAddress {
        housenumber: non_empty(f.housenumber)?.to_string(),
        street: non_empty(f.street)?.to_string(),
        city: non_empty(f.city).map(str::to_string),
        postcode: non_empty(f.postcode).map(str::to_string),
        pos,
    })
}

/// Name of a named car-routable road, from its (filtered) way tags.
fn road_name(t: &Tags) -> Option<String> {
    let w = tags::parse_way(t)?;
    (!w.name.is_empty()).then_some(w.name)
}

/// At most `cap` ids, evenly spaced, always including the first and last.
fn sample(ids: &[i64], cap: usize) -> Vec<i64> {
    let n = ids.len();
    if n <= cap || cap < 2 {
        return ids.iter().take(cap.max(n.min(1))).copied().collect();
    }
    (0..cap).map(|i| ids[i * (n - 1) / (cap - 1)]).collect()
}

fn haversine_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la1, la2) = (a.1.to_radians(), b.1.to_radians());
    let dlat = la2 - la1;
    let dlon = (b.0 - a.0).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * 6_371_000.0 * h.sqrt().asin()
}

/// Fallback middle point and polyline length of resolved (lon, lat) samples.
/// `pts` must not be empty.
fn road_summary(pts: &[(f64, f64)]) -> (LonLat, f64) {
    let mid = pts[pts.len() / 2];
    let len = pts.windows(2).map(|w| haversine_m(w[0], w[1])).sum();
    (
        LonLat {
            lon: mid.0,
            lat: mid.1,
        },
        len,
    )
}

/// Fixed-size list of sampled node ids: no heap allocation per way.
#[derive(Clone, Copy)]
struct Samples<const N: usize> {
    ids: [i64; N],
    len: u8,
}

impl<const N: usize> Samples<N> {
    fn new(refs: &[i64]) -> Self {
        let s = sample(refs, N);
        let mut ids = [0; N];
        ids[..s.len()].copy_from_slice(&s);
        Samples {
            ids,
            len: s.len() as u8,
        }
    }

    fn as_slice(&self) -> &[i64] {
        &self.ids[..usize::from(self.len)]
    }
}

/// A way waiting for its nodes. Only sampled node ids are kept, never tags.
struct PendingArea {
    ids: Samples<AREA_SAMPLES>,
    /// Without a position yet.
    poi: Option<OsmPoi>,
    addr: Option<AddrStrings>,
}

/// Owned address strings (without a position yet).
struct AddrStrings {
    housenumber: String,
    street: String,
    city: Option<String>,
    postcode: Option<String>,
}

struct PendingRoad {
    /// The way's middle node, `refs[n / 2]`: the representative point.
    mid: i64,
    ids: Samples<ROAD_SAMPLES>,
    name: String,
}

#[derive(Default)]
struct Pass1 {
    out: OsmSearchData,
    areas: Vec<PendingArea>,
    roads: Vec<PendingRoad>,
    bounds: Option<Bounds>,
}

impl Pass1 {
    fn node<'a>(
        &mut self,
        id: i64,
        lon: f64,
        lat: f64,
        tags: impl Iterator<Item = (&'a str, &'a str)>,
    ) {
        let Some(b) = self.bounds else { return };
        if !b.contains(lon, lat) {
            return;
        }
        let f = scan(tags);
        if f.category.is_none() && f.place.is_none() && f.housenumber.is_none() {
            return;
        }
        let pos = LonLat { lon, lat };
        let feature_id = feature_id(OsmKind::Node, id);
        if let Some(poi) = new_poi(&f, pos, feature_id) {
            self.out.pois.push(poi);
        }
        if let Some((name, place)) = place_of(&f) {
            self.out.places.push(OsmPlace {
                name,
                place,
                pos,
                feature_id,
            });
        }
        if let Some(a) = address_of(&f, pos) {
            self.out.addresses.push(a);
        }
    }

    fn way<'a>(
        &mut self,
        id: i64,
        refs: Vec<i64>,
        tags: impl Iterator<Item = (&'a str, &'a str)> + Clone,
    ) {
        let f = scan(tags.clone());
        let unplaced = LonLat { lon: 0.0, lat: 0.0 };
        let poi = new_poi(&f, unplaced, feature_id(OsmKind::Way, id));
        let addr = address_of(&f, unplaced).map(|a| AddrStrings {
            housenumber: a.housenumber,
            street: a.street,
            city: a.city,
            postcode: a.postcode,
        });
        if poi.is_some() || addr.is_some() {
            self.areas.push(PendingArea {
                ids: Samples::new(&refs),
                poi,
                addr,
            });
        }
        if tags.clone().any(|(k, _)| k == "highway") {
            let t: Tags = tags
                .filter(|(k, _)| tags::is_way_key(k))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            if let (Some(name), false) = (road_name(&t), refs.is_empty()) {
                self.roads.push(PendingRoad {
                    mid: refs[refs.len() / 2],
                    ids: Samples::new(&refs),
                    name,
                });
            }
        }
    }
}

/// Reads search objects from a PBF. Pass 1 handles nodes directly and keeps,
/// for ways, only their strings (when kept) and a bounded sample of node ids:
/// up to 16 for areas (centroid) and 16 for roads plus the exact middle node
/// (`refs[n / 2]`), all in fixed-size arrays. Road length is an approximation
/// over the samples, used only to rank ways. Pass 2 resolves those ids. Objects outside `bounds` are dropped. Errors never
/// include names or coordinates.
pub fn load_search(pbf: &Path, bounds: Bounds) -> Result<OsmSearchData, String> {
    let open = || ElementReader::from_path(pbf).map_err(|e| format!("cannot read PBF: {e}"));
    let mut p = Pass1 {
        bounds: Some(bounds),
        ..Pass1::default()
    };
    open()?
        .for_each(|el| match el {
            Element::Node(n) => p.node(n.id(), n.lon(), n.lat(), n.tags()),
            Element::DenseNode(n) => p.node(n.id(), n.lon(), n.lat(), n.tags()),
            Element::Way(w) => p.way(w.id(), w.refs().collect(), w.tags()),
            Element::Relation(_) => {}
        })
        .map_err(|e| format!("cannot read PBF: {e}"))?;
    let Pass1 {
        mut out,
        areas,
        roads,
        ..
    } = p;

    let mut needed: Vec<i64> = areas
        .iter()
        .flat_map(|a| a.ids.as_slice())
        .chain(
            roads
                .iter()
                .flat_map(|r| r.ids.as_slice().iter().chain([&r.mid])),
        )
        .copied()
        .collect();
    needed.sort_unstable();
    needed.dedup();
    let mut coords: Vec<Option<(f64, f64)>> = vec![None; needed.len()];
    let mut set = |id: i64, lon: f64, lat: f64| {
        if let Ok(i) = needed.binary_search(&id) {
            coords[i] = Some((lon, lat));
        }
    };
    open()?
        .for_each(|el| match el {
            Element::Node(n) => set(n.id(), n.lon(), n.lat()),
            Element::DenseNode(n) => set(n.id(), n.lon(), n.lat()),
            _ => {}
        })
        .map_err(|e| format!("cannot read PBF: {e}"))?;
    let resolve = |ids: &[i64]| -> Vec<(f64, f64)> {
        ids.iter()
            .filter_map(|id| needed.binary_search(id).ok().and_then(|i| coords[i]))
            .collect()
    };

    for a in areas {
        let pts = resolve(a.ids.as_slice());
        if pts.is_empty() {
            continue;
        }
        let n = pts.len() as f64;
        let pos = LonLat {
            lon: pts.iter().map(|p| p.0).sum::<f64>() / n,
            lat: pts.iter().map(|p| p.1).sum::<f64>() / n,
        };
        if !bounds.contains(pos.lon, pos.lat) {
            continue;
        }
        if let Some(poi) = a.poi {
            out.pois.push(OsmPoi { pos, ..poi });
        }
        if let Some(x) = a.addr {
            out.addresses.push(OsmAddress {
                housenumber: x.housenumber,
                street: x.street,
                city: x.city,
                postcode: x.postcode,
                pos,
            });
        }
    }
    for r in roads {
        let pts = resolve(r.ids.as_slice());
        if pts.is_empty() {
            continue;
        }
        let (mut pos, length_m) = road_summary(&pts);
        if let Some(&(lon, lat)) = resolve(&[r.mid]).first() {
            pos = LonLat { lon, lat };
        }
        if bounds.contains(pos.lon, pos.lat) {
            out.roads.push(OsmRoad {
                name: r.name,
                pos,
                length_m,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cat(key: &str, val: &str) -> u16 {
        CATEGORIES
            .iter()
            .find(|c| c.osm.contains(&(key, val)))
            .unwrap()
            .id
    }

    fn t(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn fields<'a>(p: &[(&'a str, &'a str)]) -> Fields<'a> {
        scan(p.iter().copied())
    }

    #[test]
    fn poi_category_from_tags() {
        let (name, c) = poi_of(&fields(&[("shop", "bakery"), ("name", "Chez Paul")])).unwrap();
        assert_eq!(name.as_deref(), Some("Chez Paul"));
        assert_eq!(c, cat("shop", "bakery"));
        assert!(poi_of(&fields(&[("shop", "bakery")])).is_none());
        let (name, c) = poi_of(&fields(&[("amenity", "fuel")])).unwrap();
        assert_eq!(name, None);
        assert_eq!(c, cat("amenity", "fuel"));
        assert!(poi_of(&fields(&[("name", "X")])).is_none());
        assert!(poi_of(&fields(&[("shop", "nonexistent"), ("name", "X")])).is_none());
    }

    #[test]
    fn tourist_office_needs_both_tags() {
        let office = cat("tourism", "information");
        let named = |extra: &[(&'static str, &'static str)]| {
            let mut tags = vec![("tourism", "information"), ("name", "Office")];
            tags.extend_from_slice(extra);
            poi_of(&fields(&tags)).map(|p| p.1)
        };
        assert_eq!(named(&[("information", "office")]), Some(office));
        assert_eq!(named(&[]), None, "no information tag");
        for v in ["board", "guidepost", "map"] {
            assert_eq!(named(&[("information", v)]), None, "{v}");
        }
        // Tag order does not matter.
        let first = poi_of(&fields(&[
            ("information", "office"),
            ("name", "Office"),
            ("tourism", "information"),
        ]));
        assert_eq!(first.map(|p| p.1), Some(office));
        // A board that is also something else keeps that category.
        let bakery = cat("shop", "bakery");
        let other = poi_of(&fields(&[
            ("tourism", "information"),
            ("information", "board"),
            ("shop", "bakery"),
            ("name", "X"),
        ]));
        assert_eq!(other.map(|p| p.1), Some(bakery));
    }

    #[test]
    fn first_category_in_table_order_wins() {
        let a = cat("amenity", "fuel");
        let b = cat("shop", "bakery");
        let first = a.min(b);
        let c = poi_of(&fields(&[
            ("shop", "bakery"),
            ("amenity", "fuel"),
            ("name", "X"),
        ]))
        .unwrap()
        .1;
        assert_eq!(c, first);
    }

    #[test]
    fn place_kinds() {
        let p = |v| place_of(&fields(&[("place", v), ("name", "Lieu")]));
        for k in [
            "city",
            "town",
            "village",
            "suburb",
            "quarter",
            "neighbourhood",
            "hamlet",
            "isolated_dwelling",
            "locality",
        ] {
            assert_eq!(p(k), Some(("Lieu".to_string(), k.to_string())));
        }
        for k in ["county", "state", "island", "farm", "square"] {
            assert!(p(k).is_none());
        }
        assert!(place_of(&fields(&[("place", "town")])).is_none());
    }

    #[test]
    fn address_from_tags() {
        let p = LonLat {
            lon: 3.0,
            lat: 45.0,
        };
        let a = address_of(
            &fields(&[
                ("addr:housenumber", "12"),
                ("addr:street", "Rue Blatin"),
                ("addr:city", "Clermont-Ferrand"),
                ("addr:postcode", "63000"),
            ]),
            p,
        )
        .unwrap();
        assert_eq!(a.housenumber, "12");
        assert_eq!(a.street, "Rue Blatin");
        assert_eq!(a.city.as_deref(), Some("Clermont-Ferrand"));
        assert_eq!(a.postcode.as_deref(), Some("63000"));
        assert!(address_of(&fields(&[("addr:housenumber", "12")]), p).is_none());
        assert!(address_of(&fields(&[("addr:street", "X")]), p).is_none());
        assert!(
            address_of(
                &fields(&[("addr:housenumber", "1"), ("addr:place", "Lieu")]),
                p
            )
            .is_none()
        );
    }

    #[test]
    fn named_road_only_car_routable() {
        assert_eq!(
            road_name(&t(&[("highway", "residential"), ("name", "Rue A")])).as_deref(),
            Some("Rue A")
        );
        assert!(road_name(&t(&[("highway", "footway"), ("name", "Rue A")])).is_none());
        assert!(road_name(&t(&[("highway", "residential")])).is_none());
    }

    #[test]
    fn sampling_keeps_ends_and_caps() {
        let ids: Vec<i64> = (0..100).collect();
        let s = sample(&ids, 8);
        assert_eq!(s.len(), 8);
        assert_eq!((s[0], s[7]), (0, 99));
        assert_eq!(sample(&ids[..3], 8), vec![0, 1, 2]);
    }

    #[test]
    fn samples_are_fixed_size_and_mid_is_exact() {
        let refs: Vec<i64> = (100..300).collect();
        let s = Samples::<ROAD_SAMPLES>::new(&refs);
        assert_eq!(s.as_slice().len(), ROAD_SAMPLES);
        assert_eq!(refs[refs.len() / 2], 200);
        let mut p = Pass1::default();
        p.way(
            1,
            refs.clone(),
            [("highway", "residential"), ("name", "Rue A")].into_iter(),
        );
        assert_eq!(p.roads[0].mid, 200);
    }

    #[test]
    fn road_point_and_length() {
        let pts = [(0.0, 45.0), (0.001, 45.0), (0.002, 45.0)];
        let (pos, len) = road_summary(&pts);
        assert_eq!(pos.lon, 0.001);
        assert!((len - 157.5).abs() < 1.0, "{len}");
    }

    #[test]
    fn feature_ids_follow_the_tiles() {
        assert_eq!(feature_id(OsmKind::Node, 12), Some(121));
        assert_eq!(feature_id(OsmKind::Way, 12), Some(122));
        assert_eq!(feature_id(OsmKind::Node, -1), None);
    }

    #[test]
    fn poi_keeps_its_own_address() {
        let tags = [
            ("amenity", "pharmacy"),
            ("name", "Pharmacie"),
            ("addr:street", "Rue Blatin"),
            ("addr:housenumber", "18 bis"),
        ];
        let mut p = Pass1 {
            bounds: Bounds::parse("2,44,4,46").ok(),
            ..Pass1::default()
        };
        p.node(12, 3.0, 45.0, tags.into_iter());
        p.way(12, vec![1, 2, 3], tags.into_iter());
        let node = &p.out.pois[0];
        let way = p.areas[0].poi.as_ref().unwrap();
        for (poi, id) in [(node, 121), (way, 122)] {
            assert_eq!(poi.street.as_deref(), Some("Rue Blatin"));
            assert_eq!(poi.housenumber.as_deref(), Some("18 bis"));
            assert_eq!(poi.feature_id, Some(id));
        }
    }

    #[test]
    fn place_nodes_keep_their_feature_id() {
        let mut p = Pass1 {
            bounds: Bounds::parse("2,44,4,46").ok(),
            ..Pass1::default()
        };
        p.node(
            7,
            3.0,
            45.0,
            [("place", "hamlet"), ("name", "Lieu")].into_iter(),
        );
        assert_eq!(p.out.places[0].feature_id, Some(71));
    }
}
