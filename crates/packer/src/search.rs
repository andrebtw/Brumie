// SPDX-License-Identifier: GPL-3.0-or-later
//! Search section assembly: BAN address rows and OSM search data become
//! commune, street, locality and place entries (spec §7.3, §7.7), written
//! with the core [`IndexBuilder`].
//!
//! Order of work: communes (BAN, then OSM towns with no BAN twin), BAN
//! streets and lieux-dits, OSM roads with no BAN twin, OSM addresses with no
//! BAN twin within 200 m, localities, places. OSM objects take the commune
//! of the nearest BAN address row within 1 km, else the nearest commune
//! entry ([`Locator`]); with no commune at all (no BAN row and no OSM town),
//! OSM roads and addresses are skipped and localities and places have no
//! commune. Named places with the same category and normalized name within
//! 300 m of a kept one are merged into it (the first object, in input
//! order). Communes, localities and places keep the map feature ids of their
//! OSM objects, so a tap on the map finds them. Stats carry counts only,
//! never names or positions.

use std::collections::HashMap;
use std::fmt;

use brumie_core::geo::LonLat;
use brumie_core::search::{
    BuildEntry, EntryKind, HouseNumber, IndexBuilder, category, parse_suffix, tokenize,
};

use crate::ban::BanRow;
use crate::osm::places::{OsmPoi, OsmSearchData};

/// BAN `numero` of a lieu-dit row (no house number).
const LIEU_DIT: u32 = 99_999;
/// An OSM town and a commune of the same name closer than this are one commune.
const SAME_COMMUNE_M: f64 = 10_000.0;
/// An OSM address with a BAN twin (same street and number) closer than this is dropped.
const ADDRESS_TWIN_M: f64 = 200.0;
/// An OSM road (or fallback address) with a same-named BAN street closer than
/// this, in any commune, is that street: commune centres are single points,
/// so the nearest centre can miss the right commune near a border.
const BAN_STREET_NEAR_M: f64 = 1_000.0;
/// Cell size of the BAN street points index, in degrees.
const NEAR_CELL_DEG: f64 = 0.02;
const EARTH_RADIUS_M: f64 = 6_371_008.8;
/// An OSM object takes the commune of the nearest BAN row within this.
const BAN_ROW_NEAR_M: f64 = 1_000.0;
/// Cell size of the BAN row grid, in degrees (about 220 m by 150 m).
const ROW_CELL_DEG: f64 = 0.002;
/// A place with no `addr:street` takes the street of the nearest numbered BAN
/// row within this.
const PLACE_STREET_NEAR_M: f64 = 50.0;
/// It takes that row's house number too within this.
const PLACE_HOUSE_NEAR_M: f64 = 15.0;
/// Cell size of the nearest-commune grid, in degrees.
const GRID_DEG: f64 = 0.1;
/// A named place within this of a kept place with the same category and
/// normalized name is the same place (bus stop poles, platforms, an object
/// mapped as both node and area).
const SAME_PLACE_M: f64 = 300.0;
/// OSM `place` values that are communes.
const COMMUNE_PLACES: [&str; 3] = ["city", "town", "village"];

/// Département names by the first two characters of the INSEE code: the
/// départements the Puy-de-Dôme bounds touch.
const DEPARTEMENTS: [(&str, &str); 7] = [
    ("03", "Allier"),
    ("15", "Cantal"),
    ("19", "Corrèze"),
    ("23", "Creuse"),
    ("42", "Loire"),
    ("43", "Haute-Loire"),
    ("63", "Puy-de-Dôme"),
];

/// What went into a Search section. Counts only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchStats {
    /// Commune entries, OSM-only ones included.
    pub communes: usize,
    /// Commune entries from OSM towns without a BAN commune.
    pub osm_communes: usize,
    /// Street entries of every source.
    pub streets: usize,
    /// Street entries from BAN lieux-dits.
    pub lieux_dits: usize,
    /// Street entries (no numbers) from BAN `nom_ld` of numbered rows.
    pub nom_ld_streets: usize,
    /// Street entries from OSM roads.
    pub osm_roads: usize,
    /// Street entries created for OSM addresses.
    pub osm_address_streets: usize,
    /// OSM house numbers added (to any street).
    pub osm_addresses: usize,
    /// OSM addresses dropped because BAN has them within 200 m.
    pub osm_address_twins: usize,
    /// OSM roads skipped because a same-named BAN street of another commune
    /// lies within 1 km.
    pub osm_road_near_ban: usize,
    /// OSM addresses put into a same-named BAN street of another commune
    /// within 1 km.
    pub osm_address_near_ban: usize,
    pub localities: usize,
    pub places: usize,
    /// Named places merged into a same-named place of the same category
    /// within 300 m.
    pub places_merged: usize,
}

impl fmt::Display for SearchStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "communes {} (OSM-only {}), streets {} (lieux-dits {}, from nom_ld {}, \
             OSM roads {}, from OSM addresses {}), OSM roads near a BAN twin {}, \
             OSM numbers added {} (BAN twins dropped {}, into a nearby BAN street {}), \
             localities {}, places {} (merged {})",
            self.communes,
            self.osm_communes,
            self.streets,
            self.lieux_dits,
            self.nom_ld_streets,
            self.osm_roads,
            self.osm_address_streets,
            self.osm_road_near_ban,
            self.osm_addresses,
            self.osm_address_twins,
            self.osm_address_near_ban,
            self.localities,
            self.places,
            self.places_merged,
        )
    }
}

/// A name in normal form: its [`tokenize`] tokens joined by one space. Used
/// for every grouping and twin check.
pub fn normalized(s: &str) -> String {
    let mut tokens = Vec::new();
    tokenize(s, &mut tokens);
    tokens.join(" ")
}

fn departement(insee: &str) -> &'static str {
    let code = insee.get(..2).unwrap_or("");
    DEPARTEMENTS
        .iter()
        .find(|(c, _)| *c == code)
        .map_or("", |(_, name)| name)
}

/// Equirectangular distance in metres (fine at commune scale).
fn distance_m(a: LonLat, b: LonLat) -> f64 {
    let x = (b.lon - a.lon).to_radians() * ((a.lat + b.lat) / 2.0).to_radians().cos();
    let y = (b.lat - a.lat).to_radians();
    EARTH_RADIUS_M * x.hypot(y)
}

/// Parses an OSM `addr:housenumber` ("12", "12bis", "12 B"). Ranges and
/// lists ("10-12", "3;5") are not a single number: `None`.
fn parse_house(s: &str) -> Option<(u16, u8)> {
    let s = s.trim();
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let number = s[..digits].parse().ok()?;
    Some((number, parse_suffix(s[digits..].trim())?))
}

/// A BAN display name with its first character uppercased when it is a
/// lowercase letter ("place de Jaude" → "Place de Jaude"); some communes
/// write street types in lowercase. Everything else is kept as is.
fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_lowercase() => c.to_uppercase().chain(chars).collect(),
        _ => s.to_string(),
    }
}

fn add_postcode(list: &mut Vec<String>, cp: &str) {
    let cp = cp.trim();
    if !cp.is_empty() && !list.iter().any(|c| c == cp) {
        list.push(cp.to_string());
    }
}

/// Uniform grid over points, for nearest-point queries.
#[derive(Default)]
struct Grid {
    cells: HashMap<(i32, i32), Vec<(LonLat, usize)>>,
    min: (i32, i32),
    max: (i32, i32),
}

fn cell_of(p: LonLat) -> (i32, i32) {
    (
        (p.lon / GRID_DEG).floor() as i32,
        (p.lat / GRID_DEG).floor() as i32,
    )
}

impl Grid {
    fn insert(&mut self, p: LonLat, item: usize) {
        let c = cell_of(p);
        if self.cells.is_empty() {
            (self.min, self.max) = (c, c);
        }
        self.min = (self.min.0.min(c.0), self.min.1.min(c.1));
        self.max = (self.max.0.max(c.0), self.max.1.max(c.1));
        self.cells.entry(c).or_default().push((p, item));
    }

    /// The nearest item to `p` (ties: the lowest item).
    fn nearest(&self, p: LonLat) -> Option<usize> {
        if self.cells.is_empty() {
            return None;
        }
        let q = cell_of(p);
        // A point in ring r + 1 is at least r whole cells away along one
        // axis; a cell is narrowest along longitude at the highest latitude.
        let lat_hi = [
            f64::from(self.min.1) * GRID_DEG,
            f64::from(self.max.1 + 1) * GRID_DEG,
            p.lat,
        ]
        .iter()
        .fold(0.0f64, |m, l| m.max(l.abs()))
        .min(89.0);
        let cell_m = EARTH_RADIUS_M * GRID_DEG.to_radians() * lat_hi.to_radians().cos();
        let mut best: Option<(f64, usize)> = None;
        let mut r = 0i32;
        loop {
            for dx in -r..=r {
                for dy in -r..=r {
                    if dx.abs() != r && dy.abs() != r {
                        continue;
                    }
                    let Some(points) = self.cells.get(&(q.0 + dx, q.1 + dy)) else {
                        continue;
                    };
                    for &(pt, item) in points {
                        let d = distance_m(p, pt);
                        if best.is_none_or(|(bd, bi)| (d, item) < (bd, bi)) {
                            best = Some((d, item));
                        }
                    }
                }
            }
            let covered = q.0 - r <= self.min.0
                && q.0 + r >= self.max.0
                && q.1 - r <= self.min.1
                && q.1 + r >= self.max.1;
            match best {
                Some((d, _)) if d <= f64::from(r) * cell_m => break,
                _ if covered => break,
                _ => r += 1,
            }
        }
        best.map(|(_, i)| i)
    }
}

struct Commune {
    /// Of the OSM town that names or positions it.
    feature_id: Option<u64>,
    name: String,
    postcodes: Vec<String>,
    dep: &'static str,
    pos: LonLat,
}

impl Commune {
    /// Context tokens of an entry in this commune: its name and postcodes.
    fn search_context(&self) -> Vec<String> {
        let mut v = vec![self.name.clone()];
        v.extend(self.postcodes.iter().cloned());
        v
    }
}

/// All communes, with lookups by normalized name and by position.
#[derive(Default)]
struct Communes {
    list: Vec<Commune>,
    by_name: HashMap<String, Vec<usize>>,
    grid: Grid,
}

impl Communes {
    fn push(&mut self, c: Commune, norm: String) -> usize {
        let i = self.list.len();
        self.grid.insert(c.pos, i);
        self.by_name.entry(norm).or_default().push(i);
        self.list.push(c);
        i
    }

    /// The commune named `norm` nearest to `p`, if within `max_m`.
    fn named_near(&self, norm: &str, p: LonLat, max_m: f64) -> Option<usize> {
        self.by_name
            .get(norm)?
            .iter()
            .map(|&i| (distance_m(p, self.list[i].pos), i))
            .filter(|&(d, _)| d <= max_m)
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, i)| i)
    }
}

struct Street {
    commune: usize,
    name: String,
    postcodes: Vec<String>,
    /// Set for BAN streets (after their numbers), lieux-dits and roads;
    /// streets made from OSM addresses get theirs at the end.
    pos: Option<LonLat>,
    numbers: Vec<HouseNumber>,
    /// Length of the representative way, for streets made from OSM roads.
    road_len: Option<f64>,
}

impl Street {
    fn new(commune: usize, name: &str) -> Street {
        Street {
            commune,
            name: name.to_string(),
            postcodes: Vec::new(),
            pos: None,
            numbers: Vec::new(),
            road_len: None,
        }
    }

    /// Sorts and dedups (number, suffix), keeping the first position seen.
    fn dedup_numbers(&mut self) {
        self.numbers.sort_by_key(|n| (n.number, n.suffix));
        self.numbers.dedup_by_key(|n| (n.number, n.suffix));
    }

    /// The position of the number closest to the median number.
    fn median_pos(&self) -> Option<LonLat> {
        self.numbers.get(self.numbers.len() / 2).map(|n| n.pos)
    }
}

/// Streets keyed by (commune, normalized name).
#[derive(Default)]
struct Streets {
    list: Vec<Street>,
    index: HashMap<(usize, String), usize>,
}

impl Streets {
    fn get(&self, commune: usize, norm: &str) -> Option<usize> {
        // The key needs an owned String; lookups are not hot enough to matter.
        self.index.get(&(commune, norm.to_string())).copied()
    }

    fn insert(&mut self, norm: String, s: Street) -> usize {
        let i = self.list.len();
        self.index.insert((s.commune, norm), i);
        self.list.push(s);
        i
    }
}

fn near_cell(p: LonLat) -> (i32, i32) {
    (
        (p.lon / NEAR_CELL_DEG).floor() as i32,
        (p.lat / NEAR_CELL_DEG).floor() as i32,
    )
}

/// Points of BAN streets (house numbers and street positions), bucketed by
/// normalized name and cell, for "same-named BAN street nearby" checks in
/// any commune.
#[derive(Default)]
struct BanNear {
    names: HashMap<String, u32>,
    cells: HashMap<(u32, i32, i32), Vec<(LonLat, usize)>>,
}

impl BanNear {
    /// Indexes every street in `streets` (call it while they are all BAN).
    fn new(streets: &Streets) -> BanNear {
        let mut me = BanNear::default();
        for ((_, norm), &si) in &streets.index {
            let next = u32::try_from(me.names.len()).expect("too many street names");
            let id = *me.names.entry(norm.clone()).or_insert(next);
            let s = &streets.list[si];
            for p in s.numbers.iter().map(|n| n.pos).chain(s.pos) {
                let (x, y) = near_cell(p);
                me.cells.entry((id, x, y)).or_default().push((p, si));
            }
        }
        me
    }

    /// The BAN street named `norm` with a point nearest `p`, within `max_m`
    /// (ties: the lowest street index).
    fn nearest(&self, norm: &str, p: LonLat, max_m: f64) -> Option<usize> {
        let &id = self.names.get(norm)?;
        let (kx, ky) = cell_reach(p, max_m, NEAR_CELL_DEG);
        let (cx, cy) = near_cell(p);
        let mut best: Option<(f64, usize)> = None;
        for x in cx - kx..=cx + kx {
            for y in cy - ky..=cy + ky {
                for &(q, si) in self.cells.get(&(id, x, y)).into_iter().flatten() {
                    let d = distance_m(p, q);
                    if d <= max_m && best.is_none_or(|b| (d, si) < b) {
                        best = Some((d, si));
                    }
                }
            }
        }
        best.map(|(_, si)| si)
    }
}

/// Grid cells to scan around a point so every point within `max_m` is
/// covered, for cells of `cell_deg` degrees: (along longitude, along
/// latitude). Cells are narrowest along longitude; a 1° margin bounds the
/// latitude of any point within reach.
fn cell_reach(p: LonLat, max_m: f64, cell_deg: f64) -> (i32, i32) {
    let cell_rad = cell_deg.to_radians();
    let lat_hi = (p.lat.abs() + 1.0).min(89.0).to_radians();
    (
        (max_m / (EARTH_RADIUS_M * cell_rad * lat_hi.cos())).ceil() as i32,
        (max_m / (EARTH_RADIUS_M * cell_rad)).ceil() as i32,
    )
}

fn row_cell(p: LonLat) -> (i32, i32) {
    (
        (p.lon / ROW_CELL_DEG).floor() as i32,
        (p.lat / ROW_CELL_DEG).floor() as i32,
    )
}

/// BAN row positions with their commune index and row index, by cell.
type RowCells = HashMap<(i32, i32), Vec<(LonLat, u32, u32)>>;

/// Finds the commune of an OSM object: the commune of the nearest BAN row
/// within 1 km (BAN rows lie inside their commune, while a commune centre is
/// one point that a neighbour's centre can beat, and a commune with a few
/// stray rows in clipped bounds gets a centre far from its territory), else
/// the nearest commune entry.
struct Locator<'a> {
    communes: &'a Communes,
    rows: RowCells,
}

impl<'a> Locator<'a> {
    fn new(communes: &'a Communes, ban: &[BanRow], by_insee: &HashMap<&str, usize>) -> Self {
        let mut rows: RowCells = HashMap::new();
        for (i, r) in ban.iter().enumerate() {
            let ci = by_insee[r.code_insee.as_str()];
            let ci = u32::try_from(ci).expect("too many communes");
            let i = u32::try_from(i).expect("too many BAN rows");
            let p = LonLat {
                lon: r.lon,
                lat: r.lat,
            };
            rows.entry(row_cell(p)).or_default().push((p, ci, i));
        }
        Locator { communes, rows }
    }

    /// The commune index for an object at `p`, `None` only with no commune.
    fn commune(&self, p: LonLat) -> Option<usize> {
        self.nearest_row(p, BAN_ROW_NEAR_M)
            .or_else(|| self.communes.grid.nearest(p))
    }

    /// The commune of the BAN row nearest `p` within `max_m` (ties: the
    /// lowest commune index).
    fn nearest_row(&self, p: LonLat, max_m: f64) -> Option<usize> {
        self.nearest_by(p, max_m, |ci, _| Some(ci))
            .map(|(_, ci)| ci as usize)
    }

    /// The nearest BAN row to `p` within `max_m` among those `key` accepts
    /// (given a row's commune index and row index): its distance and key
    /// (ties: the lowest key). Scans rings of cells outward and stops once no
    /// farther ring can hold a nearer row.
    fn nearest_by(
        &self,
        p: LonLat,
        max_m: f64,
        key: impl Fn(u32, u32) -> Option<u32>,
    ) -> Option<(f64, u32)> {
        let (kx, ky) = cell_reach(p, max_m, ROW_CELL_DEG);
        let max_ring = kx.max(ky);
        // A row in ring r + 1 is at least r whole cells away along one axis;
        // a cell is narrowest along longitude (1° margin, as in cell_reach).
        let lat_hi = (p.lat.abs() + 1.0).min(89.0).to_radians();
        let cell_m = EARTH_RADIUS_M * ROW_CELL_DEG.to_radians() * lat_hi.cos();
        let (cx, cy) = row_cell(p);
        let mut best: Option<(f64, u32)> = None;
        for r in 0..=max_ring {
            if best.is_some_and(|(d, _)| d <= f64::from(r - 1) * cell_m) {
                break;
            }
            for dx in -r..=r {
                for dy in -r..=r {
                    if dx.abs() != r && dy.abs() != r {
                        continue;
                    }
                    let cell = (cx + dx, cy + dy);
                    for &(q, ci, row) in self.rows.get(&cell).into_iter().flatten() {
                        let d = distance_m(p, q);
                        if d > max_m {
                            continue;
                        }
                        if let Some(k) = key(ci, row)
                            && best.is_none_or(|b| (d, k) < b)
                        {
                            best = Some((d, k));
                        }
                    }
                }
            }
        }
        best
    }
}

/// Street and number of a place.
struct PlaceAddress {
    /// Empty when unknown.
    street: String,
    house: Option<(u16, u8)>,
}

/// The normalized street name of a BAN row; `None` when it has no usable one.
fn street_key(r: &BanRow) -> Option<String> {
    Some(normalized(&r.nom_voie)).filter(|n| !n.is_empty())
}

/// The house number and suffix code of a BAN row; `None` when the number is
/// too large for the format. An unknown suffix is dropped.
fn ban_house(r: &BanRow) -> Option<(u16, u8)> {
    let number = u16::try_from(r.numero).ok()?;
    Some((number, parse_suffix(r.rep.trim()).unwrap_or(0)))
}

/// The place's own `addr:street` (with its `addr:housenumber` when it is a
/// single number), else the street of the nearest numbered BAN row within
/// 50 m, and that row's number within 15 m. `rows` indexes `ban`.
fn place_address(poi: &OsmPoi, rows: &Locator, ban: &[BanRow]) -> PlaceAddress {
    if let Some(street) = &poi.street {
        return PlaceAddress {
            street: street.clone(),
            house: poi.housenumber.as_deref().and_then(parse_house),
        };
    }
    let numbered = |_, row: u32| {
        let r = &ban[row as usize];
        (r.numero != LIEU_DIT && street_key(r).is_some()).then_some(row)
    };
    let Some((d, row)) = rows.nearest_by(poi.pos, PLACE_STREET_NEAR_M, numbered) else {
        return PlaceAddress {
            street: String::new(),
            house: None,
        };
    };
    let r = &ban[row as usize];
    PlaceAddress {
        street: capitalize_first(&r.nom_voie),
        house: ban_house(r).filter(|_| d <= PLACE_HOUSE_NEAR_M),
    }
}

/// Builds a Search section from BAN rows and OSM search data.
pub fn build_search(ban: &[BanRow], osm: &OsmSearchData) -> (Vec<u8>, SearchStats) {
    let mut stats = SearchStats::default();
    let (communes, by_insee) = communes(ban, osm, &mut stats);
    let locator = Locator::new(&communes, ban, &by_insee);
    let mut streets = Streets::default();
    let twins = ban_streets(ban, &by_insee, &mut streets, &mut stats);
    let near = BanNear::new(&streets);
    osm_roads(osm, &locator, &near, &mut streets, &mut stats);
    osm_addresses(osm, &locator, &twins, &near, &mut streets, &mut stats);

    let mut b = IndexBuilder::new();
    let ids: Vec<u32> = communes
        .list
        .iter()
        .map(|c| {
            b.add(BuildEntry {
                kind: EntryKind::Commune,
                category: 0,
                commune: None,
                pos: c.pos,
                name: c.name.clone(),
                detail: c.dep.to_string(),
                street: String::new(),
                house: None,
                features: c.feature_id.into_iter().collect(),
                search_context: c.postcodes.clone(),
                numbers: Vec::new(),
            })
        })
        .collect();
    stats.communes = ids.len();

    for mut s in streets.list {
        s.dedup_numbers();
        let Some(pos) = s.pos.or_else(|| s.median_pos()) else {
            continue;
        };
        let c = &communes.list[s.commune];
        let postcodes = if s.postcodes.is_empty() {
            &c.postcodes
        } else {
            &s.postcodes
        };
        let first = postcodes.first().map_or("", String::as_str);
        let mut search_context = vec![c.name.clone()];
        search_context.extend(postcodes.iter().cloned());
        b.add(BuildEntry {
            kind: EntryKind::Street,
            category: 0,
            commune: Some(ids[s.commune]),
            pos,
            name: s.name,
            detail: first.to_string(),
            street: String::new(),
            house: None,
            features: Vec::new(),
            search_context,
            numbers: s.numbers,
        });
        stats.streets += 1;
    }

    for p in &osm.places {
        if COMMUNE_PLACES.contains(&p.place.as_str()) || normalized(&p.name).is_empty() {
            continue;
        }
        let ci = locator.commune(p.pos);
        let c = ci.map(|i| &communes.list[i]);
        b.add(BuildEntry {
            kind: EntryKind::Locality,
            category: 0,
            commune: ci.map(|i| ids[i]),
            pos: p.pos,
            name: p.name.clone(),
            detail: String::new(),
            street: String::new(),
            house: None,
            features: p.feature_id.into_iter().collect(),
            search_context: c.map_or_else(Vec::new, Commune::search_context),
            numbers: Vec::new(),
        });
        stats.localities += 1;
    }

    for (poi, features) in merge_places(&osm.pois, &mut stats) {
        let ci = locator.commune(poi.pos);
        let c = ci.map(|i| &communes.list[i]);
        let address = place_address(poi, &locator, ban);
        b.add(BuildEntry {
            kind: EntryKind::Place,
            category: poi.category,
            commune: ci.map(|i| ids[i]),
            pos: poi.pos,
            // Empty when unnamed: the app shows the category label.
            name: poi.name.clone().unwrap_or_default(),
            detail: String::new(),
            street: address.street,
            house: address.house,
            features,
            search_context: c.map_or_else(Vec::new, Commune::search_context),
            numbers: Vec::new(),
        });
        stats.places += 1;
    }

    (b.finish(), stats)
}

/// The places to index, in input order, each with its own feature id and those
/// of the places merged into it. POIs of an unknown category are left out.
fn merge_places<'a>(pois: &'a [OsmPoi], stats: &mut SearchStats) -> Vec<(&'a OsmPoi, Vec<u64>)> {
    let mut places: Vec<(&OsmPoi, Vec<u64>)> = Vec::new();
    // Indices into `places` of named ones, by (category, normalized name).
    let mut kept: HashMap<(u16, String), Vec<usize>> = HashMap::new();
    for poi in pois {
        if category(poi.category).is_none() {
            continue;
        }
        if let Some(name) = &poi.name {
            let norm = normalized(name);
            if !norm.is_empty() {
                let seen = kept.entry((poi.category, norm)).or_default();
                let near = |i: &&usize| distance_m(places[**i].0.pos, poi.pos) <= SAME_PLACE_M;
                if let Some(&i) = seen.iter().find(near) {
                    places[i].1.extend(poi.feature_id);
                    stats.places_merged += 1;
                    continue;
                }
                seen.push(places.len());
            }
        }
        places.push((poi, poi.feature_id.into_iter().collect()));
    }
    places
}

/// Communes from BAN (one per INSEE code), placed on a same-named OSM town
/// within 10 km when there is one, then OSM towns with no same-named commune
/// within 10 km. Also returns the commune index of each INSEE code.
fn communes<'a>(
    ban: &'a [BanRow],
    osm: &OsmSearchData,
    stats: &mut SearchStats,
) -> (Communes, HashMap<&'a str, usize>) {
    let towns: Vec<_> = osm
        .places
        .iter()
        .filter(|p| COMMUNE_PLACES.contains(&p.place.as_str()))
        .map(|p| (normalized(&p.name), p))
        .filter(|(n, _)| !n.is_empty())
        .collect();
    let mut towns_by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, (n, _)) in towns.iter().enumerate() {
        towns_by_name.entry(n).or_default().push(i);
    }

    // (commune, lon sum, lat sum, rows) per INSEE code, in first-seen order.
    let mut acc: Vec<(Commune, f64, f64, f64)> = Vec::new();
    let mut by_insee: HashMap<&str, usize> = HashMap::new();
    for r in ban {
        let i = *by_insee.entry(&r.code_insee).or_insert_with(|| {
            acc.push((
                Commune {
                    feature_id: None,
                    name: r.nom_commune.clone(),
                    postcodes: Vec::new(),
                    dep: departement(&r.code_insee),
                    pos: LonLat { lon: 0.0, lat: 0.0 },
                },
                0.0,
                0.0,
                0.0,
            ));
            acc.len() - 1
        });
        let a = &mut acc[i];
        add_postcode(&mut a.0.postcodes, &r.code_postal);
        a.1 += r.lon;
        a.2 += r.lat;
        a.3 += 1.0;
    }

    let mut out = Communes::default();
    for (mut c, lon, lat, n) in acc {
        c.postcodes.sort();
        let mean = LonLat {
            lon: lon / n,
            lat: lat / n,
        };
        let norm = normalized(&c.name);
        let town = towns_by_name
            .get(norm.as_str())
            .into_iter()
            .flatten()
            .map(|&t| (distance_m(mean, towns[t].1.pos), t))
            .filter(|&(d, _)| d <= SAME_COMMUNE_M)
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, t)| towns[t].1);
        c.pos = town.map_or(mean, |t| t.pos);
        c.feature_id = town.and_then(|t| t.feature_id);
        out.push(c, norm);
    }

    for (norm, t) in towns {
        if out.named_near(&norm, t.pos, SAME_COMMUNE_M).is_some() {
            continue;
        }
        let dep = out.grid.nearest(t.pos).map_or("", |i| out.list[i].dep);
        out.push(
            Commune {
                feature_id: t.feature_id,
                name: t.name.clone(),
                postcodes: Vec::new(),
                dep,
                pos: t.pos,
            },
            norm,
        );
        stats.osm_communes += 1;
    }
    (out, by_insee)
}

/// BAN house numbers by (normalized street, number), for the OSM twin check.
type Twins = HashMap<(String, u16), Vec<LonLat>>;

/// Streets grouped from numbered BAN rows, then lieux-dits that are not
/// already a street of their commune: rows numbered 99999, then the `nom_ld`
/// of numbered rows when it differs from their `nom_voie`.
fn ban_streets(
    ban: &[BanRow],
    by_insee: &HashMap<&str, usize>,
    streets: &mut Streets,
    stats: &mut SearchStats,
) -> Twins {
    let mut twins = Twins::new();
    for r in ban.iter().filter(|r| r.numero != LIEU_DIT) {
        let Some(norm) = street_key(r) else {
            continue;
        };
        let ci = by_insee[r.code_insee.as_str()];
        let pos = LonLat {
            lon: r.lon,
            lat: r.lat,
        };
        let si = match streets.get(ci, &norm) {
            Some(i) => i,
            None => streets.insert(
                norm.clone(),
                Street::new(ci, &capitalize_first(&r.nom_voie)),
            ),
        };
        let s = &mut streets.list[si];
        add_postcode(&mut s.postcodes, &r.code_postal);
        match ban_house(r) {
            Some((number, suffix)) => {
                s.numbers.push(HouseNumber {
                    number,
                    suffix,
                    pos,
                });
                twins.entry((norm, number)).or_default().push(pos);
            }
            // A number the format cannot hold: the street still exists.
            None => {
                s.pos.get_or_insert(pos);
            }
        }
    }
    for s in &mut streets.list {
        s.dedup_numbers();
        if !s.numbers.is_empty() {
            s.pos = s.median_pos();
        }
    }

    for r in ban.iter().filter(|r| r.numero == LIEU_DIT) {
        let name = if r.nom_ld.trim().is_empty() {
            &r.nom_voie
        } else {
            &r.nom_ld
        };
        let norm = normalized(name);
        let ci = by_insee[r.code_insee.as_str()];
        if norm.is_empty() || streets.get(ci, &norm).is_some() {
            continue;
        }
        let mut s = Street::new(ci, &capitalize_first(name));
        add_postcode(&mut s.postcodes, &r.code_postal);
        s.pos = Some(LonLat {
            lon: r.lon,
            lat: r.lat,
        });
        streets.insert(norm, s);
        stats.lieux_dits += 1;
    }

    // `nom_ld` of numbered rows, grouped by (commune, normalized name):
    // (commune, name, postcodes, row positions), in first-seen order.
    let mut groups: Vec<(usize, &str, Vec<String>, Vec<LonLat>)> = Vec::new();
    let mut group_of: HashMap<(usize, String), usize> = HashMap::new();
    for r in ban.iter().filter(|r| r.numero != LIEU_DIT) {
        let norm = normalized(&r.nom_ld);
        if norm.is_empty() || norm == normalized(&r.nom_voie) {
            continue;
        }
        let ci = by_insee[r.code_insee.as_str()];
        let g = *group_of.entry((ci, norm)).or_insert_with(|| {
            groups.push((ci, &r.nom_ld, Vec::new(), Vec::new()));
            groups.len() - 1
        });
        add_postcode(&mut groups[g].2, &r.code_postal);
        groups[g].3.push(LonLat {
            lon: r.lon,
            lat: r.lat,
        });
    }
    for (ci, name, postcodes, points) in groups {
        let norm = normalized(name);
        if streets.get(ci, &norm).is_some() {
            continue;
        }
        let n = points.len() as f64;
        let mean = LonLat {
            lon: points.iter().map(|p| p.lon).sum::<f64>() / n,
            lat: points.iter().map(|p| p.lat).sum::<f64>() / n,
        };
        let pos = points
            .iter()
            .copied()
            .min_by(|a, b| distance_m(mean, *a).total_cmp(&distance_m(mean, *b)));
        let mut s = Street::new(ci, &capitalize_first(name));
        s.postcodes = postcodes;
        s.pos = pos;
        streets.insert(norm, s);
        stats.nom_ld_streets += 1;
    }
    twins
}

/// One street per (commune, normalized name) of OSM roads with no BAN street
/// of that name in that commune nor within 1 km in any commune, at the
/// longest way's point. The commune comes from the [`Locator`].
fn osm_roads(
    osm: &OsmSearchData,
    locator: &Locator,
    near: &BanNear,
    streets: &mut Streets,
    stats: &mut SearchStats,
) {
    for road in &osm.roads {
        let norm = normalized(&road.name);
        let Some(ci) = locator.commune(road.pos) else {
            return;
        };
        if norm.is_empty() {
            continue;
        }
        match streets.get(ci, &norm) {
            Some(si) => {
                let s = &mut streets.list[si];
                // A BAN street (no road length) wins; else keep the longest way.
                if s.road_len.is_some_and(|l| road.length_m > l) {
                    s.name.clone_from(&road.name);
                    s.pos = Some(road.pos);
                    s.road_len = Some(road.length_m);
                }
            }
            None if near.nearest(&norm, road.pos, BAN_STREET_NEAR_M).is_some() => {
                stats.osm_road_near_ban += 1;
            }
            None => {
                let mut s = Street::new(ci, &road.name);
                s.pos = Some(road.pos);
                s.road_len = Some(road.length_m);
                streets.insert(norm, s);
                stats.osm_roads += 1;
            }
        }
    }
}

/// OSM addresses with no BAN twin within 200 m: into the same-named street
/// of the located commune ([`Locator`]), else a street in the `addr:city`
/// commune. Without a matching `addr:city`: into a same-named BAN street
/// within 1 km in any commune, else a street of the located commune.
/// Streets are created if needed.
fn osm_addresses(
    osm: &OsmSearchData,
    locator: &Locator,
    twins: &Twins,
    near: &BanNear,
    streets: &mut Streets,
    stats: &mut SearchStats,
) {
    for a in &osm.addresses {
        let Some((number, suffix)) = parse_house(&a.housenumber) else {
            continue;
        };
        let norm = normalized(&a.street);
        if norm.is_empty() {
            continue;
        }
        let near_twin = twins
            .get(&(norm.clone(), number))
            .is_some_and(|ps| ps.iter().any(|&p| distance_m(p, a.pos) <= ADDRESS_TWIN_M));
        if near_twin {
            stats.osm_address_twins += 1;
            continue;
        }
        let Some(nearest) = locator.commune(a.pos) else {
            return;
        };
        let si = match streets.get(nearest, &norm) {
            Some(i) => i,
            None => {
                let city = a.city.as_deref().and_then(|city| {
                    locator
                        .communes
                        .named_near(&normalized(city), a.pos, f64::INFINITY)
                });
                let ci = city.unwrap_or(nearest);
                // Without a matching addr:city the nearest centre may be the
                // wrong side of a border: prefer a same-named BAN street nearby.
                let ban_near = match city {
                    None => near.nearest(&norm, a.pos, BAN_STREET_NEAR_M),
                    Some(_) => None,
                };
                match (streets.get(ci, &norm), ban_near) {
                    (Some(i), _) => i,
                    (None, Some(i)) => {
                        stats.osm_address_near_ban += 1;
                        i
                    }
                    (None, None) => {
                        let mut s = Street::new(ci, &a.street);
                        if let Some(cp) = &a.postcode {
                            add_postcode(&mut s.postcodes, cp);
                        }
                        stats.osm_address_streets += 1;
                        streets.insert(norm, s)
                    }
                }
            }
        };
        streets.list[si].numbers.push(HouseNumber {
            number,
            suffix,
            pos: a.pos,
        });
        stats.osm_addresses += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ll(lon: f64, lat: f64) -> LonLat {
        LonLat { lon, lat }
    }

    #[test]
    fn house_numbers_parse() {
        assert_eq!(parse_house("12"), Some((12, 0)));
        assert_eq!(parse_house(" 12bis "), Some((12, 1)));
        assert_eq!(parse_house("12 B"), Some((12, 11)));
        assert_eq!(parse_house("10-12"), None);
        assert_eq!(parse_house("3;5"), None);
        assert_eq!(parse_house("bis"), None);
        assert_eq!(parse_house("70000"), None);
    }

    #[test]
    fn first_letter_capitalized() {
        assert_eq!(capitalize_first("place de Jaude"), "Place de Jaude");
        assert_eq!(capitalize_first("Rue Blatin"), "Rue Blatin");
        assert_eq!(capitalize_first("éCOLE"), "ÉCOLE");
        assert_eq!(capitalize_first("1ère allée"), "1ère allée");
        assert_eq!(capitalize_first(" rue"), " rue");
        // Multi-char uppercase.
        assert_eq!(capitalize_first("ßa"), "SSa");
        assert_eq!(capitalize_first(""), "");
    }

    #[test]
    fn departement_names() {
        assert_eq!(departement("63113"), "Puy-de-Dôme");
        assert_eq!(departement("43157"), "Haute-Loire");
        assert_eq!(departement("75056"), "");
        assert_eq!(departement(""), "");
    }

    #[test]
    fn normalized_joins_tokens() {
        assert_eq!(normalized("Av. de l'Europe"), "avenue de l europe");
        assert_eq!(normalized("  "), "");
    }

    #[test]
    fn grid_nearest_matches_linear_scan() {
        let mut g = Grid::default();
        let mut pts = Vec::new();
        // A deterministic scatter over ~2° x 1°, some cells empty.
        let mut s = 12345u64;
        let mut next = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 11) as f64 / (1u64 << 53) as f64
        };
        for i in 0..300 {
            let p = ll(2.4 + 2.0 * next(), 45.3 + next());
            g.insert(p, i);
            pts.push(p);
        }
        for _ in 0..500 {
            // Queries also outside the points' extent.
            let q = ll(1.5 + 4.0 * next(), 44.5 + 2.5 * next());
            let want = (0..pts.len())
                .min_by(|&a, &b| distance_m(q, pts[a]).total_cmp(&distance_m(q, pts[b])))
                .unwrap();
            let got = g.nearest(q).unwrap();
            assert_eq!(distance_m(q, pts[got]), distance_m(q, pts[want]));
        }
        assert_eq!(Grid::default().nearest(ll(3.0, 45.0)), None);
    }

    #[test]
    fn nearest_row_matches_linear_scan() {
        let mut s = 777u64;
        let mut next = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 11) as f64 / (1u64 << 53) as f64
        };
        let insee = ["63113", "63075", "63308"];
        let ban: Vec<BanRow> = (0..400)
            .map(|i| BanRow {
                numero: 1,
                rep: String::new(),
                nom_voie: "Rue".into(),
                code_postal: "63000".into(),
                code_insee: insee[i % 3].into(),
                nom_commune: "C".into(),
                lon: 3.0 + 0.1 * next(),
                lat: 45.7 + 0.05 * next(),
                nom_ld: String::new(),
            })
            .collect();
        let by_insee: HashMap<&str, usize> =
            insee.iter().enumerate().map(|(i, c)| (*c, i)).collect();
        let communes = Communes::default();
        let loc = Locator::new(&communes, &ban, &by_insee);
        for _ in 0..500 {
            let q = ll(2.98 + 0.14 * next(), 45.68 + 0.09 * next());
            let want = ban
                .iter()
                .map(|r| {
                    (
                        distance_m(q, ll(r.lon, r.lat)),
                        by_insee[r.code_insee.as_str()],
                    )
                })
                .filter(|&(d, _)| d <= BAN_ROW_NEAR_M)
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
                .map(|(_, c)| c);
            assert_eq!(loc.nearest_row(q, BAN_ROW_NEAR_M), want);
        }
        // No commune at all: no answer.
        assert_eq!(loc.commune(ll(10.0, 10.0)), None);
    }

    #[test]
    fn stats_display_has_counts_only() {
        let s = SearchStats {
            communes: 2,
            places: 7,
            ..SearchStats::default()
        };
        let text = s.to_string();
        assert!(text.contains("communes 2") && text.contains("places 7"));
    }

    /// `p` moved `m` metres north.
    fn north(p: LonLat, m: f64) -> LonLat {
        ll(p.lon, p.lat + (m / EARTH_RADIUS_M).to_degrees())
    }

    const HERE: LonLat = LonLat {
        lon: 3.083,
        lat: 45.7772,
    };

    fn ban_row(numero: u32, rep: &str, voie: &str, at: LonLat) -> BanRow {
        BanRow {
            numero,
            rep: rep.into(),
            nom_voie: voie.into(),
            code_postal: "63000".into(),
            code_insee: "63113".into(),
            nom_commune: "Clermont-Ferrand".into(),
            lon: at.lon,
            lat: at.lat,
            nom_ld: String::new(),
        }
    }

    /// The street and number found for a place at `HERE` with these OSM tags.
    fn found(
        street: Option<&str>,
        housenumber: Option<&str>,
        ban: &[BanRow],
    ) -> (String, Option<(u16, u8)>) {
        let poi = OsmPoi {
            name: None,
            category: 0,
            pos: HERE,
            feature_id: None,
            street: street.map(str::to_string),
            housenumber: housenumber.map(str::to_string),
        };
        let communes = Communes::default();
        let by_insee = HashMap::from([("63113", 0)]);
        let rows = Locator::new(&communes, ban, &by_insee);
        let a = place_address(&poi, &rows, ban);
        (a.street, a.house)
    }

    #[test]
    fn osm_address_wins_over_ban() {
        let ban = [ban_row(3, "", "Rue Bansac", north(HERE, 5.0))];
        assert_eq!(
            found(Some("Rue Blatin"), Some("18"), &ban),
            ("Rue Blatin".into(), Some((18, 0)))
        );
        // A street without a number takes no BAN number.
        assert_eq!(
            found(Some("Rue Blatin"), None, &ban),
            ("Rue Blatin".into(), None)
        );
    }

    #[test]
    fn ban_street_within_50_m_without_number() {
        let near = [ban_row(18, "", "rue Blatin", north(HERE, 30.0))];
        assert_eq!(found(None, None, &near), ("Rue Blatin".into(), None));
        // An `addr:housenumber` without `addr:street` does not count.
        assert_eq!(found(None, Some("7"), &near), ("Rue Blatin".into(), None));
        let far = [ban_row(18, "", "Rue Blatin", north(HERE, 60.0))];
        assert_eq!(found(None, None, &far), (String::new(), None));
    }

    #[test]
    fn ban_number_within_15_m() {
        let ban = [
            ban_row(20, "", "Rue Bansac", north(HERE, 40.0)),
            ban_row(18, "bis", "Rue Blatin", north(HERE, 10.0)),
        ];
        assert_eq!(
            found(None, None, &ban),
            ("Rue Blatin".into(), Some((18, 1)))
        );
    }

    #[test]
    fn lieu_dit_rows_give_no_street() {
        let lieu_dit = ban_row(LIEU_DIT, "", "Les Granges", north(HERE, 5.0));
        assert_eq!(
            found(None, None, std::slice::from_ref(&lieu_dit)),
            (String::new(), None)
        );
        // The numbered row behind it is used.
        let ban = [lieu_dit, ban_row(4, "", "Rue Blatin", north(HERE, 30.0))];
        assert_eq!(found(None, None, &ban), ("Rue Blatin".into(), None));
    }

    #[test]
    fn rows_without_a_usable_street_name_are_skipped() {
        for voie in ["", "  ", "--", "'"] {
            let blank = ban_row(2, "", voie, north(HERE, 5.0));
            assert_eq!(
                found(None, None, std::slice::from_ref(&blank)),
                (String::new(), None),
                "{voie:?}"
            );
            // The usable row behind it is used.
            let ban = [blank, ban_row(4, "", "Rue Blatin", north(HERE, 30.0))];
            assert_eq!(
                found(None, None, &ban),
                ("Rue Blatin".into(), None),
                "{voie:?}"
            );
        }
    }

    #[test]
    fn number_too_large_keeps_the_street_only() {
        let ban = [ban_row(70_000, "", "Rue Blatin", north(HERE, 5.0))];
        assert_eq!(found(None, None, &ban), ("Rue Blatin".into(), None));
    }

    #[test]
    fn house_range_keeps_the_street_only() {
        assert_eq!(
            found(Some("Rue Blatin"), Some("10-12"), &[]),
            ("Rue Blatin".into(), None)
        );
    }
}
