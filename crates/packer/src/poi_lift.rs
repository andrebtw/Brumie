// SPDX-License-Identifier: GPL-3.0-or-later
//! Lifts the best POIs of the z14 tiles into the z13 and z12 tiles.
//!
//! OpenMapTiles puts shops, restaurants and the like in z14 tiles only, so
//! the map showed none below z14 and all of them at once from z14. Here each
//! z13 tile gets, per cell of a [`GRID`] × [`GRID`] grid, the best named POI
//! of its four z14 children (the everyday classes first, then the child's
//! rank); each z12 tile gets the same from its four z13 tiles' picks. Lifted
//! POIs keep their feature id and tags, with `rank` 1: the app shows rank-1
//! POIs from the zoom of the tile that holds them on.
//!
//! Running it again adds nothing (ids already in a tile's `poi` layer are
//! skipped). Prints counts only, never names or positions.

use std::collections::{BTreeMap, BTreeSet};

use brumie_core::geo::{LonLat, TileId, project, tile_containing};
use brumie_core::labels::{PoiClass, poi_class};
use brumie_core::mvt::{
    self, Feature, GeomType, Geometry, Layer, Tile, Value, decode_geometry, encode_geometry,
};
use brumie_core::pmtiles::{PmMeta, PmTiles, write_pmtiles_with};

/// The zoom whose tiles hold all the POIs.
pub const SOURCE_ZOOM: u8 = 14;
/// Cells per tile side: one lifted POI per cell at most.
pub const GRID: u32 = 6;
/// Child POIs ranked worse than this in their own cell are not lifted.
const MAX_SOURCE_RANK: u64 = 3;
const LAYER: &str = "poi";
const NEW_LAYER_EXTENT: u32 = 4096;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LiftStats {
    /// Tiles that got POIs, at z13 and z12.
    pub tiles: [usize; 2],
    /// POIs added, at z13 and z12.
    pub pois: [usize; 2],
}

/// A POI to lift: its tags, its world position and how good it is.
#[derive(Clone, Debug)]
struct Pick {
    id: u64,
    tags: Vec<(String, Value)>,
    /// World coordinates in [0, 1).
    at: [f64; 2],
    /// Smaller is better: class weight, source rank, then input order.
    score: (u8, u64, usize),
}

/// Everyday classes first, in the order a driver looks for them.
fn class_weight(c: PoiClass) -> u8 {
    match c {
        PoiClass::Fuel => 0,
        PoiClass::Grocery => 1,
        PoiClass::Pharmacy => 2,
        PoiClass::Restaurant => 3,
        PoiClass::Bakery => 4,
        PoiClass::Parking => 5,
        PoiClass::Other => 6,
    }
}

fn str_tag<'a>(layer: &'a Layer, f: &Feature, key: &str) -> Option<&'a str> {
    match layer.tag(f, key)? {
        Value::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn int_tag(layer: &Layer, f: &Feature, key: &str) -> Option<u64> {
    match layer.tag(f, key)? {
        Value::Int(i) => u64::try_from(*i).ok(),
        Value::Uint(u) => Some(*u),
        _ => None,
    }
}

/// The liftable POIs of a z14 tile: named points with an id and a source
/// rank of at most [`MAX_SOURCE_RANK`].
fn source_picks(tile: &Tile, id: TileId, order: &mut usize) -> Vec<Pick> {
    let mut out = Vec::new();
    let n = f64::from(1u32 << id.z);
    for layer in tile
        .layers
        .iter()
        .filter(|l| l.name == LAYER && l.extent > 0)
    {
        let extent = f64::from(layer.extent);
        for f in &layer.features {
            *order += 1;
            let Some(fid) = f.id else { continue };
            if f.kind != GeomType::Point {
                continue;
            }
            if str_tag(layer, f, "name").is_none_or(|s| s.trim().is_empty()) {
                continue;
            }
            let Some(rank) = int_tag(layer, f, "rank").filter(|r| *r <= MAX_SOURCE_RANK) else {
                continue;
            };
            let Ok(Geometry::Points(p)) = decode_geometry(f.kind, &f.geometry) else {
                continue;
            };
            let Some(&[px, py]) = p.first() else { continue };
            let (fx, fy) = (f64::from(px) / extent, f64::from(py) / extent);
            // Points in the tile's buffer belong to the neighbour.
            if !(0.0..1.0).contains(&fx) || !(0.0..1.0).contains(&fy) {
                continue;
            }
            let class = poi_class(
                str_tag(layer, f, "class").unwrap_or(""),
                str_tag(layer, f, "subclass").unwrap_or(""),
            );
            let tags = f
                .tags
                .as_chunks::<2>()
                .0
                .iter()
                .filter_map(|kv| {
                    let k = layer.keys.get(kv[0] as usize)?;
                    let v = layer.values.get(kv[1] as usize)?;
                    Some((k.clone(), v.clone()))
                })
                .collect();
            out.push(Pick {
                id: fid,
                tags,
                at: [(f64::from(id.x) + fx) / n, (f64::from(id.y) + fy) / n],
                score: (class_weight(class), rank, *order),
            });
        }
    }
    out
}

/// The best pick per grid cell of `parent`, best first.
fn thin(parent: TileId, picks: impl IntoIterator<Item = Pick>) -> Vec<Pick> {
    let n = f64::from(1u32 << parent.z);
    let mut cells: BTreeMap<(u32, u32), Pick> = BTreeMap::new();
    for p in picks {
        let fx = p.at[0] * n - f64::from(parent.x);
        let fy = p.at[1] * n - f64::from(parent.y);
        if !(0.0..1.0).contains(&fx) || !(0.0..1.0).contains(&fy) {
            continue;
        }
        let cell = (
            ((fx * f64::from(GRID)) as u32).min(GRID - 1),
            ((fy * f64::from(GRID)) as u32).min(GRID - 1),
        );
        match cells.get(&cell) {
            Some(best) if best.score <= p.score => {}
            _ => {
                cells.insert(cell, p);
            }
        }
    }
    let mut out: Vec<Pick> = cells.into_values().collect();
    out.sort_by_key(|p| p.score);
    out
}

fn index_of<T: PartialEq + Clone>(table: &mut Vec<T>, v: &T) -> u32 {
    match table.iter().position(|x| x == v) {
        Some(i) => i as u32,
        None => {
            table.push(v.clone());
            (table.len() - 1) as u32
        }
    }
}

/// Adds `picks` to `tile`'s `poi` layer (made if missing), skipping ids
/// already there, with `rank` set to 1. Returns how many were added.
fn add_picks(tile: &mut Tile, id: TileId, picks: &[Pick]) -> usize {
    let at = match tile.layers.iter().position(|l| l.name == LAYER) {
        Some(i) => i,
        None => {
            tile.layers.push(Layer {
                name: LAYER.into(),
                extent: NEW_LAYER_EXTENT,
                keys: Vec::new(),
                values: Vec::new(),
                features: Vec::new(),
            });
            tile.layers.len() - 1
        }
    };
    let layer = &mut tile.layers[at];
    let present: BTreeSet<u64> = layer.features.iter().filter_map(|f| f.id).collect();
    let n = f64::from(1u32 << id.z);
    let extent = f64::from(layer.extent);
    let mut added = 0;
    for p in picks.iter().filter(|p| !present.contains(&p.id)) {
        let x = ((p.at[0] * n - f64::from(id.x)) * extent).floor() as i32;
        let y = ((p.at[1] * n - f64::from(id.y)) * extent).floor() as i32;
        let mut tags = Vec::with_capacity(2 * p.tags.len());
        let mut ranked = false;
        for (k, v) in &p.tags {
            let v = if k == "rank" {
                ranked = true;
                Value::Uint(1)
            } else {
                v.clone()
            };
            tags.push(index_of(&mut layer.keys, k));
            tags.push(index_of(&mut layer.values, &v));
        }
        if !ranked {
            tags.push(index_of(&mut layer.keys, &"rank".to_string()));
            tags.push(index_of(&mut layer.values, &Value::Uint(1)));
        }
        layer.features.push(Feature {
            id: Some(p.id),
            kind: GeomType::Point,
            tags,
            geometry: encode_geometry(&Geometry::Points(vec![[x, y]])),
        });
        added += 1;
    }
    added
}

/// Tiles by (z, x, y), decompressed.
type Tiles = BTreeMap<(u8, u32, u32), Vec<u8>>;

fn key(t: TileId) -> (u8, u32, u32) {
    (t.z, t.x, t.y)
}

/// Every tile of `pm` within its bounds, decompressed.
fn all_tiles(pm: &PmTiles) -> Result<Tiles, String> {
    let h = pm.header();
    let (min, max) = h.bounds;
    let nw = project(LonLat {
        lon: min.lon,
        lat: max.lat,
    });
    let se = project(LonLat {
        lon: max.lon,
        lat: min.lat,
    });
    let mut out = BTreeMap::new();
    for z in h.min_zoom..=h.max_zoom.min(31) {
        let a = tile_containing(nw, z);
        let b = tile_containing(se, z);
        for x in a.x..=b.x {
            for y in a.y..=b.y {
                let t = TileId { z, x, y };
                if let Some(bytes) = pm.tile(t).map_err(|e| format!("cannot read a tile: {e}"))? {
                    out.insert(key(t), bytes);
                }
            }
        }
    }
    Ok(out)
}

/// The map tiles of `pm` with the best z14 POIs lifted into z13 and z12,
/// written as a new PMTiles archive (same header fields, metadata and tile
/// compression). `None` when the archive has no z14 tiles to lift from.
/// Tiles that fail to decode are left as they are.
pub fn lift_pois(pm: &PmTiles) -> Result<Option<(Vec<u8>, LiftStats)>, String> {
    let h = pm.header();
    if h.max_zoom < SOURCE_ZOOM || h.min_zoom > SOURCE_ZOOM - 2 {
        return Ok(None);
    }
    let mut tiles = all_tiles(pm)?;
    let mut stats = LiftStats::default();
    let mut order = 0usize;
    // z13 picks from the z14 children, kept for z12.
    let mut picks13: BTreeMap<(u8, u32, u32), Vec<Pick>> = BTreeMap::new();
    let parents13: Vec<_> = tiles
        .keys()
        .filter(|k| k.0 == SOURCE_ZOOM - 1)
        .copied()
        .collect();
    for (z, x, y) in parents13 {
        let parent = TileId { z, x, y };
        let mut found = Vec::new();
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let c = TileId {
                z: z + 1,
                x: 2 * x + dx,
                y: 2 * y + dy,
            };
            let Some(bytes) = tiles.get(&key(c)) else {
                continue;
            };
            if let Ok(tile) = mvt::decode(bytes) {
                found.extend(source_picks(&tile, c, &mut order));
            }
        }
        let picked = thin(parent, found);
        if picked.is_empty() {
            continue;
        }
        if let Some(n) = merge(&mut tiles, parent, &picked).filter(|n| *n > 0) {
            stats.tiles[0] += 1;
            stats.pois[0] += n;
        }
        picks13.insert(key(parent), picked);
    }
    let parents12: Vec<_> = tiles
        .keys()
        .filter(|k| k.0 == SOURCE_ZOOM - 2)
        .copied()
        .collect();
    for (z, x, y) in parents12 {
        let parent = TileId { z, x, y };
        let mut found = Vec::new();
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            if let Some(p) = picks13.get(&(z + 1, 2 * x + dx, 2 * y + dy)) {
                found.extend(p.iter().cloned());
            }
        }
        let picked = thin(parent, found);
        if let Some(n) = merge(&mut tiles, parent, &picked).filter(|n| *n > 0) {
            stats.tiles[1] += 1;
            stats.pois[1] += n;
        }
    }

    let meta = PmMeta {
        min_zoom: h.min_zoom,
        max_zoom: h.max_zoom,
        bounds: h.bounds,
        center: h.center,
        center_zoom: h.center_zoom,
        metadata: pm
            .metadata()
            .map_err(|e| format!("cannot read metadata: {e}"))?,
    };
    let list: Vec<(TileId, Vec<u8>)> = tiles
        .into_iter()
        .map(|((z, x, y), b)| (TileId { z, x, y }, b))
        .collect();
    Ok(Some((
        write_pmtiles_with(&list, h.tile_compression, &meta),
        stats,
    )))
}

/// Adds `picks` to the stored tile `id`; `None` when it fails to decode.
fn merge(tiles: &mut Tiles, id: TileId, picks: &[Pick]) -> Option<usize> {
    let bytes = tiles.get_mut(&key(id))?;
    let mut tile = mvt::decode(bytes).ok()?;
    let n = add_picks(&mut tile, id, picks);
    if n > 0 {
        *bytes = mvt::encode(&tile);
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::geo::{WorldPoint, unproject};
    use brumie_core::pmtiles::Compression;

    const Z14: (u32, u32) = (8300, 5800);

    fn tid(z: u8, x: u32, y: u32) -> TileId {
        TileId { z, x, y }
    }

    struct Poi {
        id: u64,
        at: [i32; 2],
        class: &'static str,
        subclass: &'static str,
        name: &'static str,
        rank: Option<i64>,
    }

    fn poi(id: u64, at: [i32; 2], class: &'static str, name: &'static str, rank: i64) -> Poi {
        Poi {
            id,
            at,
            class,
            subclass: class,
            name,
            rank: Some(rank),
        }
    }

    fn poi_tile(pois: &[Poi]) -> Vec<u8> {
        let mut l = Layer {
            name: LAYER.into(),
            extent: 4096,
            keys: Vec::new(),
            values: Vec::new(),
            features: Vec::new(),
        };
        for p in pois {
            let mut tags = Vec::new();
            let mut kv = vec![
                ("class", Value::String(p.class.into())),
                ("subclass", Value::String(p.subclass.into())),
                ("name", Value::String(p.name.into())),
            ];
            if let Some(r) = p.rank {
                kv.push(("rank", Value::Int(r)));
            }
            for (k, v) in kv {
                tags.push(index_of(&mut l.keys, &k.to_string()));
                tags.push(index_of(&mut l.values, &v));
            }
            l.features.push(Feature {
                id: Some(p.id),
                kind: GeomType::Point,
                tags,
                geometry: encode_geometry(&Geometry::Points(vec![p.at])),
            });
        }
        mvt::encode(&Tile { layers: vec![l] })
    }

    /// A tile with only a `water` layer (no `poi` layer).
    fn plain_tile() -> Vec<u8> {
        mvt::encode(&Tile {
            layers: vec![Layer {
                name: "water".into(),
                extent: 4096,
                keys: Vec::new(),
                values: Vec::new(),
                features: Vec::new(),
            }],
        })
    }

    fn meta() -> PmMeta {
        let (x, y) = Z14;
        let corner = |x: u32, y: u32| {
            unproject(WorldPoint {
                x: f64::from(x) / 16384.0,
                y: f64::from(y) / 16384.0,
            })
        };
        let (nw, se) = (corner(x, y), corner(x + 2, y + 2));
        PmMeta {
            min_zoom: 12,
            max_zoom: 14,
            bounds: (
                LonLat {
                    lon: nw.lon + 1e-6,
                    lat: se.lat + 1e-6,
                },
                LonLat {
                    lon: se.lon - 1e-6,
                    lat: nw.lat - 1e-6,
                },
            ),
            center: LonLat {
                lon: nw.lon,
                lat: nw.lat,
            },
            center_zoom: 13,
            metadata: b"{\"name\":\"test\"}".to_vec(),
        }
    }

    /// z14 children of one z13 tile (the top-left child holds the POIs
    /// under test), their z13 parent and z12 grandparent.
    fn archive() -> Vec<u8> {
        let (x, y) = Z14;
        let cell = 4096 / 3; // a z13 cell is a third of a z14 tile
        let tiles = vec![
            (
                tid(14, x, y),
                poi_tile(&[
                    // Same z13 cell: fuel beats a better-ranked restaurant.
                    poi(1, [100, 100], "restaurant", "Chez A", 1),
                    poi(2, [200, 150], "fuel", "Total", 2),
                    // Another cell: unnamed, then a rank too low, then a bakery.
                    poi(3, [cell + 100, 100], "restaurant", "", 1),
                    poi(4, [cell + 120, 120], "restaurant", "Chez B", 7),
                    poi(5, [cell + 140, 140], "bakery", "Boulangerie", 3),
                    // No rank: not lifted.
                    Poi {
                        rank: None,
                        ..poi(6, [100, 2 * cell + 100], "pharmacy", "Pharmacie", 1)
                    },
                ]),
            ),
            (
                tid(14, x + 1, y + 1),
                poi_tile(&[poi(7, [2048, 2048], "grocery", "Épicerie", 1)]),
            ),
            (tid(14, x + 1, y), plain_tile()),
            (tid(14, x, y + 1), plain_tile()),
            (tid(13, x / 2, y / 2), plain_tile()),
            (tid(12, x / 4, y / 4), plain_tile()),
        ];
        write_pmtiles_with(&tiles, Compression::Gzip, &meta())
    }

    /// (id, position, rank) of the `poi` features of tile `t`.
    fn pois_of(pm: &PmTiles, t: TileId) -> Vec<(u64, [i32; 2], Option<u64>)> {
        let tile = mvt::decode(&pm.tile(t).unwrap().unwrap()).unwrap();
        let Some(l) = tile.layers.iter().find(|l| l.name == LAYER) else {
            return Vec::new();
        };
        let mut out: Vec<_> = l
            .features
            .iter()
            .map(|f| {
                let Ok(Geometry::Points(p)) = decode_geometry(f.kind, &f.geometry) else {
                    panic!("not a point");
                };
                (f.id.unwrap(), p[0], int_tag(l, f, "rank"))
            })
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn lifts_the_best_named_poi_per_cell() {
        let src = archive();
        let pm = PmTiles::open(&src).unwrap();
        let (out, stats) = lift_pois(&pm).unwrap().unwrap();
        let pm = PmTiles::open(&out).unwrap();
        let (x, y) = Z14;
        // z13: fuel (not the restaurant), the bakery, the grocery; at half
        // the child's coordinates (plus 2048 for the bottom-right child).
        assert_eq!(
            pois_of(&pm, tid(13, x / 2, y / 2)),
            vec![
                (2, [100, 75], Some(1)),
                (5, [(4096 / 3 + 140) / 2, 70], Some(1)),
                (7, [3072, 3072], Some(1)),
            ]
        );
        // z12: a z12 cell holds two z13 cells; fuel and bakery share one.
        assert_eq!(
            pois_of(&pm, tid(12, x / 4, y / 4)),
            vec![(2, [50, 37], Some(1)), (7, [1536, 1536], Some(1))]
        );
        assert_eq!(
            stats,
            LiftStats {
                tiles: [1, 1],
                pois: [3, 2]
            }
        );
        // The z14 tiles are untouched; header and metadata are kept.
        assert_eq!(
            pm.tile(tid(14, x, y)).unwrap(),
            PmTiles::open(&src).unwrap().tile(tid(14, x, y)).unwrap()
        );
        let h = pm.header();
        assert_eq!((h.min_zoom, h.max_zoom, h.center_zoom), (12, 14, 13));
        assert_eq!(pm.metadata().unwrap(), meta().metadata);
        assert_eq!(h.tile_compression, Compression::Gzip);
    }

    #[test]
    fn lifting_twice_adds_nothing() {
        let src = archive();
        let (once, _) = lift_pois(&PmTiles::open(&src).unwrap()).unwrap().unwrap();
        let (twice, stats) = lift_pois(&PmTiles::open(&once).unwrap()).unwrap().unwrap();
        assert_eq!(stats.pois, [0, 0]);
        let (a, b) = (
            PmTiles::open(&once).unwrap(),
            PmTiles::open(&twice).unwrap(),
        );
        let (x, y) = Z14;
        for t in [tid(13, x / 2, y / 2), tid(12, x / 4, y / 4)] {
            assert_eq!(pois_of(&a, t), pois_of(&b, t));
        }
    }

    #[test]
    fn nothing_to_lift_without_z14() {
        let tiles = vec![(tid(13, 4150, 2900), plain_tile())];
        let m = PmMeta {
            max_zoom: 13,
            ..meta()
        };
        let file = write_pmtiles_with(&tiles, Compression::Gzip, &m);
        assert!(lift_pois(&PmTiles::open(&file).unwrap()).unwrap().is_none());
    }
}
