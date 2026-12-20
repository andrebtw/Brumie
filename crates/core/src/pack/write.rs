// SPDX-License-Identifier: GPL-3.0-or-later
//! Pack writer, used by the packer tool and tests. Not part of the shipped core.

use alloc::vec::Vec;

use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha512};

use super::{MAGIC, SectionKind, VERSION};

/// Pack metadata: a manifest without its section table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackInfo {
    pub pack_id: alloc::string::String,
    pub build_date: u32,
    pub osm_date: u32,
    pub ban_date: u32,
    pub attribution: alloc::string::String,
}

const ALIGN: usize = 4096;

fn put_str(out: &mut Vec<u8>, s: &str) {
    let len = u16::try_from(s.len()).expect("string longer than 65535 bytes");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn align_up(n: usize) -> usize {
    n.div_ceil(ALIGN) * ALIGN
}

/// Builds a signed pack. Each section starts on a 4096-byte boundary.
///
/// # Panics
/// If `pack_id` or `attribution` is longer than 65535 bytes, or more than 16
/// sections are given.
pub fn write_pack(
    m: &PackInfo,
    sections: &[(SectionKind, &[u8])],
    key_id: u8,
    key: &SigningKey,
) -> Vec<u8> {
    assert!(sections.len() <= super::MAX_SECTIONS, "too many sections");
    let mut man = Vec::new();
    put_str(&mut man, &m.pack_id);
    man.extend_from_slice(&m.build_date.to_le_bytes());
    man.extend_from_slice(&m.osm_date.to_le_bytes());
    man.extend_from_slice(&m.ban_date.to_le_bytes());
    put_str(&mut man, &m.attribution);
    man.extend_from_slice(&(sections.len() as u16).to_le_bytes());
    // Section data starts after header + manifest + signature, aligned.
    let mut offset = align_up(16 + man.len() + sections.len() * (1 + 8 + 8 + 64) + 64);
    let mut placed = Vec::new();
    for (kind, data) in sections {
        man.push(*kind as u8);
        man.extend_from_slice(&(offset as u64).to_le_bytes());
        man.extend_from_slice(&(data.len() as u64).to_le_bytes());
        man.extend_from_slice(&Sha512::digest(data));
        placed.push((offset, *data));
        offset = align_up(offset + data.len());
    }
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.push(key_id);
    out.push(0);
    out.extend_from_slice(&(man.len() as u32).to_le_bytes());
    out.extend_from_slice(&man);
    let sig = key.sign(&out);
    out.extend_from_slice(&sig.to_bytes());
    for (off, data) in placed {
        out.resize(off, 0);
        out.extend_from_slice(data);
    }
    out
}
