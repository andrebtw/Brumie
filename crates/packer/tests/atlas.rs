// SPDX-License-Identifier: GPL-3.0-or-later
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use brumie_core::atlas::{FontWeight, GlyphAtlas, IconKind};
use brumie_core::pack::{Pack, PackInfo, PublicKey, SectionKind, write_pack};
use brumie_core::pmtiles::PmTiles;
use brumie_packer::atlas::{AtlasStats, build_atlas, label_chars};
use ed25519_dalek::SigningKey;

const WEIGHTS: [FontWeight; 2] = [FontWeight::SemiBold, FontWeight::Bold];

fn testdata(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name)
}

fn fixture_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| std::fs::read(testdata("clermont.brumiepack")).unwrap())
}

fn fixture() -> Pack<'static> {
    let key: [u8; 32] = std::fs::read(testdata("dev.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    Pack::open(fixture_bytes(), &[(0, PublicKey(key))]).expect("fixture opens")
}

fn fixture_chars() -> &'static BTreeSet<char> {
    static CHARS: OnceLock<BTreeSet<char>> = OnceLock::new();
    CHARS.get_or_init(|| {
        let pack = fixture();
        let pm = PmTiles::open(pack.section(SectionKind::MapTiles).unwrap()).unwrap();
        label_chars(&pm)
    })
}

/// The atlas of the fixture's label characters, built once.
fn fixture_atlas() -> &'static (GlyphAtlas, AtlasStats) {
    static ATLAS: OnceLock<(GlyphAtlas, AtlasStats)> = OnceLock::new();
    ATLAS.get_or_init(|| {
        let (bytes, stats) = build_atlas(fixture_chars()).expect("atlas builds");
        (GlyphAtlas::parse(&bytes).expect("atlas parses"), stats)
    })
}

#[test]
fn atlas_holds_every_label_char() {
    let chars = fixture_chars();
    assert!(chars.contains(&'é') && chars.contains(&'R'), "{chars:?}");
    let (atlas, stats) = fixture_atlas();
    assert!(stats.missing.is_empty(), "{:?}", stats.missing);
    for &c in chars {
        for w in WEIGHTS {
            assert!(atlas.glyph(w, c).is_some(), "{c:?} {w:?}");
        }
    }
    assert_eq!(stats.glyphs % 2, 0);
    assert_eq!(atlas.size(), (stats.width, stats.height));
}

#[test]
fn atlas_has_fixed_set_and_icons() {
    let (atlas, _) = fixture_atlas();
    for c in ['€', '·', 'É', 'œ', 'Œ', '’', '«', '»', ' ', '~']
        .into_iter()
        .chain('0'..='9')
    {
        for w in WEIGHTS {
            assert!(atlas.glyph(w, c).is_some(), "{c:?} {w:?}");
        }
    }
    for k in [
        IconKind::Fallback,
        IconKind::Disc,
        IconKind::Pharmacy,
        IconKind::Grocery,
        IconKind::Bakery,
        IconKind::Restaurant,
        IconKind::Fuel,
        IconKind::Parking,
    ] {
        let r = atlas.icon(k).unwrap_or_else(|| panic!("{k:?} missing"));
        // Every icon has some inside pixels.
        let (w, _) = atlas.size();
        let inside = (0..r.h).any(|y| {
            (0..r.w).any(|x| {
                atlas.pixels()[usize::from(r.y + y) * usize::from(w) + usize::from(r.x + x)] > 128
            })
        });
        assert!(inside, "{k:?} is empty");
    }
}

#[test]
fn kerning_is_extracted() {
    let (atlas, stats) = fixture_atlas();
    assert!(stats.kern_pairs > 0);
    let kerned = [('A', 'V'), ('T', 'o'), ('V', 'a')]
        .iter()
        .any(|&(a, b)| atlas.kerning(FontWeight::SemiBold, a, b) < 0.0);
    assert!(kerned);
}

#[test]
fn bold_is_wider() {
    let (atlas, _) = fixture_atlas();
    let m = |w| atlas.glyph(w, 'm').unwrap().advance;
    assert!(m(FontWeight::Bold) > m(FontWeight::SemiBold));
    assert!(m(FontWeight::SemiBold) > 10.0 && m(FontWeight::SemiBold) < 40.0);
}

#[test]
fn missing_chars_are_reported() {
    let chars: BTreeSet<char> = ['a', '漢'].into_iter().collect();
    let (bytes, stats) = build_atlas(&chars).expect("still builds");
    assert_eq!(stats.missing, vec!['漢']);
    let atlas = GlyphAtlas::parse(&bytes).unwrap();
    assert!(atlas.glyph(FontWeight::Bold, '漢').is_none());
    assert!(atlas.glyph(FontWeight::Bold, 'a').is_some());
}

#[test]
fn add_atlas_keeps_other_sections() {
    let dir = std::env::temp_dir().join(format!("brumie-packer-atlas-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Re-sign the fixture's sections with a test key the test can use.
    let src = fixture();
    let kinds = [
        SectionKind::MapTiles,
        SectionKind::Routing,
        SectionKind::Search,
    ];
    let sections: Vec<(SectionKind, &[u8])> = kinds
        .iter()
        .map(|&k| (k, src.section(k).unwrap()))
        .collect();
    let key = SigningKey::from_bytes(&[11; 32]);
    let info = PackInfo {
        pack_id: "clermont".into(),
        build_date: 20261227,
        osm_date: 20261220,
        ban_date: 20261225,
        attribution: "© OpenStreetMap contributors · © OpenMapTiles · Base Adresse Nationale"
            .into(),
    };
    let input = dir.join("in.brumiepack");
    std::fs::write(&input, write_pack(&info, &sections, 5, &key)).unwrap();
    let secret = dir.join("k.secret");
    std::fs::write(&secret, key.to_bytes()).unwrap();
    let output = dir.join("out.brumiepack");

    let run = Command::new(env!("CARGO_BIN_EXE_brumie-packer"))
        .args(["add-atlas", "--pack"])
        .arg(&input)
        .arg("--key")
        .arg(&secret)
        .args(["--key-id", "5", "--out"])
        .arg(&output)
        .output()
        .expect("run packer");
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );

    let bytes = std::fs::read(&output).unwrap();
    let public = PublicKey(key.verifying_key().to_bytes());
    let out = Pack::open(&bytes, &[(5, public)]).expect("output opens");
    out.verify_sections().expect("output verifies");
    for (k, data) in &sections {
        assert_eq!(out.section(*k).unwrap(), *data, "{k:?}");
    }
    let m = out.manifest();
    assert_eq!(
        (
            m.pack_id.as_str(),
            m.osm_date,
            m.ban_date,
            m.attribution.as_str()
        ),
        (
            info.pack_id.as_str(),
            info.osm_date,
            info.ban_date,
            info.attribution.as_str()
        )
    );
    let atlas = GlyphAtlas::parse(out.section(SectionKind::Atlas).expect("atlas section"))
        .expect("atlas parses");
    assert!(atlas.glyph(FontWeight::SemiBold, 'é').is_some());

    // Running it again replaces the Atlas section instead of adding one.
    let again = dir.join("again.brumiepack");
    let run = Command::new(env!("CARGO_BIN_EXE_brumie-packer"))
        .args(["add-atlas", "--pack"])
        .arg(&output)
        .arg("--key")
        .arg(&secret)
        .args(["--key-id", "5", "--out"])
        .arg(&again)
        .output()
        .expect("run packer");
    assert!(run.status.success());
    let bytes2 = std::fs::read(&again).unwrap();
    let out2 = Pack::open(&bytes2, &[(5, public)]).unwrap();
    assert_eq!(out2.manifest().sections.len(), 4);
    assert_eq!(
        out2.section(SectionKind::Atlas),
        out.section(SectionKind::Atlas)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
