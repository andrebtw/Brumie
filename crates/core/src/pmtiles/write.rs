// SPDX-License-Identifier: GPL-3.0-or-later
//! PMTiles writer for the packer (feature `write`), tests and the fuzz
//! harness. Not part of the shipped core.

use alloc::vec::Vec;

use alloc::collections::BTreeMap;

use super::{Compression, Entry, HEADER_LEN};
use crate::geo::{LonLat, TileId, tile_hilbert_id};

/// Header fields and metadata a real archive carries.
#[derive(Clone, Debug, PartialEq)]
pub struct PmMeta {
    pub min_zoom: u8,
    pub max_zoom: u8,
    /// (min corner, max corner) as (lon, lat).
    pub bounds: (LonLat, LonLat),
    pub center: LonLat,
    pub center_zoom: u8,
    /// Metadata JSON, stored with the internal compression.
    pub metadata: Vec<u8>,
}

impl PmMeta {
    /// The fixed values of [`write_pmtiles`].
    fn test_default() -> PmMeta {
        PmMeta {
            min_zoom: 0,
            max_zoom: 14,
            bounds: (
                LonLat {
                    lon: -1.0,
                    lat: 40.0,
                },
                LonLat {
                    lon: 10.0,
                    lat: 50.0,
                },
            ),
            center: LonLat { lon: 0.0, lat: 0.0 },
            center_zoom: 0,
            metadata: Vec::new(),
        }
    }
}

fn e7(v: f64) -> i32 {
    libm::round(v * 1e7) as i32
}

pub(crate) fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Wrap `data` in a gzip container.
pub(crate) fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = alloc::vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    out.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(data, 6));
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

fn compress(data: &[u8], c: Compression) -> Vec<u8> {
    match c {
        Compression::Gzip => gzip(data),
        _ => data.to_vec(),
    }
}

/// Serialize directory entries (uncompressed).
pub(crate) fn encode_directory(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint(&mut out, entries.len() as u64);
    let mut last = 0u64;
    for e in entries {
        put_varint(&mut out, e.tile_id - last);
        last = e.tile_id;
    }
    for e in entries {
        put_varint(&mut out, u64::from(e.run_length));
    }
    for e in entries {
        put_varint(&mut out, u64::from(e.length));
    }
    let mut prev_end = 0u64;
    for (i, e) in entries.iter().enumerate() {
        if i > 0 && e.offset == prev_end {
            put_varint(&mut out, 0);
        } else {
            put_varint(&mut out, e.offset + 1);
        }
        prev_end = e.offset + u64::from(e.length);
    }
    out
}

/// Assemble a file from raw parts. `root` and `leaves` are uncompressed directory
/// bytes (compressed here with `compression`); `tile_data` is stored as given.
pub(crate) fn assemble(
    root: &[u8],
    leaves: &[u8],
    tile_data: &[u8],
    compression: Compression,
    tile_type: u8,
) -> Vec<u8> {
    assemble_with(
        root,
        leaves,
        tile_data,
        compression,
        tile_type,
        &PmMeta::test_default(),
    )
}

fn assemble_with(
    root: &[u8],
    leaves: &[u8],
    tile_data: &[u8],
    compression: Compression,
    tile_type: u8,
    meta: &PmMeta,
) -> Vec<u8> {
    let root = compress(root, compression);
    let leaves = compress(leaves, compression);
    let metadata = if meta.metadata.is_empty() {
        Vec::new()
    } else {
        compress(&meta.metadata, compression)
    };
    let root_off = HEADER_LEN as u64;
    let meta_off = root_off + root.len() as u64;
    let leaf_off = meta_off + metadata.len() as u64;
    let data_off = leaf_off + leaves.len() as u64;
    let c = match compression {
        Compression::Gzip => 2u8,
        _ => 1u8,
    };
    let mut h = Vec::with_capacity(HEADER_LEN);
    h.extend_from_slice(b"PMTiles");
    h.push(3);
    for v in [
        root_off,
        root.len() as u64,
        meta_off,
        metadata.len() as u64,
        leaf_off,
        leaves.len() as u64,
        data_off,
        tile_data.len() as u64,
        0,
        0,
        0,
    ] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    h.extend_from_slice(&[1, c, c, tile_type, meta.min_zoom, meta.max_zoom]);
    let (lo, hi) = meta.bounds;
    for v in [lo.lon, lo.lat, hi.lon, hi.lat] {
        h.extend_from_slice(&e7(v).to_le_bytes());
    }
    h.push(meta.center_zoom);
    h.extend_from_slice(&e7(meta.center.lon).to_le_bytes());
    h.extend_from_slice(&e7(meta.center.lat).to_le_bytes());
    debug_assert_eq!(h.len(), HEADER_LEN);
    h.extend_from_slice(&root);
    h.extend_from_slice(&metadata);
    h.extend_from_slice(&leaves);
    h.extend_from_slice(tile_data);
    h
}

/// Write a PMTiles v3 file with a root directory only, tiles sorted by tile id.
pub fn write_pmtiles(tiles: &[(TileId, Vec<u8>)], compression: Compression) -> Vec<u8> {
    let mut sorted: Vec<(u64, &Vec<u8>)> = tiles
        .iter()
        .map(|(t, b)| (tile_hilbert_id(*t), b))
        .collect();
    sorted.sort_by_key(|(id, _)| *id);
    let mut data = Vec::new();
    let mut entries = Vec::new();
    for (id, body) in sorted {
        let packed = compress(body, compression);
        entries.push(Entry {
            tile_id: id,
            offset: data.len() as u64,
            length: packed.len() as u32,
            run_length: 1,
        });
        data.extend_from_slice(&packed);
    }
    assemble(&encode_directory(&entries), &[], &data, compression, 1)
}

/// Writes a PMTiles v3 archive of vector tiles with a root directory only
/// and the header fields and metadata of `meta`. Identical tiles are stored
/// once (their entries share the offset).
pub fn write_pmtiles_with(
    tiles: &[(TileId, Vec<u8>)],
    compression: Compression,
    meta: &PmMeta,
) -> Vec<u8> {
    let mut sorted: Vec<(u64, &Vec<u8>)> = tiles
        .iter()
        .map(|(t, b)| (tile_hilbert_id(*t), b))
        .collect();
    sorted.sort_by_key(|(id, _)| *id);
    let mut data = Vec::new();
    let mut entries: Vec<Entry> = Vec::new();
    let mut seen: BTreeMap<Vec<u8>, (u64, u32)> = BTreeMap::new();
    for (id, body) in sorted {
        let packed = compress(body, compression);
        let (offset, length) = match seen.get(&packed) {
            Some(&at) => at,
            None => {
                let at = (data.len() as u64, packed.len() as u32);
                data.extend_from_slice(&packed);
                seen.insert(packed, at);
                at
            }
        };
        entries.push(Entry {
            tile_id: id,
            offset,
            length,
            run_length: 1,
        });
    }
    assemble_with(
        &encode_directory(&entries),
        &[],
        &data,
        compression,
        1,
        meta,
    )
}
