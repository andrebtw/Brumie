// SPDX-License-Identifier: GPL-3.0-or-later
//! PMTiles writer, only for tests and the fuzz harness. Not part of the shipped core.

use alloc::vec::Vec;

use super::{Compression, Entry, HEADER_LEN};
use crate::geo::{TileId, tile_hilbert_id};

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
    let root = compress(root, compression);
    let leaves = compress(leaves, compression);
    let root_off = HEADER_LEN as u64;
    let leaf_off = root_off + root.len() as u64;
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
        data_off + tile_data.len() as u64,
        0,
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
    h.extend_from_slice(&[1, c, c, tile_type, 0, 14]);
    for v in [-10_000_000i32, 400_000_000, 100_000_000, 500_000_000] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    h.push(0);
    h.extend_from_slice(&0i32.to_le_bytes());
    h.extend_from_slice(&0i32.to_le_bytes());
    debug_assert_eq!(h.len(), HEADER_LEN);
    h.extend_from_slice(&root);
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
