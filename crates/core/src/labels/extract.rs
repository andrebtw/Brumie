// SPDX-License-Identifier: GPL-3.0-or-later
//! Label candidates from a decoded tile (OpenMapTiles schema).

use super::{
    Geom, LINE_ANCHOR_DIVISOR, LabelCandidate, LabelKind, MAX_LABEL_CHARS, MAX_LINE_POINTS,
    MAX_TILE_CANDIDATES, PoiClass,
};
use crate::geo::{TileId, WorldPoint, tile_origin, tile_size};
use crate::mvt::{Feature, Geometry, Layer, Tile, Value, decode_geometry};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Raw candidates are trimmed down to the cap whenever this many pile up, so
/// memory stays bounded whatever the tile holds.
const COMPACT_AT: usize = 4 * MAX_TILE_CANDIDATES;
/// Anchors per line piece; a piece has at most `MAX_LINE_POINTS` points.
const MAX_ANCHORS_PER_PIECE: usize = 32;

/// Road numbers shown on one road label at most.
const MAX_ROAD_REFS: usize = 2;
const PRIO_PLACE_BIG: u8 = 0;
const PRIO_ROAD_MAJOR: u8 = 1;
const PRIO_PLACE_SMALL: u8 = 2;
const PRIO_ROAD_MID: u8 = 3;
const PRIO_POI: u8 = 4;
const PRIO_ROAD_MINOR: u8 = 5;
const PRIO_POI_OTHER: u8 = 6;
const PRIO_HOUSE_NUMBER: u8 = 7;

struct Raw {
    cand: LabelCandidate,
    order: u32,
}

struct Sink {
    items: Vec<Raw>,
    next: u32,
}

impl Sink {
    fn push(&mut self, cand: LabelCandidate) {
        self.items.push(Raw {
            cand,
            order: self.next,
        });
        self.next = self.next.wrapping_add(1);
        if self.items.len() >= COMPACT_AT {
            self.trim();
        }
    }

    fn trim(&mut self) {
        self.items
            .sort_by_key(|r| (r.cand.priority, r.cand.rank, r.order));
        self.items.truncate(MAX_TILE_CANDIDATES);
    }
}

/// Extracts label candidates from `tile`, at most `MAX_TILE_CANDIDATES`,
/// best first (class priority, then rank, then feature order).
pub fn extract(tile: &Tile, id: TileId) -> Vec<LabelCandidate> {
    let mut sink = Sink {
        items: Vec::new(),
        next: 0,
    };
    for layer in &tile.layers {
        if layer.extent == 0 {
            continue;
        }
        let ctx = Ctx::new(layer, id);
        match layer.name.as_str() {
            "transportation_name" => transportation_name(layer, &ctx, &mut sink),
            "place" => place(layer, &ctx, &mut sink),
            "poi" => poi(layer, &ctx, &mut sink),
            "housenumber" => housenumber(layer, &ctx, &mut sink),
            _ => {}
        }
    }
    sink.trim();
    sink.items.into_iter().map(|r| r.cand).collect()
}

/// Tile-unit to world conversion for one layer.
struct Ctx {
    origin: WorldPoint,
    /// Zoom of the tile.
    z: u8,
    /// World units per tile unit.
    scale: f64,
    extent: i32,
    /// Distance factor: tile units to tile edges.
    unit: f64,
    spacing: f64,
}

impl Ctx {
    fn new(layer: &Layer, id: TileId) -> Ctx {
        let extent = layer.extent.min(i32::MAX as u32);
        Ctx {
            origin: tile_origin(id),
            z: id.z,
            scale: tile_size(id.z) / f64::from(layer.extent),
            extent: extent as i32,
            unit: 1.0 / f64::from(layer.extent),
            spacing: f64::from(layer.extent / LINE_ANCHOR_DIVISOR).max(1.0),
        }
    }

    fn world(&self, p: [i32; 2]) -> WorldPoint {
        WorldPoint {
            x: self.origin.x + f64::from(p[0]) * self.scale,
            y: self.origin.y + f64::from(p[1]) * self.scale,
        }
    }

    fn inside(&self, x: f64, y: f64) -> bool {
        let e = f64::from(self.extent);
        (0.0..e).contains(&x) && (0.0..e).contains(&y)
    }
}

fn str_tag<'a>(layer: &'a Layer, f: &Feature, key: &str) -> Option<&'a str> {
    match layer.tag(f, key)? {
        Value::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn rank_tag(layer: &Layer, f: &Feature, default: u16) -> u16 {
    let n = match layer.tag(f, "rank") {
        Some(Value::Int(i)) => i128::from(*i),
        Some(Value::Uint(u)) => i128::from(*u),
        Some(Value::Double(d)) if d.is_finite() => *d as i128,
        Some(Value::Float(d)) if d.is_finite() => *d as i128,
        _ => return default,
    };
    n.clamp(0, i128::from(u16::MAX)) as u16
}

fn is_dropped(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{FEFF}'
        )
}

/// Removes control, zero-width and format characters and trims. `None` when
/// more than `MAX_LABEL_CHARS` remain. The result may be empty.
fn clean(raw: &str) -> Option<String> {
    let s: String = raw.chars().filter(|&c| !is_dropped(c)).collect();
    let s = s.trim();
    if s.chars().count() > MAX_LABEL_CHARS {
        return None;
    }
    Some(String::from(s))
}

fn clean_nonempty(raw: Option<&str>) -> Option<String> {
    clean(raw?).filter(|s| !s.is_empty())
}

/// Road numbers as one label: OSM's `;` list, cleaned, duplicates dropped,
/// at most [`MAX_ROAD_REFS`] joined with " / " ("A 71 / A 89"). The first
/// alone when the joined text is too long.
fn road_refs(raw: &str) -> Option<String> {
    let mut refs: Vec<String> = Vec::new();
    for r in raw.split(';').filter_map(|r| clean_nonempty(Some(r))) {
        if refs.len() == MAX_ROAD_REFS {
            break;
        }
        if !refs.contains(&r) {
            refs.push(r);
        }
    }
    let joined = refs.join(" / ");
    if joined.chars().count() <= MAX_LABEL_CHARS {
        Some(joined).filter(|j| !j.is_empty())
    } else {
        refs.into_iter().next()
    }
}

fn kind_byte(kind: LabelKind) -> u8 {
    match kind {
        LabelKind::Street => 0,
        LabelKind::RoadRef => 1,
        LabelKind::City => 2,
        LabelKind::Town => 3,
        LabelKind::Village => 4,
        LabelKind::Neighbourhood => 5,
        LabelKind::HouseNumber => 6,
        LabelKind::Poi(c) => 16 + c as u8,
    }
}

/// FNV-1a 64 over the kind byte and the text bytes, plus the feature id's
/// bytes for POIs: POIs are told apart by feature (unnamed parkings all
/// share kind and text), while streets and places keep matching by name
/// across tiles.
pub(super) fn label_key(kind: LabelKind, text: &str, feature_id: Option<u64>) -> u64 {
    let id = match (kind, feature_id) {
        (LabelKind::Poi(_), Some(id)) => Some(id.to_le_bytes()),
        _ => None,
    };
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in core::iter::once(kind_byte(kind))
        .chain(text.bytes())
        .chain(id.into_iter().flatten())
    {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn candidate(
    kind: LabelKind,
    priority: u8,
    text: String,
    geom: Geom,
    rank: u16,
    feature_id: Option<u64>,
) -> LabelCandidate {
    LabelCandidate {
        kind,
        priority,
        key: label_key(kind, &text, feature_id),
        text,
        geom,
        rank,
        feature_id,
    }
}

fn points_of(f: &Feature) -> Vec<[i32; 2]> {
    match decode_geometry(f.kind, &f.geometry) {
        Ok(Geometry::Points(p)) => p,
        _ => Vec::new(),
    }
}

fn lines_of(f: &Feature) -> Vec<Vec<[i32; 2]>> {
    match decode_geometry(f.kind, &f.geometry) {
        Ok(Geometry::Lines(l)) => l,
        _ => Vec::new(),
    }
}

fn point_labels(
    ctx: &Ctx,
    f: &Feature,
    sink: &mut Sink,
    mut make: impl FnMut(Geom) -> LabelCandidate,
) {
    for p in points_of(f) {
        if ctx.inside(f64::from(p[0]), f64::from(p[1])) {
            sink.push(make(Geom::Point(ctx.world(p))));
        }
    }
}

fn transportation_name(layer: &Layer, ctx: &Ctx, sink: &mut Sink) {
    for f in &layer.features {
        let class = str_tag(layer, f, "class").unwrap_or("");
        let prio = match class {
            "motorway" | "trunk" | "primary" => PRIO_ROAD_MAJOR,
            "secondary" | "tertiary" => PRIO_ROAD_MID,
            "minor" | "service" => PRIO_ROAD_MINOR,
            "path" if str_tag(layer, f, "subclass") == Some("pedestrian") => PRIO_ROAD_MINOR,
            _ => continue,
        };
        let name = clean_nonempty(str_tag(layer, f, "name"));
        let road_ref = if prio == PRIO_ROAD_MAJOR {
            str_tag(layer, f, "ref").and_then(road_refs)
        } else {
            None
        };
        if name.is_none() && road_ref.is_none() {
            continue;
        }
        let rank = rank_tag(layer, f, 99);
        for line in lines_of(f) {
            for piece in pieces(&line) {
                let pts: Arc<[WorldPoint]> = piece.iter().map(|&p| ctx.world(p)).collect();
                if let Some(text) = &name {
                    for (d, _) in anchors(piece, ctx, false) {
                        let geom = Geom::Line {
                            points: Arc::clone(&pts),
                            anchor_m: (d * ctx.unit) as f32,
                            z: ctx.z,
                        };
                        sink.push(candidate(
                            LabelKind::Street,
                            prio,
                            text.clone(),
                            geom,
                            rank,
                            None,
                        ));
                    }
                }
                if let Some(text) = &road_ref {
                    for (d, _) in anchors(piece, ctx, true) {
                        let geom = Geom::Line {
                            points: Arc::clone(&pts),
                            anchor_m: (d * ctx.unit) as f32,
                            z: ctx.z,
                        };
                        sink.push(candidate(
                            LabelKind::RoadRef,
                            prio,
                            text.clone(),
                            geom,
                            rank,
                            None,
                        ));
                    }
                }
            }
        }
    }
}

/// Splits a line into pieces of at most `MAX_LINE_POINTS` points; neighbours
/// share one point.
fn pieces(line: &[[i32; 2]]) -> impl Iterator<Item = &[[i32; 2]]> {
    let step = MAX_LINE_POINTS - 1;
    let n = line.len();
    let count = if n < 2 { 0 } else { (n - 1).div_ceil(step) };
    (0..count).map(move |i| {
        let start = i * step;
        &line[start..(start + MAX_LINE_POINTS).min(n)]
    })
}

/// Anchor distances (tile units) along a piece, with the point there. Anchors
/// outside the tile are left to the neighbouring tile.
fn anchors(piece: &[[i32; 2]], ctx: &Ctx, shifted: bool) -> Vec<(f64, [f64; 2])> {
    let mut total = 0.0f64;
    for w in piece.windows(2) {
        total += seg_len(w[0], w[1]);
    }
    let mut out = Vec::new();
    if total.is_nan() || total <= 0.0 {
        return out;
    }
    let mut wanted: Vec<f64> = Vec::new();
    let first = if shifted {
        ctx.spacing
    } else {
        ctx.spacing / 2.0
    };
    let mut d = first;
    while total >= ctx.spacing && d < total && wanted.len() < MAX_ANCHORS_PER_PIECE {
        wanted.push(d);
        d += ctx.spacing;
    }
    if wanted.is_empty() {
        wanted.push(total / 2.0);
    }
    // Walk the piece once; `wanted` ascends.
    let mut seg_start = 0.0f64;
    let mut wi = 0;
    for w in piece.windows(2) {
        let len = seg_len(w[0], w[1]);
        while wi < wanted.len() && wanted[wi] <= seg_start + len {
            let t = if len > 0.0 {
                (wanted[wi] - seg_start) / len
            } else {
                0.0
            };
            let x = f64::from(w[0][0]) + (f64::from(w[1][0]) - f64::from(w[0][0])) * t;
            let y = f64::from(w[0][1]) + (f64::from(w[1][1]) - f64::from(w[0][1])) * t;
            if ctx.inside(x, y) {
                out.push((wanted[wi], [x, y]));
            }
            wi += 1;
        }
        seg_start += len;
    }
    out
}

fn seg_len(a: [i32; 2], b: [i32; 2]) -> f64 {
    let dx = f64::from(b[0]) - f64::from(a[0]);
    let dy = f64::from(b[1]) - f64::from(a[1]);
    libm::sqrt(dx * dx + dy * dy)
}

fn place(layer: &Layer, ctx: &Ctx, sink: &mut Sink) {
    for f in &layer.features {
        let (kind, prio) = match str_tag(layer, f, "class").unwrap_or("") {
            "city" => (LabelKind::City, PRIO_PLACE_BIG),
            "town" => (LabelKind::Town, PRIO_PLACE_BIG),
            "village" => (LabelKind::Village, PRIO_PLACE_SMALL),
            "suburb" | "quarter" | "neighbourhood" => (LabelKind::Neighbourhood, PRIO_PLACE_SMALL),
            _ => continue,
        };
        let Some(text) = clean_nonempty(str_tag(layer, f, "name")) else {
            continue;
        };
        let rank = rank_tag(layer, f, 99);
        point_labels(ctx, f, sink, |g| {
            candidate(kind, prio, text.clone(), g, rank, f.id)
        });
    }
}

/// The label class of an OpenMapTiles POI (`class`, `subclass` tags).
pub fn poi_class(class: &str, subclass: &str) -> PoiClass {
    match (class, subclass) {
        ("pharmacy", _) => PoiClass::Pharmacy,
        ("grocery", "supermarket") | ("shop", "convenience") => PoiClass::Grocery,
        ("bakery", _) => PoiClass::Bakery,
        ("restaurant", _) | ("fast_food", _) => PoiClass::Restaurant,
        ("fuel", "fuel") => PoiClass::Fuel,
        ("parking", "parking") => PoiClass::Parking,
        _ => PoiClass::Other,
    }
}

fn poi(layer: &Layer, ctx: &Ctx, sink: &mut Sink) {
    for f in &layer.features {
        let class = poi_class(
            str_tag(layer, f, "class").unwrap_or(""),
            str_tag(layer, f, "subclass").unwrap_or(""),
        );
        let text = match clean(str_tag(layer, f, "name").unwrap_or("")) {
            Some(t) if !t.is_empty() => t,
            Some(_) if matches!(class, PoiClass::Fuel | PoiClass::Parking) => String::new(),
            _ => continue,
        };
        let prio = if class == PoiClass::Other {
            PRIO_POI_OTHER
        } else {
            PRIO_POI
        };
        let rank = rank_tag(layer, f, 99);
        point_labels(ctx, f, sink, |g| {
            candidate(LabelKind::Poi(class), prio, text.clone(), g, rank, f.id)
        });
    }
}

fn housenumber(layer: &Layer, ctx: &Ctx, sink: &mut Sink) {
    for f in &layer.features {
        let Some(text) = clean_nonempty(str_tag(layer, f, "housenumber")) else {
            continue;
        };
        point_labels(ctx, f, sink, |g| {
            candidate(
                LabelKind::HouseNumber,
                PRIO_HOUSE_NUMBER,
                text.clone(),
                g,
                0,
                None,
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mvt::{GeomType, decode, encode, encode_geometry};
    use alloc::string::ToString;
    use alloc::vec;

    const TILE: TileId = TileId {
        z: 14,
        x: 8000,
        y: 5600,
    };

    struct Feat {
        tags: Vec<(&'static str, Value)>,
        kind: GeomType,
        geom: Geometry,
        id: Option<u64>,
    }

    fn s(v: &str) -> Value {
        Value::String(v.to_string())
    }

    fn point(tags: Vec<(&'static str, Value)>, p: [i32; 2]) -> Feat {
        Feat {
            tags,
            kind: GeomType::Point,
            geom: Geometry::Points(vec![p]),
            id: None,
        }
    }

    fn line(tags: Vec<(&'static str, Value)>, pts: Vec<[i32; 2]>) -> Feat {
        Feat {
            tags,
            kind: GeomType::LineString,
            geom: Geometry::Lines(vec![pts]),
            id: None,
        }
    }

    fn layer(name: &str, feats: Vec<Feat>) -> Layer {
        let mut l = Layer {
            name: name.to_string(),
            extent: 4096,
            keys: Vec::new(),
            values: Vec::new(),
            features: Vec::new(),
        };
        for f in feats {
            let mut tags = Vec::new();
            for (k, v) in f.tags {
                let ki = match l.keys.iter().position(|x| x == k) {
                    Some(i) => i,
                    None => {
                        l.keys.push(k.to_string());
                        l.keys.len() - 1
                    }
                };
                l.values.push(v);
                tags.push(ki as u32);
                tags.push((l.values.len() - 1) as u32);
            }
            l.features.push(Feature {
                id: f.id,
                kind: f.kind,
                tags,
                geometry: encode_geometry(&f.geom),
            });
        }
        l
    }

    /// Round-trips through the encoder and decoder like a real tile.
    fn run(layers: Vec<Layer>) -> Vec<LabelCandidate> {
        let tile = decode(&encode(&Tile { layers })).unwrap();
        extract(&tile, TILE)
    }

    fn anchor_of(c: &LabelCandidate) -> f32 {
        match &c.geom {
            Geom::Line { anchor_m, .. } => *anchor_m,
            Geom::Point(_) => panic!("not a line"),
        }
    }

    fn named(class: &str, name: &str) -> Vec<(&'static str, Value)> {
        vec![("class", s(class)), ("name", s(name))]
    }

    #[test]
    fn streets_and_refs_from_transportation_name() {
        let mut tags = named("primary", "Avenue X");
        tags.push(("ref", s("N9")));
        let l = layer(
            "transportation_name",
            vec![
                line(tags, vec![[0, 2000], [4096, 2000]]),
                line(named("track", "Chemin"), vec![[0, 100], [4096, 100]]),
            ],
        );
        let out = run(vec![l]);
        let streets = out.iter().filter(|c| c.kind == LabelKind::Street).count();
        let refs = out.iter().filter(|c| c.kind == LabelKind::RoadRef).count();
        assert_eq!(streets, 8);
        assert_eq!(refs, 7);
        assert!(out.iter().all(|c| c.text != "Chemin"));
        assert!(out.iter().all(|c| c.priority == PRIO_ROAD_MAJOR));
    }

    #[test]
    fn line_anchors_are_spaced() {
        let l = layer(
            "transportation_name",
            vec![
                line(named("minor", "Long"), vec![[0, 10], [4096, 10]]),
                line(named("minor", "Short"), vec![[100, 50], [400, 50]]),
            ],
        );
        let out = run(vec![l]);
        let long: Vec<f32> = out
            .iter()
            .filter(|c| c.text == "Long")
            .map(anchor_of)
            .collect();
        assert_eq!(long.len(), 8);
        for (i, a) in long.iter().enumerate() {
            let want = (256.0 + 512.0 * i as f32) / 4096.0;
            assert!((a - want).abs() < 1e-6, "{a} vs {want}");
        }
        let short: Vec<f32> = out
            .iter()
            .filter(|c| c.text == "Short")
            .map(anchor_of)
            .collect();
        assert_eq!(short.len(), 1);
        assert!((short[0] - 150.0 / 4096.0).abs() < 1e-6);
    }

    #[test]
    fn road_ref_anchors_are_shifted() {
        let mut tags = named("motorway", "A71");
        tags.push(("ref", s("A71")));
        let l = layer(
            "transportation_name",
            vec![line(tags, vec![[0, 10], [4096, 10]])],
        );
        let out = run(vec![l]);
        let refs: Vec<f32> = out
            .iter()
            .filter(|c| c.kind == LabelKind::RoadRef)
            .map(anchor_of)
            .collect();
        assert_eq!(refs.len(), 7);
        for (i, a) in refs.iter().enumerate() {
            let want = 512.0 * (i + 1) as f32 / 4096.0;
            assert!((a - want).abs() < 1e-6, "{a} vs {want}");
        }
    }

    #[test]
    fn several_refs_read_as_one_label() {
        let refs_of = |raw: &str| -> Vec<String> {
            let mut tags = named("motorway", "");
            tags.retain(|t| t.0 != "name");
            tags.push(("ref", s(raw)));
            let l = layer(
                "transportation_name",
                vec![line(tags, vec![[0, 10], [4096, 10]])],
            );
            let mut texts: Vec<String> = run(vec![l])
                .into_iter()
                .filter(|c| c.kind == LabelKind::RoadRef)
                .map(|c| c.text)
                .collect();
            texts.dedup();
            texts
        };
        assert_eq!(refs_of("A 71;A 89"), ["A 71 / A 89"]);
        assert_eq!(
            refs_of(" A 71 ; ;A 89;N 89"),
            ["A 71 / A 89"],
            "two at most"
        );
        assert_eq!(refs_of("A 71;A 71"), ["A 71"], "duplicates once");
        assert_eq!(refs_of("A 71;"), ["A 71"]);
        assert!(refs_of(";;").is_empty());
        let long = "N".repeat(40);
        assert_eq!(
            refs_of(&alloc::format!("{long};{long}")),
            [long],
            "too long joined: the first only"
        );
    }

    #[test]
    fn anchors_outside_the_tile_are_dropped() {
        // A line running from the tile's buffer to its middle: the part
        // outside [0, extent) belongs to the neighbour.
        let l = layer(
            "transportation_name",
            vec![line(named("minor", "Rue"), vec![[-4096, 10], [2048, 10]])],
        );
        let out = run(vec![l]);
        assert!(!out.is_empty());
        for c in &out {
            if let Geom::Line {
                points,
                anchor_m,
                z,
            } = &c.geom
            {
                assert_eq!(*z, TILE.z);
                // The anchor is in the second half of the walk (x >= 0).
                assert!(*anchor_m >= 1.0 - 1e-6, "{anchor_m}");
                assert!(points.len() == 2);
            }
        }
        // A line wholly outside gives nothing; so does an outside point.
        let l = layer(
            "transportation_name",
            vec![line(named("minor", "Rue"), vec![[-300, 10], [-10, 10]])],
        );
        assert!(run(vec![l]).is_empty());
        let l = layer(
            "place",
            vec![
                point(named("city", "Out"), [-5, 10]),
                point(named("city", "Out"), [4096, 10]),
                point(named("city", "In"), [4095, 10]),
            ],
        );
        let out = run(vec![l]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "In");
    }

    #[test]
    fn line_geometry_is_shared_between_anchors() {
        let mut tags = named("primary", "Avenue X");
        tags.push(("ref", s("N9")));
        let l = layer(
            "transportation_name",
            vec![line(tags, vec![[0, 2000], [4096, 2000]])],
        );
        let out = run(vec![l]);
        let ptrs: Vec<*const WorldPoint> = out
            .iter()
            .map(|c| match &c.geom {
                Geom::Line { points, .. } => points.as_ptr(),
                Geom::Point(_) => panic!(),
            })
            .collect();
        assert!(out.len() > 2 && ptrs.iter().all(|p| *p == ptrs[0]));
    }

    #[test]
    fn long_lines_are_cut_into_pieces() {
        let pts: Vec<[i32; 2]> = (0..600).map(|i| [i * 6, 100 + (i % 2)]).collect();
        let l = layer(
            "transportation_name",
            vec![line(named("minor", "Wavy"), pts)],
        );
        let out = run(vec![l]);
        assert!(!out.is_empty());
        for c in &out {
            match &c.geom {
                Geom::Line { points, .. } => assert!(points.len() <= MAX_LINE_POINTS),
                Geom::Point(_) => panic!(),
            }
        }
    }

    #[test]
    fn places_by_class() {
        let mk = |class: &str| point(named(class, "P"), [100, 100]);
        let l = layer(
            "place",
            vec![
                mk("city"),
                mk("town"),
                mk("village"),
                mk("suburb"),
                mk("quarter"),
                mk("neighbourhood"),
                mk("hamlet"),
            ],
        );
        let out = run(vec![l]);
        assert_eq!(out.len(), 6);
        let kinds: Vec<LabelKind> = out.iter().map(|c| c.kind).collect();
        assert!(kinds.contains(&LabelKind::City));
        assert!(kinds.contains(&LabelKind::Town));
        assert!(kinds.contains(&LabelKind::Village));
        assert_eq!(
            kinds
                .iter()
                .filter(|k| **k == LabelKind::Neighbourhood)
                .count(),
            3
        );
        // Missing rank is 99.
        assert!(out.iter().all(|c| c.rank == 99));
    }

    #[test]
    fn place_labels_carry_their_feature_id() {
        let town = |id: Option<u64>| {
            let mut f = point(named("town", "Riom"), [100, 100]);
            f.id = id;
            run(vec![layer("place", vec![f])]).remove(0)
        };
        let (with, without) = (town(Some(71)), town(None));
        assert_eq!(with.feature_id, Some(71));
        assert_eq!(without.feature_id, None);
        assert_eq!(with.key, without.key, "places still match by name");
    }

    fn poi_feat(class: &str, sub: &str, name: &str) -> Feat {
        let mut tags = vec![("class", s(class)), ("subclass", s(sub))];
        if !name.is_empty() {
            tags.push(("name", s(name)));
        }
        let mut f = point(tags, [100, 100]);
        f.id = Some(7);
        f
    }

    #[test]
    fn poi_classes_map() {
        let cases = [
            ("pharmacy", "pharmacy", PoiClass::Pharmacy),
            ("grocery", "supermarket", PoiClass::Grocery),
            ("shop", "convenience", PoiClass::Grocery),
            ("bakery", "bakery", PoiClass::Bakery),
            ("restaurant", "restaurant", PoiClass::Restaurant),
            ("fast_food", "fast_food", PoiClass::Restaurant),
            ("fuel", "fuel", PoiClass::Fuel),
            ("parking", "parking", PoiClass::Parking),
            ("fuel", "charging_station", PoiClass::Other),
            ("museum", "museum", PoiClass::Other),
        ];
        for (class, sub, want) in cases {
            let out = run(vec![layer("poi", vec![poi_feat(class, sub, "Nom")])]);
            assert_eq!(out.len(), 1, "{class}");
            assert_eq!(out[0].kind, LabelKind::Poi(want), "{class}/{sub}");
            assert_eq!(out[0].feature_id, Some(7));
        }
        let out = run(vec![layer(
            "poi",
            vec![
                poi_feat("parking", "parking", ""),
                poi_feat("fuel", "fuel", ""),
                poi_feat("bakery", "bakery", ""),
            ],
        )]);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|c| c.text.is_empty()));
    }

    #[test]
    fn housenumbers() {
        let l = layer(
            "housenumber",
            vec![point(vec![("housenumber", s("12 bis"))], [5, 5])],
        );
        let out = run(vec![l]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, LabelKind::HouseNumber);
        assert_eq!(out[0].text, "12 bis");
    }

    #[test]
    fn local_name_only() {
        let mut tags = named("minor", "Rue X");
        tags.push(("name_en", s("X Street")));
        tags.push(("name:en", s("X Street")));
        let l = layer(
            "transportation_name",
            vec![line(tags, vec![[0, 10], [300, 10]])],
        );
        let out = run(vec![l]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "Rue X");
        // Only a foreign-language name: no label.
        let l = layer(
            "transportation_name",
            vec![line(
                vec![("class", s("minor")), ("name_en", s("X Street"))],
                vec![[0, 10], [300, 10]],
            )],
        );
        assert!(run(vec![l]).is_empty());
    }

    #[test]
    fn odd_text_is_safe() {
        let long = "a".repeat(65);
        let cases: [(&str, Option<&str>); 9] = [
            ("", None),
            ("\0", None),
            ("a\u{7}b", Some("ab")),
            (long.as_str(), None),
            ("🙂 漢字", Some("🙂 漢字")),
            ("Puy\u{200B}-de-D\u{00F4}me", Some("Puy-de-D\u{00F4}me")),
            ("\u{FEFF}Rue\u{00AD}\u{2060}", Some("Rue")),
            ("\u{202E}x\u{200F}", Some("x")),
            ("  padded \t", Some("padded")),
        ];
        for (raw, want) in cases {
            let l = layer("place", vec![point(named("city", raw), [10, 10])]);
            let out = run(vec![l]);
            match want {
                None => assert!(out.is_empty(), "{raw:?}"),
                Some(w) => {
                    assert_eq!(out.len(), 1, "{raw:?}");
                    assert_eq!(out[0].text, w);
                }
            }
        }
        // Exactly the limit stays.
        let at_limit = "b".repeat(64);
        let l = layer("place", vec![point(named("city", &at_limit), [10, 10])]);
        assert_eq!(run(vec![l]).len(), 1);
    }

    #[test]
    fn tile_candidates_are_capped() {
        let mut pois = Vec::new();
        for i in 0..3000 {
            let mut f = poi_feat("museum", "museum", "Musee");
            f.id = Some(i);
            pois.push(f);
        }
        let streets: Vec<Feat> = (0..100)
            .map(|i| line(named("minor", "Rue"), vec![[0, 10 + i], [300, 10 + i]]))
            .collect();
        let out = run(vec![
            layer("poi", pois),
            layer("transportation_name", streets),
        ]);
        assert!(out.len() <= MAX_TILE_CANDIDATES);
        assert_eq!(
            out.iter().filter(|c| c.kind == LabelKind::Street).count(),
            100
        );
        // Best first.
        assert!(out.windows(2).all(|w| w[0].priority <= w[1].priority));
    }

    #[test]
    fn keys_match_across_tiles() {
        let mk = |x: u32| {
            let l = layer(
                "transportation_name",
                vec![line(named("minor", "Rue Haute"), vec![[0, 10], [300, 10]])],
            );
            let tile = decode(&encode(&Tile { layers: vec![l] })).unwrap();
            extract(&tile, TileId { z: 14, x, y: 5600 })
        };
        let (a, b) = (mk(8000), mk(8001));
        assert_eq!(a[0].key, b[0].key);
        // The kind is part of the identity.
        assert_ne!(
            label_key(LabelKind::Street, "Rue Haute", None),
            label_key(LabelKind::City, "Rue Haute", None)
        );
    }

    #[test]
    fn pois_are_keyed_by_feature() {
        // Unnamed parkings share kind and text: the feature id tells them
        // apart, and the same feature keeps its key in another tile.
        let with_id = |id: u64| {
            let mut f = poi_feat("parking", "parking", "");
            f.id = Some(id);
            f
        };
        let out = run(vec![layer("poi", vec![with_id(1), with_id(2)])]);
        assert_eq!(out.len(), 2);
        assert_ne!(out[0].key, out[1].key);
        let other = {
            let l = layer("poi", vec![with_id(1)]);
            let tile = decode(&encode(&Tile { layers: vec![l] })).unwrap();
            extract(&tile, TileId { z: 15, x: 1, y: 1 })
        };
        assert_eq!(other[0].key, out[0].key);
        // Streets stay keyed by name, so their anchors match across tiles.
        assert_eq!(
            label_key(LabelKind::Street, "Rue Haute", Some(1)),
            label_key(LabelKind::Street, "Rue Haute", Some(2))
        );
    }

    #[test]
    fn debug_hides_geometry() {
        let l = layer("place", vec![point(named("city", "P"), [100, 100])]);
        let out = run(vec![l]);
        assert!(alloc::format!("{:?}", out[0]).contains("<hidden>"));
    }

    /// Writes the committed fuzz seed. Run with `BRUMIE_WRITE_FUZZ_SEEDS=1` and
    /// `--ignored`.
    #[test]
    #[ignore]
    fn write_label_fuzz_seed() {
        extern crate std;
        if std::env::var_os("BRUMIE_WRITE_FUZZ_SEEDS").is_none() {
            return;
        }
        let mut road = named("primary", "Avenue de la Gare");
        road.push(("ref", s("N9")));
        let tile = Tile {
            layers: vec![
                layer(
                    "place",
                    vec![point(named("city", "Clermont"), [2000, 2000])],
                ),
                layer("poi", vec![poi_feat("pharmacy", "pharmacy", "Pharmacie")]),
                layer(
                    "transportation_name",
                    vec![line(road, vec![[0, 1000], [2000, 1200], [4096, 1000]])],
                ),
                layer(
                    "housenumber",
                    vec![point(vec![("housenumber", s("12"))], [50, 50])],
                ),
            ],
        };
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds/mvt");
        std::fs::write(dir.join("labels.mvt"), encode(&tile)).unwrap();
    }
}
