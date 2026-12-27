// SPDX-License-Identifier: GPL-3.0-or-later
extern crate std;

use alloc::vec;
use alloc::vec::Vec;

use super::*;
use crate::pack::{Pack, PublicKey, SectionKind};

fn g(x: u16, adv: f32) -> GlyphInfo {
    GlyphInfo {
        rect: Rect {
            x,
            y: 2,
            w: 8,
            h: 10,
        },
        left: -1,
        top: 9,
        advance: adv,
    }
}

fn parts() -> AtlasParts {
    let mut glyphs = Vec::new();
    for (w, base) in [(FontWeight::SemiBold, 0), (FontWeight::Bold, 24)] {
        for (i, c) in ['A', 'V', 'é'].into_iter().enumerate() {
            glyphs.push((w, c, g(base + i as u16 * 8, 17.5 + i as f32)));
        }
    }
    AtlasParts {
        width: 64,
        height: 32,
        pixels: (0..64 * 32).map(|i| (i % 251) as u8).collect(),
        glyphs,
        kerning: vec![
            (FontWeight::SemiBold, 'A', 'V', -1.5),
            (FontWeight::Bold, 'A', 'V', -2.25),
        ],
        icons: vec![
            (
                IconKind::Disc,
                Rect {
                    x: 0,
                    y: 20,
                    w: 20,
                    h: 12,
                },
            ),
            (
                IconKind::Fuel,
                Rect {
                    x: 40,
                    y: 20,
                    w: 20,
                    h: 12,
                },
            ),
        ],
    }
}

#[test]
fn round_trip() {
    let p = parts();
    let a = GlyphAtlas::parse(&write_atlas(&p)).unwrap();
    assert_eq!(a.size(), (64, 32));
    assert_eq!(a.pixels(), &p.pixels[..]);
    for (w, c, info) in &p.glyphs {
        assert_eq!(a.glyph(*w, *c), Some(info));
    }
    assert_eq!(a.glyph(FontWeight::Bold, 'Z'), None);
    assert_eq!(a.kerning(FontWeight::SemiBold, 'A', 'V'), -1.5);
    assert_eq!(a.kerning(FontWeight::Bold, 'A', 'V'), -2.25);
    assert_eq!(a.kerning(FontWeight::Bold, 'V', 'A'), 0.0);
    assert_eq!(a.icon(IconKind::Fuel), Some(p.icons[1].1));
    assert_eq!(a.icon(IconKind::Disc), Some(p.icons[0].1));
    assert_eq!(a.icon(IconKind::Parking), None);
}

const HEADER_LEN: usize = 22;

/// Offsets into the first glyph, kern and icon records of `parts()`.
const GLYPH0: usize = HEADER_LEN;
const KERN0: usize = HEADER_LEN + 6 * GLYPH_LEN;
const ICON0: usize = KERN0 + 2 * KERN_LEN;

fn patched(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut b = write_atlas(&parts());
    f(&mut b);
    b
}

#[test]
fn rejects_bad_tables() {
    let bad = |b: Vec<u8>| assert_eq!(GlyphAtlas::parse(&b).err(), Some(AtlasError::BadTable));
    // Unsorted glyphs: swap the codepoints of the first two records.
    bad(patched(|b| {
        let (a, c) = (GLYPH0 + 1, GLYPH0 + GLYPH_LEN + 1);
        for i in 0..4 {
            b.swap(a + i, c + i);
        }
    }));
    // Duplicate glyph.
    bad(patched(|b| {
        let (a, c) = (GLYPH0 + 1, GLYPH0 + GLYPH_LEN + 1);
        for i in 0..4 {
            b[c + i] = b[a + i];
        }
    }));
    // Duplicate kern pair.
    bad(patched(|b| {
        let (a, c) = (KERN0, KERN0 + KERN_LEN);
        for i in 0..KERN_LEN - 2 {
            b[c + i] = b[a + i];
        }
    }));
    // Glyph rect past the edge (x = 60, w = 8).
    bad(patched(|b| {
        b[GLYPH0 + 5..GLYPH0 + 7].copy_from_slice(&60u16.to_le_bytes())
    }));
    // Icon rect past the edge.
    bad(patched(|b| {
        b[ICON0 + 5..ICON0 + 7].copy_from_slice(&65u16.to_le_bytes())
    }));
    // Weight 2.
    bad(patched(|b| b[GLYPH0] = 2));
    // Icon kind 9.
    bad(patched(|b| b[ICON0 + ICON_LEN] = 9));
    // Surrogate codepoint.
    bad(patched(|b| {
        b[GLYPH0 + 1..GLYPH0 + 5].copy_from_slice(&0xD800u32.to_le_bytes())
    }));
    // Surrogate in a kern pair.
    bad(patched(|b| {
        b[KERN0 + 1..KERN0 + 5].copy_from_slice(&0xD800u32.to_le_bytes())
    }));
}

#[test]
fn rejects_bad_pixels() {
    let p = parts();

    let with_stream = |pixels: &[u8]| {
        let mut b = write_atlas(&p);
        let start = ICON0 + 2 * ICON_LEN;
        b.truncate(start);
        b.extend_from_slice(&miniz_oxide::deflate::compress_to_vec_zlib(pixels, 6));
        b
    };
    let n = 64 * 32;
    assert!(GlyphAtlas::parse(&with_stream(&vec![7; n])).is_ok());
    for len in [n - 1, n + 1] {
        assert_eq!(
            GlyphAtlas::parse(&with_stream(&vec![7; len])).err(),
            Some(AtlasError::BadPixels)
        );
    }
    // Garbage instead of a stream.
    let mut b = with_stream(&vec![7; n]);
    b.truncate(ICON0 + 2 * ICON_LEN);
    b.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef, 1, 2, 3]);
    assert_eq!(GlyphAtlas::parse(&b).err(), Some(AtlasError::BadPixels));
    // Trailing byte after a valid stream.
    let mut b = write_atlas(&p);
    b.push(0);
    assert_eq!(GlyphAtlas::parse(&b).err(), Some(AtlasError::BadPixels));
}

#[test]
fn rejects_oversized_header() {
    let hdr = |b: &mut Vec<u8>, off: usize, v: &[u8]| b[off..off + v.len()].copy_from_slice(v);
    let bad = |b: Vec<u8>| assert_eq!(GlyphAtlas::parse(&b).err(), Some(AtlasError::BadHeader));
    bad(patched(|b| hdr(b, 8, &4096u16.to_le_bytes())));
    bad(patched(|b| hdr(b, 10, &0u16.to_le_bytes())));
    bad(patched(|b| hdr(b, 12, &(MAX_GLYPHS + 1).to_le_bytes())));
    bad(patched(|b| hdr(b, 12, &u32::MAX.to_le_bytes())));
    bad(patched(|b| hdr(b, 16, &(MAX_KERN_PAIRS + 1).to_le_bytes())));
    bad(patched(|b| hdr(b, 20, &9u16.to_le_bytes())));
    // A count within the caps but far past the bytes present.
    let b = patched(|b| hdr(b, 12, &MAX_GLYPHS.to_le_bytes()));
    assert_eq!(GlyphAtlas::parse(&b).err(), Some(AtlasError::Truncated));
}

#[test]
fn every_truncation_is_an_error() {
    let b = write_atlas(&parts());
    for n in 0..b.len() {
        assert!(GlyphAtlas::parse(&b[..n]).is_err(), "prefix {n}");
    }
}

#[test]
fn bad_magic_and_version() {
    let mut b = write_atlas(&parts());
    b[4] = 2;
    assert_eq!(
        GlyphAtlas::parse(&b).err(),
        Some(AtlasError::UnsupportedVersion(2))
    );
    b[0] = b'X';
    assert_eq!(GlyphAtlas::parse(&b).err(), Some(AtlasError::BadMagic));
}

#[test]
fn test_monospace_covers_latin() {
    let a = GlyphAtlas::test_monospace(16.0);
    for w in [FontWeight::SemiBold, FontWeight::Bold] {
        for c in ['\u{20}', 'a', 'é', '\u{24F}'] {
            assert_eq!(a.glyph(w, c).unwrap().advance, 16.0);
        }
        assert!(a.glyph(w, '\u{250}').is_none());
        assert!(a.glyph(w, '\u{1F}').is_none());
    }
    assert!(a.icon(IconKind::Fallback).is_some() && a.icon(IconKind::Parking).is_some());
    assert_eq!(a.pixels().len(), 1);
}

#[test]
fn atlas_section_kind_is_known() {
    use ed25519_dalek::SigningKey;
    let sk = SigningKey::from_bytes(&[7; 32]);
    let section = write_atlas(&parts());
    let info = crate::pack::PackInfo {
        pack_id: "fr-base".into(),
        build_date: 1,
        osm_date: 1,
        ban_date: 0,
        attribution: "x".into(),
    };
    let file = crate::pack::write_pack(&info, &[(SectionKind::Atlas, &section)], 0, &sk);
    let pack = Pack::open(&file, &[(0, PublicKey(sk.verifying_key().to_bytes()))]).unwrap();
    pack.verify_sections().unwrap();
    let s = pack.section(SectionKind::Atlas).unwrap();
    assert_eq!(s, &section[..]);
    assert!(GlyphAtlas::parse(s).is_ok());
    assert_eq!(alloc::format!("{}", SectionKind::Atlas), "glyph atlas");
}

/// Writes the committed fuzz seeds. Run with
/// `cargo test -p brumie-core atlas::tests::write_atlas_seeds -- --ignored`.
#[test]
#[ignore]
fn write_atlas_seeds() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds/atlas");
    std::fs::create_dir_all(&dir).unwrap();
    let tiny = AtlasParts {
        width: 4,
        height: 4,
        pixels: vec![128; 16],
        glyphs: vec![(FontWeight::SemiBold, 'A', g(0, 17.5))],
        kerning: Vec::new(),
        icons: vec![(
            IconKind::Fallback,
            Rect {
                x: 0,
                y: 0,
                w: 4,
                h: 4,
            },
        )],
    };
    std::fs::write(dir.join("tiny.bin"), write_atlas(&tiny)).unwrap();
    std::fs::write(dir.join("kerning.bin"), write_atlas(&parts())).unwrap();
}
