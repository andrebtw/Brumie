// SPDX-License-Identifier: GPL-3.0-or-later
//! Mapbox Vector Tile (MVT 2.1) decoder. Input is untrusted: nothing here panics.
//!
//! Hard limits: [`MAX_LAYERS`], [`MAX_FEATURES_PER_LAYER`], and
//! [`MAX_COORDS_PER_TILE`]. The last bounds the total number of geometry
//! words across a whole tile in [`decode`], and the number of decoded points
//! in each [`decode_geometry`] call.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

mod pbf;
use pbf::{Reader, WIRE_FIXED32, WIRE_FIXED64, WIRE_LEN, WIRE_VARINT, zigzag32, zigzag64};

#[cfg(any(test, feature = "test-util"))]
mod encode;
#[cfg(any(test, feature = "test-util"))]
pub use encode::{encode, encode_geometry};

pub const MAX_LAYERS: usize = 64;
pub const MAX_FEATURES_PER_LAYER: usize = 200_000;
pub const MAX_COORDS_PER_TILE: usize = 2_000_000;

/// Layer extent used when the tile does not give one (MVT spec default).
const DEFAULT_EXTENT: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MvtError {
    Truncated,
    BadWireType,
    BadVarint,
    BadUtf8,
    BadCommand,
    BadTagIndex,
    TooLarge,
}

impl fmt::Display for MvtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MvtError::Truncated => "truncated tile",
            MvtError::BadWireType => "unsupported protobuf wire type",
            MvtError::BadVarint => "malformed varint",
            MvtError::BadUtf8 => "invalid utf-8 string",
            MvtError::BadCommand => "invalid geometry command",
            MvtError::BadTagIndex => "tag index out of range",
            MvtError::TooLarge => "tile exceeds size limits",
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub layers: Vec<Layer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub name: String,
    pub extent: u32,
    pub keys: Vec<String>,
    pub values: Vec<Value>,
    pub features: Vec<Feature>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Feature {
    pub id: Option<u64>,
    pub kind: GeomType,
    /// Pairs of (key index, value index); validated by [`decode`].
    pub tags: Vec<u32>,
    /// Raw MVT command integers; decode with [`decode_geometry`].
    pub geometry: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeomType {
    Unknown,
    Point,
    LineString,
    Polygon,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    String(String),
    Float(f32),
    Double(f64),
    Int(i64),
    Uint(u64),
    Bool(bool),
}

/// Decoded geometry in tile coordinates (y down).
#[derive(Debug, Clone, PartialEq)]
pub enum Geometry {
    Points(Vec<[i32; 2]>),
    Lines(Vec<Vec<[i32; 2]>>),
    Polygons(Vec<Polygon>),
}

/// Rings are returned open: the closing point equal to the first is not repeated.
#[derive(Debug, Clone, PartialEq)]
pub struct Polygon {
    pub exterior: Vec<[i32; 2]>,
    pub holes: Vec<Vec<[i32; 2]>>,
}

impl Layer {
    /// Looks up the value of tag `key` on feature `f`. Indices are validated
    /// at decode time; for hand-built layers out-of-range indices give `None`.
    pub fn tag(&self, f: &Feature, key: &str) -> Option<&Value> {
        f.tags.as_chunks::<2>().0.iter().find_map(|kv| {
            let k = self.keys.get(kv[0] as usize)?;
            if k == key {
                self.values.get(kv[1] as usize)
            } else {
                None
            }
        })
    }
}

fn utf8(b: &[u8]) -> Result<String, MvtError> {
    core::str::from_utf8(b)
        .map(String::from)
        .map_err(|_| MvtError::BadUtf8)
}

/// Decodes a tile. Fails with `TooLarge` past the limits above; the geometry
/// word total is counted over the whole tile.
pub fn decode(bytes: &[u8]) -> Result<Tile, MvtError> {
    let mut r = Reader::new(bytes);
    let mut layers = Vec::new();
    let mut geom_words = 0usize;
    while !r.is_empty() {
        let (field, wire) = r.key()?;
        if field == 3 {
            if wire != WIRE_LEN {
                return Err(MvtError::BadWireType);
            }
            if layers.len() >= MAX_LAYERS {
                return Err(MvtError::TooLarge);
            }
            layers.push(decode_layer(r.len_delimited()?, &mut geom_words)?);
        } else {
            r.skip(wire)?;
        }
    }
    Ok(Tile { layers })
}

fn decode_layer(bytes: &[u8], geom_words: &mut usize) -> Result<Layer, MvtError> {
    let mut r = Reader::new(bytes);
    let mut layer = Layer {
        name: String::new(),
        extent: DEFAULT_EXTENT,
        keys: Vec::new(),
        values: Vec::new(),
        features: Vec::new(),
    };
    while !r.is_empty() {
        let (field, wire) = r.key()?;
        match (field, wire) {
            (1, WIRE_LEN) => layer.name = utf8(r.len_delimited()?)?,
            (2, WIRE_LEN) => {
                if layer.features.len() >= MAX_FEATURES_PER_LAYER {
                    return Err(MvtError::TooLarge);
                }
                let f = decode_feature(r.len_delimited()?, geom_words)?;
                layer.features.push(f);
            }
            (3, WIRE_LEN) => layer.keys.push(utf8(r.len_delimited()?)?),
            (4, WIRE_LEN) => layer.values.push(decode_value(r.len_delimited()?)?),
            (5, WIRE_VARINT) => {
                layer.extent = u32::try_from(r.varint()?).map_err(|_| MvtError::BadVarint)?
            }
            // version (15) is read and ignored.
            (1..=5, _) => return Err(MvtError::BadWireType),
            _ => r.skip(wire)?,
        }
    }
    // Keys and values may follow features in the stream, so validate now.
    for f in &layer.features {
        if f.tags.len() % 2 != 0 {
            return Err(MvtError::BadTagIndex);
        }
        for kv in f.tags.as_chunks::<2>().0.iter() {
            if kv[0] as usize >= layer.keys.len() || kv[1] as usize >= layer.values.len() {
                return Err(MvtError::BadTagIndex);
            }
        }
    }
    Ok(layer)
}

/// An empty Value message decodes as an empty string.
fn decode_value(bytes: &[u8]) -> Result<Value, MvtError> {
    let mut r = Reader::new(bytes);
    let mut out = Value::String(String::new());
    while !r.is_empty() {
        let (field, wire) = r.key()?;
        out = match (field, wire) {
            (1, WIRE_LEN) => Value::String(utf8(r.len_delimited()?)?),
            (2, WIRE_FIXED32) => Value::Float(f32::from_le_bytes(r.fixed32()?)),
            (3, WIRE_FIXED64) => Value::Double(f64::from_le_bytes(r.fixed64()?)),
            (4, WIRE_VARINT) => Value::Int(r.varint()? as i64),
            (5, WIRE_VARINT) => Value::Uint(r.varint()?),
            (6, WIRE_VARINT) => Value::Int(zigzag64(r.varint()?)),
            (7, WIRE_VARINT) => Value::Bool(r.varint()? != 0),
            (1..=7, _) => return Err(MvtError::BadWireType),
            _ => {
                r.skip(wire)?;
                continue;
            }
        };
    }
    Ok(out)
}

/// Reads a repeated uint32 field, packed (wire 2) or unpacked (wire 0).
fn read_u32s(r: &mut Reader<'_>, wire: u8, out: &mut Vec<u32>) -> Result<(), MvtError> {
    match wire {
        WIRE_VARINT => out.push(u32::try_from(r.varint()?).map_err(|_| MvtError::BadVarint)?),
        WIRE_LEN => {
            let mut p = Reader::new(r.len_delimited()?);
            while !p.is_empty() {
                out.push(u32::try_from(p.varint()?).map_err(|_| MvtError::BadVarint)?);
            }
        }
        _ => return Err(MvtError::BadWireType),
    }
    Ok(())
}

fn decode_feature(bytes: &[u8], geom_words: &mut usize) -> Result<Feature, MvtError> {
    let mut r = Reader::new(bytes);
    let mut f = Feature {
        id: None,
        kind: GeomType::Unknown,
        tags: Vec::new(),
        geometry: Vec::new(),
    };
    while !r.is_empty() {
        let (field, wire) = r.key()?;
        match (field, wire) {
            (1, WIRE_VARINT) => f.id = Some(r.varint()?),
            (2, _) => read_u32s(&mut r, wire, &mut f.tags)?,
            (3, WIRE_VARINT) => {
                f.kind = match r.varint()? {
                    1 => GeomType::Point,
                    2 => GeomType::LineString,
                    3 => GeomType::Polygon,
                    _ => GeomType::Unknown,
                }
            }
            (4, _) => {
                read_u32s(&mut r, wire, &mut f.geometry)?;
                if f.geometry.len() > MAX_COORDS_PER_TILE {
                    return Err(MvtError::TooLarge);
                }
            }
            (1 | 3, _) => return Err(MvtError::BadWireType),
            _ => r.skip(wire)?,
        }
    }
    *geom_words = geom_words.saturating_add(f.geometry.len());
    if *geom_words > MAX_COORDS_PER_TILE {
        return Err(MvtError::TooLarge);
    }
    Ok(f)
}

const MOVE_TO: u32 = 1;
const LINE_TO: u32 = 2;
const CLOSE_PATH: u32 = 7;

struct Cursor {
    x: i32,
    y: i32,
}

impl Cursor {
    /// Applies a zigzag delta pair. An i32 overflow is `BadCommand`.
    fn step(&mut self, dx: u32, dy: u32) -> Result<[i32; 2], MvtError> {
        self.x = self
            .x
            .checked_add(zigzag32(dx))
            .ok_or(MvtError::BadCommand)?;
        self.y = self
            .y
            .checked_add(zigzag32(dy))
            .ok_or(MvtError::BadCommand)?;
        Ok([self.x, self.y])
    }
}

/// Twice the signed shoelace area; positive means exterior (y-down coords).
fn area2(ring: &[[i32; 2]]) -> i128 {
    let mut sum = 0i128;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        sum += i128::from(a[0]) * i128::from(b[1]) - i128::from(b[0]) * i128::from(a[1]);
    }
    sum
}

/// Decodes command integers into geometry. Total decoded points per call are
/// capped at `MAX_COORDS_PER_TILE`. Lines with < 2 points and rings with < 3
/// points or zero area are dropped silently; a hole with no preceding
/// exterior is dropped. `Unknown` kind is `BadCommand`.
pub fn decode_geometry(kind: GeomType, cmds: &[u32]) -> Result<Geometry, MvtError> {
    let mut cur = Cursor { x: 0, y: 0 };
    let mut total = 0usize;
    let mut points: Vec<[i32; 2]> = Vec::new();
    let mut lines: Vec<Vec<[i32; 2]>> = Vec::new();
    let mut polys: Vec<Polygon> = Vec::new();
    let mut path: Vec<[i32; 2]> = Vec::new();
    let mut last_exterior_kept = false;
    let mut open = false; // a MoveTo started `path` and it is not yet flushed

    if kind == GeomType::Unknown {
        return Err(MvtError::BadCommand);
    }
    let mut i = 0usize;
    while i < cmds.len() {
        let cmd = cmds[i];
        i += 1;
        let (id, count) = (cmd & 7, (cmd >> 3) as usize);
        match id {
            MOVE_TO | LINE_TO => {
                if count == 0 {
                    return Err(MvtError::BadCommand);
                }
                let need = count.checked_mul(2).ok_or(MvtError::BadCommand)?;
                let end = i.checked_add(need).ok_or(MvtError::BadCommand)?;
                let params = cmds.get(i..end).ok_or(MvtError::BadCommand)?;
                i = end;
                total = total.saturating_add(count);
                if total > MAX_COORDS_PER_TILE {
                    return Err(MvtError::TooLarge);
                }
                if kind == GeomType::Point {
                    if id != MOVE_TO {
                        return Err(MvtError::BadCommand);
                    }
                    for p in params.as_chunks::<2>().0.iter() {
                        points.push(cur.step(p[0], p[1])?);
                    }
                } else if id == MOVE_TO {
                    if count != 1 {
                        return Err(MvtError::BadCommand);
                    }
                    if open {
                        // A line ends at the next MoveTo; an unclosed ring is invalid.
                        if kind == GeomType::Polygon {
                            return Err(MvtError::BadCommand);
                        }
                        flush_line(&mut path, &mut lines);
                    }
                    path.clear();
                    path.push(cur.step(params[0], params[1])?);
                    open = true;
                } else {
                    if !open {
                        return Err(MvtError::BadCommand);
                    }
                    for p in params.as_chunks::<2>().0.iter() {
                        path.push(cur.step(p[0], p[1])?);
                    }
                }
            }
            CLOSE_PATH => {
                if kind != GeomType::Polygon || count != 1 || !open {
                    return Err(MvtError::BadCommand);
                }
                open = false;
                if path.len() > 1 && path.first() == path.last() {
                    path.pop();
                }
                let ring = core::mem::take(&mut path);
                if ring.len() < 3 {
                    last_exterior_kept = false;
                    continue;
                }
                let a = area2(&ring);
                if a > 0 {
                    last_exterior_kept = true;
                    polys.push(Polygon {
                        exterior: ring,
                        holes: Vec::new(),
                    });
                } else if a < 0 {
                    // Holes of a dropped exterior are dropped too.
                    if last_exterior_kept && let Some(p) = polys.last_mut() {
                        p.holes.push(ring);
                    }
                } else {
                    last_exterior_kept = false;
                }
            }
            _ => return Err(MvtError::BadCommand),
        }
    }
    match kind {
        GeomType::Point => Ok(Geometry::Points(points)),
        GeomType::LineString => {
            if open {
                flush_line(&mut path, &mut lines);
            }
            Ok(Geometry::Lines(lines))
        }
        GeomType::Polygon => {
            if open {
                return Err(MvtError::BadCommand);
            }
            Ok(Geometry::Polygons(polys))
        }
        GeomType::Unknown => Err(MvtError::BadCommand),
    }
}

fn flush_line(path: &mut Vec<[i32; 2]>, lines: &mut Vec<Vec<[i32; 2]>>) {
    let l = core::mem::take(path);
    if l.len() >= 2 {
        lines.push(l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    fn sample_tile() -> Tile {
        let line = Geometry::Lines(vec![vec![[0, 0], [100, 50], [200, 50]]]);
        let poly = Geometry::Polygons(vec![Polygon {
            exterior: vec![[0, 0], [10, 0], [10, 10], [0, 10]],
            holes: vec![vec![[2, 2], [2, 8], [8, 8], [8, 2]]],
        }]);
        Tile {
            layers: vec![
                Layer {
                    name: "transportation".to_string(),
                    extent: 4096,
                    keys: vec!["class".to_string()],
                    values: vec![Value::String("primary".to_string())],
                    features: vec![Feature {
                        id: Some(7),
                        kind: GeomType::LineString,
                        tags: vec![0, 0],
                        geometry: encode_geometry(&line),
                    }],
                },
                Layer {
                    name: "water".to_string(),
                    extent: 4096,
                    keys: vec![],
                    values: vec![Value::Int(-5), Value::Bool(true), Value::Double(1.5)],
                    features: vec![Feature {
                        id: None,
                        kind: GeomType::Polygon,
                        tags: vec![],
                        geometry: encode_geometry(&poly),
                    }],
                },
            ],
        }
    }

    /// Writes the committed fuzz seed. Run with `BRUMIE_WRITE_FUZZ_SEEDS=1`.
    #[test]
    fn write_fuzz_seeds() {
        extern crate std;
        if std::env::var_os("BRUMIE_WRITE_FUZZ_SEEDS").is_none() {
            return;
        }
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds/mvt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sample.mvt"), encode(&sample_tile())).unwrap();
    }

    #[test]
    fn round_trip_layers_tags_and_geometry() {
        let t = sample_tile();
        let d = decode(&encode(&t)).unwrap();
        assert_eq!(d, t);
        let l = &d.layers[0];
        assert_eq!(
            l.tag(&l.features[0], "class"),
            Some(&Value::String("primary".to_string()))
        );
        assert_eq!(l.tag(&l.features[0], "nope"), None);
        let g = decode_geometry(
            d.layers[1].features[0].kind,
            &d.layers[1].features[0].geometry,
        )
        .unwrap();
        match g {
            Geometry::Polygons(p) => {
                assert_eq!(p.len(), 1);
                assert_eq!(p[0].holes.len(), 1);
            }
            _ => panic!("expected polygons"),
        }
    }

    #[test]
    fn polygon_holes_by_winding() {
        let cw = vec![[0, 0], [10, 0], [10, 10], [0, 10]];
        let ccw = vec![[2, 2], [2, 8], [8, 8], [8, 2]];
        let cw2 = vec![[20, 20], [30, 20], [30, 30], [20, 30]];
        let g = Geometry::Polygons(vec![
            Polygon {
                exterior: cw.clone(),
                holes: vec![ccw.clone()],
            },
            Polygon {
                exterior: cw2.clone(),
                holes: vec![],
            },
        ]);
        let out = decode_geometry(GeomType::Polygon, &encode_geometry(&g)).unwrap();
        assert_eq!(out, g);
    }

    #[test]
    fn hole_before_exterior_is_dropped() {
        let ccw = vec![[2, 2], [2, 8], [8, 8], [8, 2]];
        let g = Geometry::Polygons(vec![Polygon {
            exterior: ccw,
            holes: vec![],
        }]);
        let out = decode_geometry(GeomType::Polygon, &encode_geometry(&g)).unwrap();
        assert_eq!(out, Geometry::Polygons(vec![]));
    }

    #[test]
    fn degenerate_rings_are_dropped() {
        let good = vec![[0, 0], [10, 0], [10, 10], [0, 10]];
        let g = Geometry::Polygons(vec![
            Polygon {
                exterior: vec![[0, 0], [5, 5]],
                holes: vec![],
            },
            Polygon {
                exterior: vec![[0, 0], [5, 5], [10, 10]],
                holes: vec![],
            },
            Polygon {
                exterior: good.clone(),
                holes: vec![],
            },
        ]);
        let out = decode_geometry(GeomType::Polygon, &encode_geometry(&g)).unwrap();
        assert_eq!(
            out,
            Geometry::Polygons(vec![Polygon {
                exterior: good,
                holes: vec![]
            }])
        );
    }

    #[test]
    fn short_lines_are_dropped() {
        let g = Geometry::Lines(vec![vec![[1, 1]], vec![[0, 0], [3, 3]]]);
        let out = decode_geometry(GeomType::LineString, &encode_geometry(&g)).unwrap();
        assert_eq!(out, Geometry::Lines(vec![vec![[0, 0], [3, 3]]]));
    }

    #[test]
    fn points_round_trip() {
        let g = Geometry::Points(vec![[5, 5], [-3, 900]]);
        let out = decode_geometry(GeomType::Point, &encode_geometry(&g)).unwrap();
        assert_eq!(out, g);
    }

    #[test]
    fn truncated_input_errors() {
        let bytes = encode(&sample_tile());
        for n in 0..bytes.len() {
            let _ = decode(&bytes[..n]);
        }
    }

    #[test]
    fn bad_tag_index_errors() {
        let mut t = sample_tile();
        t.layers[0].features[0].tags = vec![5, 0];
        assert_eq!(decode(&encode(&t)), Err(MvtError::BadTagIndex));
        t.layers[0].features[0].tags = vec![0, 9];
        assert_eq!(decode(&encode(&t)), Err(MvtError::BadTagIndex));
        t.layers[0].features[0].tags = vec![0];
        assert_eq!(decode(&encode(&t)), Err(MvtError::BadTagIndex));
    }

    #[test]
    fn default_extent_and_unknown_fields() {
        // layer { name "a", unknown varint field 99, unknown fixed32 field 98 }
        let mut layer = vec![0x0a, 1, b'a'];
        layer.extend_from_slice(&[(99 << 3) as u8 | 0x80, 0x06, 1]);
        let mut tile = vec![0x1a, layer.len() as u8];
        tile.extend_from_slice(&layer);
        let t = decode(&tile).unwrap();
        assert_eq!(t.layers[0].extent, 4096);
    }

    #[test]
    fn group_wire_types_rejected() {
        assert_eq!(decode(&[0x0b]), Err(MvtError::BadWireType));
    }

    #[test]
    fn bad_commands_error_not_panic() {
        // LineTo with no MoveTo; huge count with no params; ClosePath in a line.
        assert_eq!(
            decode_geometry(GeomType::LineString, &[(1 << 3) | 2, 0, 0]),
            Err(MvtError::BadCommand)
        );
        assert_eq!(
            decode_geometry(GeomType::Point, &[(u32::MAX - 7) | 1]),
            Err(MvtError::BadCommand)
        );
        assert_eq!(
            decode_geometry(GeomType::LineString, &[(1 << 3) | 1, 0, 0, (1 << 3) | 7]),
            Err(MvtError::BadCommand)
        );
        assert_eq!(
            decode_geometry(GeomType::Unknown, &[]),
            Err(MvtError::BadCommand)
        );
    }

    #[test]
    fn coordinate_overflow_is_bad_command() {
        // two max-magnitude deltas overflow i32
        let big = u32::MAX - 1; // zigzag of i32::MAX
        let cmds = [(1 << 3) | 1, big, 0, (1 << 3) | 2, big, 0];
        assert_eq!(
            decode_geometry(GeomType::LineString, &cmds),
            Err(MvtError::BadCommand)
        );
    }

    #[test]
    fn holes_of_dropped_exterior_are_dropped() {
        let good = vec![[0, 0], [10, 0], [10, 10], [0, 10]];
        let g = Geometry::Polygons(vec![
            Polygon {
                exterior: good.clone(),
                holes: vec![],
            },
            Polygon {
                exterior: vec![[20, 20], [25, 25], [30, 30]],
                holes: vec![vec![[21, 21], [21, 24], [24, 24]]],
            },
        ]);
        let out = decode_geometry(GeomType::Polygon, &encode_geometry(&g)).unwrap();
        assert_eq!(
            out,
            Geometry::Polygons(vec![Polygon {
                exterior: good,
                holes: vec![]
            }])
        );
    }

    fn empty_layer() -> Layer {
        Layer {
            name: String::new(),
            extent: 4096,
            keys: vec![],
            values: vec![],
            features: vec![],
        }
    }

    #[test]
    fn too_many_layers() {
        let ok = Tile {
            layers: vec![empty_layer(); MAX_LAYERS],
        };
        assert!(decode(&encode(&ok)).is_ok());
        let t = Tile {
            layers: vec![empty_layer(); MAX_LAYERS + 1],
        };
        assert_eq!(decode(&encode(&t)), Err(MvtError::TooLarge));
    }

    #[test]
    fn too_many_features() {
        let f = Feature {
            id: None,
            kind: GeomType::Point,
            tags: vec![],
            geometry: vec![],
        };
        let mut l = empty_layer();
        l.features = vec![f; MAX_FEATURES_PER_LAYER + 1];
        assert_eq!(
            decode(&encode(&Tile { layers: vec![l] })),
            Err(MvtError::TooLarge)
        );
    }

    #[test]
    fn too_many_geometry_words_in_tile() {
        let big = |n| Feature {
            id: None,
            kind: GeomType::Point,
            tags: vec![],
            geometry: vec![0; n],
        };
        // one feature over the limit
        let mut l = empty_layer();
        l.features = vec![big(MAX_COORDS_PER_TILE + 1)];
        assert_eq!(
            decode(&encode(&Tile { layers: vec![l] })),
            Err(MvtError::TooLarge)
        );
        // two features that together pass the limit
        let mut l = empty_layer();
        l.features = vec![
            big(MAX_COORDS_PER_TILE / 2 + 1),
            big(MAX_COORDS_PER_TILE / 2),
        ];
        assert_eq!(
            decode(&encode(&Tile { layers: vec![l] })),
            Err(MvtError::TooLarge)
        );
    }

    #[test]
    fn too_many_points_in_one_geometry() {
        let n = MAX_COORDS_PER_TILE + 1;
        let mut cmds = vec![0u32; 1 + 2 * n];
        cmds[0] = ((n as u32) << 3) | 1;
        assert_eq!(
            decode_geometry(GeomType::Point, &cmds),
            Err(MvtError::TooLarge)
        );
    }
}
