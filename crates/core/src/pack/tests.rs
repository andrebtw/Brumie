// SPDX-License-Identifier: GPL-3.0-or-later
use alloc::string::String;
use alloc::vec::Vec;
use ed25519_dalek::SigningKey;

use super::*;
use crate::keys::TRUSTED_KEYS;

fn sk(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn pk(seed: u8) -> PublicKey {
    PublicKey(sk(seed).verifying_key().to_bytes())
}

fn info() -> PackInfo {
    PackInfo {
        pack_id: String::from("fr-base"),
        build_date: 20261220,
        osm_date: 20261218,
        ban_date: 0,
        attribution: String::from("© OpenStreetMap contributors"),
    }
}

fn data() -> Vec<u8> {
    (0..5000u32).map(|i| (i * 7) as u8).collect()
}

fn pack() -> Vec<u8> {
    write_pack(&info(), &[(SectionKind::MapTiles, &data())], 0, &sk(7))
}

#[test]
fn round_trip() {
    let bytes = pack();
    let p = Pack::open(&bytes, &[(0, pk(7))]).unwrap();
    p.verify_sections().unwrap();
    assert_eq!(p.section(SectionKind::MapTiles), Some(&data()[..]));
    assert_eq!(p.section(SectionKind::Routing), None);
    assert_eq!(p.key_id(), 0);
    let m = p.manifest();
    let i = info();
    assert_eq!(m.pack_id, i.pack_id);
    assert_eq!(m.build_date, i.build_date);
    assert_eq!(m.osm_date, i.osm_date);
    assert_eq!(m.ban_date, i.ban_date);
    assert_eq!(m.attribution, i.attribution);
    assert_eq!(m.sections.len(), 1);
}

#[test]
fn section_starts_aligned() {
    let bytes = write_pack(
        &info(),
        &[
            (SectionKind::MapTiles, &data()),
            (SectionKind::Search, b"xyz"),
        ],
        0,
        &sk(7),
    );
    let p = Pack::open(&bytes, &[(0, pk(7))]).unwrap();
    assert_eq!(p.manifest().sections.len(), 2);
    for e in &p.manifest().sections {
        assert_eq!(e.offset % 4096, 0);
    }
    p.verify_sections().unwrap();
}

#[test]
fn tampered_section_fails_hash() {
    let mut bytes = pack();
    let p = Pack::open(&bytes, &[(0, pk(7))]).unwrap();
    let off = p.manifest().sections[0].offset as usize;
    bytes[off + 10] ^= 1;
    let p = Pack::open(&bytes, &[(0, pk(7))]).unwrap();
    assert_eq!(
        p.verify_sections(),
        Err(PackError::SectionHashMismatch(SectionKind::MapTiles))
    );
}

#[test]
fn tampered_manifest_fails_signature() {
    let mut bytes = pack();
    bytes[16 + 2] ^= 1; // first byte of pack_id
    assert_eq!(
        Pack::open(&bytes, &[(0, pk(7))]).err(),
        Some(PackError::BadSignature)
    );
}

#[test]
fn unknown_key_id() {
    let bytes = pack();
    assert_eq!(
        Pack::open(&bytes, &[(1, pk(7))]).err(),
        Some(PackError::UnknownKey(0))
    );
}

#[test]
fn wrong_key() {
    let bytes = pack();
    assert_eq!(
        Pack::open(&bytes, &[(0, pk(8))]).err(),
        Some(PackError::BadSignature)
    );
}

#[test]
fn truncated_never_panics() {
    let bytes = pack();
    for n in 0..bytes.len().min(5000) {
        assert!(
            Pack::open(&bytes[..n], &[(0, pk(7))]).is_err(),
            "prefix {n}"
        );
    }
    // Cutting inside the section data is caught as out of bounds.
    let p = Pack::open(&bytes, &[(0, pk(7))]).unwrap();
    let off = p.manifest().sections[0].offset as usize;
    assert_eq!(
        Pack::open(&bytes[..off + 5], &[(0, pk(7))]).err(),
        Some(PackError::SectionOutOfBounds)
    );
}

#[test]
fn bad_magic_and_version() {
    let mut bytes = pack();
    bytes[0] = b'X';
    assert_eq!(
        Pack::open(&bytes, &[(0, pk(7))]).err(),
        Some(PackError::BadMagic)
    );
    let mut bytes = pack();
    bytes[8] = 2;
    assert_eq!(
        Pack::open(&bytes, &[(0, pk(7))]).err(),
        Some(PackError::UnsupportedVersion(2))
    );
}

#[test]
fn oversized_manifest_rejected() {
    let mut bytes = pack();
    bytes[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        Pack::open(&bytes, &[(0, pk(7))]).err(),
        Some(PackError::BadManifest)
    );
}

/// Build a signed pack from a hand-made manifest, to test manifest validation.
fn signed(man: &[u8]) -> Vec<u8> {
    use ed25519_dalek::Signer;
    let mut out = Vec::new();
    out.extend_from_slice(b"BRUMPACK");
    out.extend_from_slice(&1u16.to_le_bytes());
    out.push(0);
    out.push(0);
    out.extend_from_slice(&(man.len() as u32).to_le_bytes());
    out.extend_from_slice(man);
    let sig = sk(7).sign(&out);
    out.extend_from_slice(&sig.to_bytes());
    out
}

fn man_head() -> Vec<u8> {
    let mut m = Vec::new();
    m.extend_from_slice(&1u16.to_le_bytes());
    m.push(b'a');
    m.extend_from_slice(&[0; 12]);
    m.extend_from_slice(&0u16.to_le_bytes());
    m
}

fn entry(kind: u8) -> Vec<u8> {
    let mut e = alloc::vec![kind];
    e.extend_from_slice(&[0; 16]);
    e.extend_from_slice(&[0; 64]);
    e
}

#[test]
fn manifest_validation() {
    let t = [(0, pk(7))];
    // Valid empty manifest.
    let mut m = man_head();
    m.extend_from_slice(&0u16.to_le_bytes());
    assert!(Pack::open(&signed(&m), &t).is_ok());
    // Trailing byte.
    let mut x = m.clone();
    x.push(0);
    assert_eq!(
        Pack::open(&signed(&x), &t).err(),
        Some(PackError::BadManifest)
    );
    // Invalid UTF-8 in pack_id.
    let mut x = m.clone();
    x[2] = 0xff;
    assert_eq!(
        Pack::open(&signed(&x), &t).err(),
        Some(PackError::BadManifest)
    );
    // Unknown kind, duplicate kind, huge section count.
    let mut x = man_head();
    x.extend_from_slice(&1u16.to_le_bytes());
    x.extend_from_slice(&entry(9));
    assert_eq!(
        Pack::open(&signed(&x), &t).err(),
        Some(PackError::BadManifest)
    );
    let mut x = man_head();
    x.extend_from_slice(&2u16.to_le_bytes());
    x.extend_from_slice(&entry(1));
    x.extend_from_slice(&entry(1));
    assert_eq!(
        Pack::open(&signed(&x), &t).err(),
        Some(PackError::BadManifest)
    );
    let mut x = man_head();
    x.extend_from_slice(&60000u16.to_le_bytes());
    assert_eq!(
        Pack::open(&signed(&x), &t).err(),
        Some(PackError::BadManifest)
    );
    // Section whose offset + len overflows.
    let mut x = man_head();
    x.extend_from_slice(&1u16.to_le_bytes());
    let mut e = entry(1);
    e[1..9].copy_from_slice(&u64::MAX.to_le_bytes());
    e[9..17].copy_from_slice(&u64::MAX.to_le_bytes());
    x.extend_from_slice(&e);
    assert_eq!(
        Pack::open(&signed(&x), &t).err(),
        Some(PackError::SectionOutOfBounds)
    );
}

#[test]
fn error_messages() {
    use alloc::string::ToString;
    assert_eq!(
        PackError::UnknownKey(0).to_string(),
        "unknown signing key 0"
    );
    assert!(
        PackError::BadSignature
            .to_string()
            .contains("does not match")
    );
    assert!(
        PackError::SectionHashMismatch(SectionKind::MapTiles)
            .to_string()
            .contains("does not match")
    );
}

#[test]
fn trusted_keys_dev_free() {
    assert!(TRUSTED_KEYS.iter().all(|(id, _)| *id != 0));
}

/// Writes the committed fuzz seeds. Run with `BRUMIE_WRITE_FUZZ_SEEDS=1`.
#[test]
fn write_fuzz_seeds() {
    extern crate std;
    if std::env::var_os("BRUMIE_WRITE_FUZZ_SEEDS").is_none() {
        return;
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds/pack");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("one.bin"), pack()).unwrap();
    let two = write_pack(
        &info(),
        &[
            (SectionKind::MapTiles, &data()),
            (SectionKind::Search, b"xyz"),
        ],
        0,
        &sk(7),
    );
    std::fs::write(dir.join("two.bin"), two).unwrap();
}
