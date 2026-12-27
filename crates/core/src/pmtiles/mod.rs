// SPDX-License-Identifier: GPL-3.0-or-later
//! PMTiles v3 reader over an in-memory byte slice.
//!
//! The input is untrusted: every offset/length computation is checked, every slice
//! goes through `get`, decompression is size-limited and directory recursion is bounded.

use alloc::vec::Vec;
use core::fmt;

use crate::geo::{LonLat, TileId, tile_hilbert_id};

mod gzip;
#[cfg(any(test, feature = "write"))]
mod write;

pub(crate) use gzip::gunzip;
#[cfg(any(test, feature = "write"))]
pub use write::{PmMeta, write_pmtiles, write_pmtiles_with};

/// Largest decompressed tile accepted.
pub const MAX_TILE_BYTES: usize = 4 * 1024 * 1024;
/// Largest decompressed directory accepted.
pub const MAX_DIRECTORY_BYTES: usize = 16 * 1024 * 1024;
/// Most leaf levels followed below the root directory. Deeper nesting is `BadDirectory`.
pub const MAX_DIRECTORY_DEPTH: usize = 4;
/// Most entries accepted in one directory (bounds memory at roughly 24 MiB).
const MAX_DIRECTORY_ENTRIES: usize = 1 << 20;
const HEADER_LEN: usize = 127;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    Unknown,
    None,
    Gzip,
    Brotli,
    Zstd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileType {
    Unknown,
    Mvt,
    Png,
    Jpeg,
    Webp,
    Avif,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PmError {
    BadMagic,
    UnsupportedVersion(u8),
    Truncated,
    UnsupportedCompression,
    BadDirectory,
    Decompress,
    TooLarge,
    NotVectorTiles,
}

impl fmt::Display for PmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PmError::BadMagic => f.write_str("not a PMTiles file"),
            PmError::UnsupportedVersion(v) => write!(f, "unsupported PMTiles version {v}"),
            PmError::Truncated => f.write_str("PMTiles data truncated"),
            PmError::UnsupportedCompression => f.write_str("unsupported compression"),
            PmError::BadDirectory => f.write_str("malformed PMTiles directory"),
            PmError::Decompress => f.write_str("decompression failed"),
            PmError::TooLarge => f.write_str("decompressed data too large"),
            PmError::NotVectorTiles => f.write_str("PMTiles does not contain vector tiles"),
        }
    }
}

/// Parsed 127-byte header. Offsets and lengths are in bytes from the file start.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub root_dir_offset: u64,
    pub root_dir_length: u64,
    pub metadata_offset: u64,
    pub metadata_length: u64,
    pub leaf_dir_offset: u64,
    pub leaf_dir_length: u64,
    pub tile_data_offset: u64,
    pub tile_data_length: u64,
    pub addressed_tiles: u64,
    pub tile_entries: u64,
    pub tile_contents: u64,
    pub clustered: bool,
    pub internal_compression: Compression,
    pub tile_compression: Compression,
    pub tile_type: TileType,
    pub min_zoom: u8,
    pub max_zoom: u8,
    /// (min corner, max corner) as (lon, lat).
    pub bounds: (LonLat, LonLat),
    pub center: LonLat,
    pub center_zoom: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub tile_id: u64,
    pub offset: u64,
    pub length: u32,
    pub run_length: u32,
}

/// An opened PMTiles archive borrowing its bytes.
pub struct PmTiles<'a> {
    bytes: &'a [u8],
    header: Header,
    root: Vec<Entry>,
}

fn u64_at(b: &[u8], at: usize) -> Result<u64, PmError> {
    let s = b.get(at..at + 8).ok_or(PmError::Truncated)?;
    Ok(u64::from_le_bytes(
        s.try_into().map_err(|_| PmError::Truncated)?,
    ))
}

fn e7_at(b: &[u8], at: usize) -> Result<f64, PmError> {
    let s = b.get(at..at + 4).ok_or(PmError::Truncated)?;
    let v = i32::from_le_bytes(s.try_into().map_err(|_| PmError::Truncated)?);
    Ok(f64::from(v) / 1e7)
}

fn compression(v: u8) -> Compression {
    match v {
        1 => Compression::None,
        2 => Compression::Gzip,
        3 => Compression::Brotli,
        4 => Compression::Zstd,
        _ => Compression::Unknown,
    }
}

fn tile_type(v: u8) -> TileType {
    match v {
        1 => TileType::Mvt,
        2 => TileType::Png,
        3 => TileType::Jpeg,
        4 => TileType::Webp,
        5 => TileType::Avif,
        _ => TileType::Unknown,
    }
}

fn parse_header(b: &[u8]) -> Result<Header, PmError> {
    if b.len() < HEADER_LEN {
        return Err(PmError::Truncated);
    }
    if &b[..7] != b"PMTiles" {
        return Err(PmError::BadMagic);
    }
    if b[7] != 3 {
        return Err(PmError::UnsupportedVersion(b[7]));
    }
    Ok(Header {
        root_dir_offset: u64_at(b, 8)?,
        root_dir_length: u64_at(b, 16)?,
        metadata_offset: u64_at(b, 24)?,
        metadata_length: u64_at(b, 32)?,
        leaf_dir_offset: u64_at(b, 40)?,
        leaf_dir_length: u64_at(b, 48)?,
        tile_data_offset: u64_at(b, 56)?,
        tile_data_length: u64_at(b, 64)?,
        addressed_tiles: u64_at(b, 72)?,
        tile_entries: u64_at(b, 80)?,
        tile_contents: u64_at(b, 88)?,
        clustered: b[96] == 1,
        internal_compression: compression(b[97]),
        tile_compression: compression(b[98]),
        tile_type: tile_type(b[99]),
        min_zoom: b[100],
        max_zoom: b[101],
        bounds: (
            LonLat {
                lon: e7_at(b, 102)?,
                lat: e7_at(b, 106)?,
            },
            LonLat {
                lon: e7_at(b, 110)?,
                lat: e7_at(b, 114)?,
            },
        ),
        center_zoom: b[118],
        center: LonLat {
            lon: e7_at(b, 119)?,
            lat: e7_at(b, 123)?,
        },
    })
}

/// `bytes[offset..offset + length]`, checked.
fn section(bytes: &[u8], offset: u64, length: u64) -> Result<&[u8], PmError> {
    let end = offset.checked_add(length).ok_or(PmError::Truncated)?;
    let (s, e) = (
        usize::try_from(offset).map_err(|_| PmError::Truncated)?,
        usize::try_from(end).map_err(|_| PmError::Truncated)?,
    );
    bytes.get(s..e).ok_or(PmError::Truncated)
}

fn inflate(
    data: &[u8],
    c: Compression,
    limit: usize,
) -> Result<alloc::borrow::Cow<'_, [u8]>, PmError> {
    match c {
        Compression::None => {
            if data.len() > limit {
                Err(PmError::TooLarge)
            } else {
                Ok(alloc::borrow::Cow::Borrowed(data))
            }
        }
        Compression::Gzip => Ok(alloc::borrow::Cow::Owned(gunzip(data, limit)?)),
        _ => Err(PmError::UnsupportedCompression),
    }
}

struct Reader<'b> {
    b: &'b [u8],
    pos: usize,
}

impl Reader<'_> {
    fn varint(&mut self) -> Result<u64, PmError> {
        let mut v = 0u64;
        for shift in (0..70).step_by(7) {
            let byte = *self.b.get(self.pos).ok_or(PmError::BadDirectory)?;
            self.pos += 1;
            if shift == 63 && byte > 1 {
                return Err(PmError::BadDirectory);
            }
            v |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(PmError::BadDirectory)
    }

    fn varint_u32(&mut self) -> Result<u32, PmError> {
        u32::try_from(self.varint()?).map_err(|_| PmError::BadDirectory)
    }
}

/// Parse a decompressed directory. Entries come out strictly sorted by tile id.
fn parse_directory(data: &[u8]) -> Result<Vec<Entry>, PmError> {
    let mut r = Reader { b: data, pos: 0 };
    let count = usize::try_from(r.varint()?).map_err(|_| PmError::BadDirectory)?;
    // Each entry needs at least one byte in each of the four columns.
    if count > MAX_DIRECTORY_ENTRIES || count > data.len().saturating_sub(r.pos) / 4 {
        return Err(PmError::BadDirectory);
    }
    let mut entries = Vec::with_capacity(count);
    let mut last = 0u64;
    for i in 0..count {
        let delta = r.varint()?;
        if i > 0 && delta == 0 {
            return Err(PmError::BadDirectory);
        }
        last = last.checked_add(delta).ok_or(PmError::BadDirectory)?;
        entries.push(Entry {
            tile_id: last,
            offset: 0,
            length: 0,
            run_length: 0,
        });
    }
    for e in entries.iter_mut() {
        e.run_length = r.varint_u32()?;
    }
    for e in entries.iter_mut() {
        e.length = r.varint_u32()?;
    }
    let mut prev_end = 0u64;
    for (i, e) in entries.iter_mut().enumerate() {
        let v = r.varint()?;
        e.offset = if v == 0 {
            if i == 0 {
                return Err(PmError::BadDirectory);
            }
            prev_end
        } else {
            v - 1
        };
        prev_end = e
            .offset
            .checked_add(u64::from(e.length))
            .ok_or(PmError::BadDirectory)?;
    }
    Ok(entries)
}

impl<'a> PmTiles<'a> {
    /// Parse the header and root directory. Section bounds are checked against `bytes`.
    /// Only `TileType::Mvt` archives are accepted; `Unknown` is treated as not vector.
    pub fn open(bytes: &'a [u8]) -> Result<Self, PmError> {
        let header = parse_header(bytes)?;
        if header.tile_type != TileType::Mvt {
            return Err(PmError::NotVectorTiles);
        }
        for (o, l) in [
            (header.metadata_offset, header.metadata_length),
            (header.leaf_dir_offset, header.leaf_dir_length),
            (header.tile_data_offset, header.tile_data_length),
        ] {
            section(bytes, o, l)?;
        }
        let raw = section(bytes, header.root_dir_offset, header.root_dir_length)?;
        let dir = inflate(raw, header.internal_compression, MAX_DIRECTORY_BYTES)?;
        let root = parse_directory(&dir)?;
        Ok(PmTiles {
            bytes,
            header,
            root,
        })
    }

    /// The metadata (JSON), decompressed; empty when there is none.
    pub fn metadata(&self) -> Result<Vec<u8>, PmError> {
        let h = &self.header;
        if h.metadata_length == 0 {
            return Ok(Vec::new());
        }
        let raw = section(self.bytes, h.metadata_offset, h.metadata_length)?;
        inflate(raw, h.internal_compression, MAX_DIRECTORY_BYTES).map(|c| c.into_owned())
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Decompressed MVT bytes of tile `t`, or `Ok(None)` if absent.
    /// Ids that cannot exist (`z > 31`, `x` or `y` outside `0..2^z`) are `Ok(None)`.
    /// The header's `min_zoom..=max_zoom` range is not checked; absent tiles are simply
    /// not found in the directory.
    pub fn tile(&self, t: TileId) -> Result<Option<Vec<u8>>, PmError> {
        if t.z > 31 || u64::from(t.x) >= 1u64 << t.z || u64::from(t.y) >= 1u64 << t.z {
            return Ok(None);
        }
        let id = tile_hilbert_id(t);
        let h = &self.header;
        let mut owned: Option<Vec<Entry>> = None;
        let mut depth = 0;
        loop {
            let dir: &[Entry] = owned.as_deref().unwrap_or(&self.root);
            let idx = dir.partition_point(|e| e.tile_id <= id);
            let Some(e) = idx.checked_sub(1).and_then(|i| dir.get(i)).copied() else {
                return Ok(None);
            };
            if e.run_length > 0 {
                if id - e.tile_id >= u64::from(e.run_length) {
                    return Ok(None);
                }
                let raw = section(
                    section(self.bytes, h.tile_data_offset, h.tile_data_length)?,
                    e.offset,
                    u64::from(e.length),
                )?;
                return inflate(raw, h.tile_compression, MAX_TILE_BYTES)
                    .map(|c| Some(c.into_owned()));
            }
            if depth >= MAX_DIRECTORY_DEPTH {
                return Err(PmError::BadDirectory);
            }
            depth += 1;
            let leaf = section(
                section(self.bytes, h.leaf_dir_offset, h.leaf_dir_length)?,
                e.offset,
                u64::from(e.length),
            )?;
            let dir = inflate(leaf, h.internal_compression, MAX_DIRECTORY_BYTES)?;
            owned = Some(parse_directory(&dir)?);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::write::{assemble, encode_directory, gzip};
    use super::*;
    use alloc::vec;

    fn tid(z: u8, x: u32, y: u32) -> TileId {
        TileId { z, x, y }
    }

    fn sample() -> Vec<(TileId, Vec<u8>)> {
        vec![
            (tid(0, 0, 0), b"zero".to_vec()),
            (tid(1, 1, 0), b"one-one-zero".to_vec()),
            (tid(14, 8000, 5000), vec![7u8; 3000]),
        ]
    }

    #[test]
    fn writer_keeps_header_metadata_and_shares_identical_tiles() {
        let meta = PmMeta {
            min_zoom: 2,
            max_zoom: 14,
            bounds: (
                LonLat {
                    lon: 2.38,
                    lat: 45.28,
                },
                LonLat {
                    lon: 3.99,
                    lat: 46.26,
                },
            ),
            center: LonLat {
                lon: 3.08,
                lat: 45.77,
            },
            center_zoom: 9,
            metadata: b"{\"name\":\"x\"}".to_vec(),
        };
        let mut tiles = sample();
        tiles.push((tid(14, 8001, 5000), vec![7u8; 3000]));
        for c in [Compression::None, Compression::Gzip] {
            let file = write_pmtiles_with(&tiles, c, &meta);
            let pm = PmTiles::open(&file).unwrap();
            let h = pm.header();
            assert_eq!((h.min_zoom, h.max_zoom, h.center_zoom), (2, 14, 9));
            assert!((h.bounds.0.lon - 2.38).abs() < 1e-6 && (h.bounds.1.lat - 46.26).abs() < 1e-6);
            assert!((h.center.lat - 45.77).abs() < 1e-6);
            assert_eq!(pm.metadata().unwrap(), meta.metadata);
            for (t, body) in &tiles {
                assert_eq!(pm.tile(*t).unwrap().as_deref(), Some(body.as_slice()));
            }
            // The two identical 3000-byte tiles are stored once.
            let once = write_pmtiles_with(&tiles[..3], c, &meta);
            assert!(
                file.len() < once.len() + 64,
                "{} vs {}",
                file.len(),
                once.len()
            );
        }
        let empty = PmMeta {
            metadata: Vec::new(),
            ..meta
        };
        let file = write_pmtiles_with(&sample(), Compression::Gzip, &empty);
        assert!(PmTiles::open(&file).unwrap().metadata().unwrap().is_empty());
    }

    #[test]
    fn reads_tiles_uncompressed_and_gzip() {
        for c in [Compression::None, Compression::Gzip] {
            let tiles = sample();
            let file = write_pmtiles(&tiles, c);
            let pm = PmTiles::open(&file).unwrap();
            assert_eq!(pm.header().tile_type, TileType::Mvt);
            for (id, body) in &tiles {
                assert_eq!(pm.tile(*id).unwrap().as_deref(), Some(body.as_slice()));
            }
            assert_eq!(pm.tile(tid(1, 0, 0)).unwrap(), None);
            assert_eq!(pm.tile(tid(40, 0, 0)).unwrap(), None);
            assert_eq!(pm.tile(tid(2, 4, 0)).unwrap(), None);
        }
    }

    #[test]
    fn run_length_entries() {
        let entries = [Entry {
            tile_id: 5,
            offset: 0,
            length: 3,
            run_length: 4,
        }];
        let file = assemble(
            &encode_directory(&entries),
            &[],
            b"abc",
            Compression::None,
            1,
        );
        let pm = PmTiles::open(&file).unwrap();
        // Ids 5..=8 are z2 tiles (z0 has 1 id, z1 has 4).
        let mut hits = 0;
        for x in 0..4 {
            for y in 0..4 {
                let t = tid(2, x, y);
                let id = tile_hilbert_id(t);
                let got = pm.tile(t).unwrap();
                if (5..9).contains(&id) {
                    assert_eq!(got.as_deref(), Some(&b"abc"[..]));
                    hits += 1;
                } else {
                    assert_eq!(got, None);
                }
            }
        }
        assert_eq!(hits, 4);
    }

    #[test]
    fn leaf_directories() {
        let t = tid(3, 2, 5);
        let id = tile_hilbert_id(t);
        for c in [Compression::None, Compression::Gzip] {
            let body = if c == Compression::Gzip {
                gzip(b"hello")
            } else {
                b"hello".to_vec()
            };
            let leaf = encode_directory(&[Entry {
                tile_id: id,
                offset: 0,
                length: body.len() as u32,
                run_length: 1,
            }]);
            // The writer stores the leaf section compressed, so the root entry spans that.
            let stored = if c == Compression::Gzip {
                gzip(&leaf).len()
            } else {
                leaf.len()
            };
            let root = encode_directory(&[Entry {
                tile_id: 0,
                offset: 0,
                length: stored as u32,
                run_length: 0,
            }]);
            let file = assemble(&root, &leaf, &body, c, 1);
            let pm = PmTiles::open(&file).unwrap();
            assert_eq!(pm.tile(t).unwrap().as_deref(), Some(&b"hello"[..]));
            assert_eq!(pm.tile(tid(3, 2, 4)).unwrap(), None);
        }
    }

    #[test]
    fn endless_leaf_chain_is_bad_directory() {
        // A leaf whose only entry points back at itself (varint length stays one byte).
        let leaf = encode_directory(&[Entry {
            tile_id: 0,
            offset: 0,
            length: 0,
            run_length: 0,
        }]);
        let leaf = encode_directory(&[Entry {
            tile_id: 0,
            offset: 0,
            length: leaf.len() as u32,
            run_length: 0,
        }]);
        let root = encode_directory(&[Entry {
            tile_id: 0,
            offset: 0,
            length: leaf.len() as u32,
            run_length: 0,
        }]);
        let file = assemble(&root, &leaf, &[], Compression::None, 1);
        let pm = PmTiles::open(&file).unwrap();
        assert_eq!(pm.tile(tid(0, 0, 0)), Err(PmError::BadDirectory));
    }

    #[test]
    fn gzip_bomb_is_rejected() {
        let zeros = vec![0u8; 10 * 1024 * 1024];
        let packed = gzip(&zeros);
        let entries = [Entry {
            tile_id: 0,
            offset: 0,
            length: packed.len() as u32,
            run_length: 1,
        }];
        let file = assemble(
            &encode_directory(&entries),
            &[],
            &packed,
            Compression::Gzip,
            1,
        );
        let pm = PmTiles::open(&file).unwrap();
        assert_eq!(pm.tile(tid(0, 0, 0)), Err(PmError::TooLarge));
    }

    #[test]
    fn truncated_never_panics() {
        for c in [Compression::None, Compression::Gzip] {
            let tiles = sample();
            let file = write_pmtiles(&tiles, c);
            for n in 0..file.len() {
                let cut = &file[..n];
                match PmTiles::open(cut) {
                    Err(_) => {}
                    Ok(pm) => {
                        let any_err = tiles.iter().any(|(id, _)| pm.tile(*id).is_err());
                        assert!(any_err, "prefix {n} of {} fully readable", file.len());
                    }
                }
            }
        }
    }

    #[test]
    fn rejects_raster() {
        let tiles = sample();
        let mut file = write_pmtiles(&tiles, Compression::None);
        file[99] = 2;
        assert!(matches!(PmTiles::open(&file), Err(PmError::NotVectorTiles)));
    }

    #[test]
    fn rejects_bad_magic_and_version() {
        let mut file = write_pmtiles(&sample(), Compression::None);
        file[7] = 2;
        assert!(matches!(
            PmTiles::open(&file),
            Err(PmError::UnsupportedVersion(2))
        ));
        file[0] = b'X';
        assert!(matches!(PmTiles::open(&file), Err(PmError::BadMagic)));
    }

    fn raw_dir(count: u64, deltas: &[u64], runs: &[u64], lens: &[u64], offs: &[u64]) -> Vec<u8> {
        use super::write::put_varint;
        let mut out = Vec::new();
        put_varint(&mut out, count);
        for col in [deltas, runs, lens, offs] {
            for &v in col {
                put_varint(&mut out, v);
            }
        }
        out
    }

    fn open_dir(dir: &[u8], tiles: &[u8]) -> Result<(), PmError> {
        let file = assemble(dir, &[], tiles, Compression::None, 1);
        PmTiles::open(&file).map(|_| ())
    }

    #[test]
    fn zero_delta_is_bad_directory() {
        let d = raw_dir(2, &[1, 0], &[1, 1], &[1, 1], &[1, 0]);
        assert_eq!(open_dir(&d, b"ab"), Err(PmError::BadDirectory));
    }

    #[test]
    fn oversized_entry_count_is_bad_directory() {
        let d = raw_dir(1 << 30, &[1], &[1], &[1], &[1]);
        assert_eq!(open_dir(&d, b"a"), Err(PmError::BadDirectory));
        let d = raw_dir(u64::MAX, &[1], &[1], &[1], &[1]);
        assert_eq!(open_dir(&d, b"a"), Err(PmError::BadDirectory));
    }

    #[test]
    fn first_entry_zero_offset_marker_is_bad_directory() {
        let d = raw_dir(1, &[1], &[1], &[1], &[0]);
        assert_eq!(open_dir(&d, b"a"), Err(PmError::BadDirectory));
    }

    #[test]
    fn entry_past_tile_data_is_truncated() {
        let entries = [Entry {
            tile_id: 0,
            offset: 100,
            length: 10,
            run_length: 1,
        }];
        let file = assemble(
            &encode_directory(&entries),
            &[],
            b"abc",
            Compression::None,
            1,
        );
        let pm = PmTiles::open(&file).unwrap();
        assert_eq!(pm.tile(tid(0, 0, 0)), Err(PmError::Truncated));
        let entries = [Entry {
            tile_id: 0,
            offset: u64::MAX - 100,
            length: 10,
            run_length: 1,
        }];
        let file = assemble(
            &encode_directory(&entries),
            &[],
            b"abc",
            Compression::None,
            1,
        );
        let pm = PmTiles::open(&file).unwrap();
        assert_eq!(pm.tile(tid(0, 0, 0)), Err(PmError::Truncated));
    }

    #[test]
    fn brotli_and_zstd_are_unsupported() {
        let entries = [Entry {
            tile_id: 0,
            offset: 0,
            length: 3,
            run_length: 1,
        }];
        let file = assemble(
            &encode_directory(&entries),
            &[],
            b"abc",
            Compression::None,
            1,
        );
        for code in [3u8, 4] {
            let mut f = file.clone();
            f[97] = code;
            assert!(matches!(
                PmTiles::open(&f),
                Err(PmError::UnsupportedCompression)
            ));
            let mut f = file.clone();
            f[98] = code;
            let pm = PmTiles::open(&f).unwrap();
            assert_eq!(pm.tile(tid(0, 0, 0)), Err(PmError::UnsupportedCompression));
        }
    }

    #[test]
    fn directory_inflating_past_limit_is_too_large() {
        let zeros = vec![0u8; MAX_DIRECTORY_BYTES + 1];
        let root = gzip(&zeros);
        let mut file = assemble(&root, &[], &[], Compression::None, 1);
        file[97] = 2;
        assert!(matches!(PmTiles::open(&file), Err(PmError::TooLarge)));
    }

    #[test]
    fn raw_tile_over_limit_is_too_large() {
        let big = vec![1u8; MAX_TILE_BYTES + 1];
        let entries = [Entry {
            tile_id: 0,
            offset: 0,
            length: big.len() as u32,
            run_length: 1,
        }];
        let file = assemble(&encode_directory(&entries), &[], &big, Compression::None, 1);
        let pm = PmTiles::open(&file).unwrap();
        assert_eq!(pm.tile(tid(0, 0, 0)), Err(PmError::TooLarge));
    }

    #[test]
    fn corrupt_gzip_body_is_decompress_error() {
        let mut bad = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
        bad.extend_from_slice(&[0xff; 12]);
        let entries = [Entry {
            tile_id: 0,
            offset: 0,
            length: bad.len() as u32,
            run_length: 1,
        }];
        let file = assemble(&encode_directory(&entries), &[], &bad, Compression::Gzip, 1);
        let pm = PmTiles::open(&file).unwrap();
        assert_eq!(pm.tile(tid(0, 0, 0)), Err(PmError::Decompress));
    }

    /// File with `levels` nested leaf directories above one tile (uncompressed).
    fn chain(levels: usize) -> Vec<u8> {
        let id = tile_hilbert_id(tid(0, 0, 0));
        let mut leaves = Vec::new();
        let mut dir = encode_directory(&[Entry {
            tile_id: id,
            offset: 0,
            length: 2,
            run_length: 1,
        }]);
        for _ in 0..levels {
            let off = leaves.len() as u64;
            leaves.extend_from_slice(&dir);
            dir = encode_directory(&[Entry {
                tile_id: id,
                offset: off,
                length: dir.len() as u32,
                run_length: 0,
            }]);
        }
        assemble(&dir, &leaves, b"ok", Compression::None, 1)
    }

    #[test]
    fn leaf_depth_four_succeeds_five_fails() {
        let f = chain(4);
        let pm = PmTiles::open(&f).unwrap();
        assert_eq!(pm.tile(tid(0, 0, 0)).unwrap().as_deref(), Some(&b"ok"[..]));
        let f = chain(5);
        let pm = PmTiles::open(&f).unwrap();
        assert_eq!(pm.tile(tid(0, 0, 0)), Err(PmError::BadDirectory));
    }

    /// Writes the committed fuzz seeds. Run with `BRUMIE_WRITE_FUZZ_SEEDS=1`.
    #[test]
    fn write_fuzz_seeds() {
        extern crate std;
        if std::env::var_os("BRUMIE_WRITE_FUZZ_SEEDS").is_none() {
            return;
        }
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds/pmtiles");
        std::fs::create_dir_all(&dir).unwrap();
        let tiles = sample();
        std::fs::write(
            dir.join("none.bin"),
            write_pmtiles(&tiles, Compression::None),
        )
        .unwrap();
        std::fs::write(
            dir.join("gzip.bin"),
            write_pmtiles(&tiles, Compression::Gzip),
        )
        .unwrap();
        std::fs::write(dir.join("leaf.bin"), chain(2)).unwrap();
    }
}
