// SPDX-License-Identifier: GPL-3.0-or-later
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use brumie_core::atlas::{FontWeight, GlyphAtlas};
use brumie_core::geo::TileId;
use brumie_core::pack::{Pack, PublicKey, SectionKind};
use brumie_core::pmtiles::{Compression, write_pmtiles};

fn packer(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_brumie-packer"))
        .args(args)
        .output()
        .expect("run packer")
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("brumie-packer-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn keygen_then_wrap_roundtrip() {
    let dir = temp_dir("roundtrip");
    let keys = dir.join("keys");
    let out = packer(&["keygen", "--out", s(&keys), "--name", "t"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let secret = keys.join("t.secret");
    let public = keys.join("t.pub");
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&secret).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(std::fs::read(&secret).unwrap().len(), 32);
    let secret_before = std::fs::read(&secret).unwrap();
    let pubkey: [u8; 32] = std::fs::read(&public).unwrap().try_into().unwrap();

    // Refuses to overwrite an existing secret.
    let again = packer(&["keygen", "--out", s(&keys), "--name", "t"]);
    assert!(!again.status.success());
    assert_eq!(std::fs::read(&secret).unwrap().len(), 32);
    assert_eq!(std::fs::read(&secret).unwrap(), secret_before);

    let tiles = vec![(TileId { z: 0, x: 0, y: 0 }, b"tile-bytes".to_vec())];
    let pm = write_pmtiles(&tiles, Compression::Gzip);
    let pm_path = dir.join("in.pmtiles");
    std::fs::write(&pm_path, &pm).unwrap();
    let pack_path = dir.join("out.brumiepack");
    let out = packer(&[
        "wrap",
        "--pmtiles",
        s(&pm_path),
        "--pack-id",
        "test",
        "--osm-date",
        "20261201",
        "--key",
        s(&secret),
        "--key-id",
        "3",
        "--out",
        s(&pack_path),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let bytes = std::fs::read(&pack_path).unwrap();
    let pack = Pack::open(&bytes, &[(3, PublicKey(pubkey))]).expect("open");
    pack.verify_sections().expect("verify");
    assert_eq!(pack.section(SectionKind::MapTiles).unwrap(), &pm[..]);
    // Always an atlas, with at least the fixed glyph set.
    let atlas = GlyphAtlas::parse(pack.section(SectionKind::Atlas).expect("atlas")).unwrap();
    assert!(atlas.glyph(FontWeight::Bold, '€').is_some());
    assert_eq!(pack.manifest().pack_id, "test");
    assert_eq!(pack.manifest().osm_date, 20261201);
    assert_eq!(pack.manifest().ban_date, 0);
    assert_eq!(
        pack.manifest().attribution,
        "© OpenStreetMap contributors, © OpenMapTiles"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrap_rejects_non_pmtiles() {
    let dir = temp_dir("reject");
    let keys = dir.join("keys");
    assert!(
        packer(&["keygen", "--out", s(&keys), "--name", "t"])
            .status
            .success()
    );
    let bad = dir.join("bad.pmtiles");
    std::fs::write(&bad, b"this is not a pmtiles file at all").unwrap();
    let out = packer(&[
        "wrap",
        "--pmtiles",
        s(&bad),
        "--pack-id",
        "x",
        "--osm-date",
        "20261201",
        "--key",
        s(&keys.join("t.secret")),
        "--key-id",
        "0",
        "--out",
        s(&dir.join("o.brumiepack")),
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a PMTiles file"));
    assert!(!dir.join("o.brumiepack").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrap_rejects_tile_compression_core_cannot_decode() {
    let dir = temp_dir("tilecomp");
    let keys = dir.join("keys");
    assert!(
        packer(&["keygen", "--out", s(&keys), "--name", "t"])
            .status
            .success()
    );
    let tiles = vec![(TileId { z: 0, x: 0, y: 0 }, b"tile-bytes".to_vec())];
    let pm = write_pmtiles(&tiles, Compression::Gzip);
    // Byte 98 of the PMTiles v3 header is the tile compression: 3 Brotli, 4 Zstd,
    // 0 unknown. The directories stay gzip, so the file still opens.
    for (code, name) in [(3u8, "Brotli"), (4, "Zstd"), (0, "Unknown")] {
        let mut bad = pm.clone();
        bad[98] = code;
        let pm_path = dir.join(format!("{name}.pmtiles"));
        std::fs::write(&pm_path, &bad).unwrap();
        let out_path = dir.join(format!("{name}.brumiepack"));
        let out = packer(&[
            "wrap",
            "--pmtiles",
            s(&pm_path),
            "--pack-id",
            "x",
            "--osm-date",
            "20261201",
            "--key",
            s(&keys.join("t.secret")),
            "--key-id",
            "0",
            "--out",
            s(&out_path),
        ]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name} accepted");
        assert!(
            stderr.contains("unsupported tile compression") && stderr.contains(name),
            "stderr: {stderr}"
        );
        assert!(!out_path.exists(), "{name}: pack written");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrap_rejects_bad_osm_date() {
    let dir = temp_dir("date");
    let out = packer(&[
        "wrap",
        "--pmtiles",
        "x",
        "--pack-id",
        "x",
        "--osm-date",
        "2026-12",
        "--key",
        "k",
        "--key-id",
        "0",
        "--out",
        s(&dir.join("o")),
    ]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--osm-date"), "stderr: {stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn build(dir: &Path, bounds: &str) -> Output {
    // Key file does not exist: a valid build must get past bounds and fail on the key,
    // before Planetiler is ever launched.
    packer(&[
        "build",
        "--pbf",
        "x.pbf",
        &format!("--bounds={bounds}"),
        "--planetiler",
        "x.jar",
        "--pack-id",
        "x",
        "--osm-date",
        "20261201",
        "--key",
        s(&dir.join("missing.secret")),
        "--key-id",
        "0",
        "--out",
        s(&dir.join("o.brumiepack")),
    ])
}

#[test]
fn build_accepts_negative_longitudes() {
    let dir = temp_dir("neg");
    let out = build(&dir, "-4.5,47,-1,48");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(!err.contains("bounds"), "{err}");
    assert!(err.contains("missing.secret"), "{err}");
    // The space-separated form with a leading hyphen also parses.
    let out = packer(&[
        "build",
        "--pbf",
        "x",
        "--bounds",
        "-4.5,47,-1,48",
        "--planetiler",
        "x",
        "--pack-id",
        "x",
        "--osm-date",
        "20261201",
        "--key",
        s(&dir.join("missing.secret")),
        "--key-id",
        "0",
        "--out",
        s(&dir.join("o")),
    ]);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("unexpected argument"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn build_rejects_bad_bounds_without_echo() {
    let dir = temp_dir("bad");
    let out = build(&dir, "12.3456,67.8901,11.2233,45.6677");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("invalid --bounds"), "{err}");
    for n in ["12.3456", "67.8901", "11.2233", "45.6677"] {
        assert!(!err.contains(n), "{err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn committed_fixture_verifies_with_dev_key() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
    let bytes = std::fs::read(root.join("clermont.brumiepack")).unwrap();
    assert!(bytes.len() < 4_000_000);
    let key: [u8; 32] = std::fs::read(root.join("dev.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(key))]).expect("open");
    pack.verify_sections().expect("verify");
    assert_eq!(pack.manifest().pack_id, "clermont");
    assert_eq!(
        pack.manifest().attribution,
        "© OpenStreetMap contributors, © OpenMapTiles, Base Adresse Nationale"
    );
    assert!(pack.section(SectionKind::MapTiles).is_some());
    assert!(pack.section(SectionKind::Routing).is_some());
    assert!(pack.section(SectionKind::Search).is_some());
}

/// Keys and a small PMTiles file for the `wrap --routing` tests.
fn routing_inputs(dir: &Path) -> (PathBuf, [u8; 32], PathBuf) {
    let keys = dir.join("keys");
    assert!(
        packer(&["keygen", "--out", s(&keys), "--name", "t"])
            .status
            .success()
    );
    let pubkey: [u8; 32] = std::fs::read(keys.join("t.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    let tiles = vec![(TileId { z: 0, x: 0, y: 0 }, b"tile-bytes".to_vec())];
    let pm_path = dir.join("in.pmtiles");
    std::fs::write(&pm_path, write_pmtiles(&tiles, Compression::Gzip)).unwrap();
    (keys.join("t.secret"), pubkey, pm_path)
}

fn wrap_with_routing(dir: &Path, secret: &Path, pm: &Path, routing: &Path) -> Output {
    packer(&[
        "wrap",
        "--pmtiles",
        s(pm),
        "--routing",
        s(routing),
        "--pack-id",
        "test",
        "--osm-date",
        "20261201",
        "--key",
        s(secret),
        "--key-id",
        "0",
        "--out",
        s(&dir.join("o.brumiepack")),
    ])
}

#[test]
fn wrap_routing_puts_section_in_pack() {
    use brumie_core::routing::testgraph::TestGraph;
    let dir = temp_dir("routing");
    let (secret, pubkey, pm) = routing_inputs(&dir);
    let mut t = TestGraph::new();
    let a = t.node(2.1, 48.1);
    let b = t.node(2.102, 48.1);
    t.way(a, b);
    let section = t.build();
    let routing = dir.join("routing.bin");
    std::fs::write(&routing, &section).unwrap();

    let out = wrap_with_routing(&dir, &secret, &pm, &routing);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(dir.join("o.brumiepack")).unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(pubkey))]).expect("open");
    pack.verify_sections().expect("verify");
    assert!(pack.section(SectionKind::MapTiles).is_some());
    assert_eq!(pack.section(SectionKind::Routing).unwrap(), &section[..]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrap_rejects_non_routing_section() {
    let dir = temp_dir("badrouting");
    let (secret, _, pm) = routing_inputs(&dir);
    let routing = dir.join("routing.bin");
    std::fs::write(&routing, b"this is not a routing section").unwrap();
    let out = wrap_with_routing(&dir, &secret, &pm, &routing);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not a routing section"), "{err}");
    assert!(!dir.join("o.brumiepack").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pack with MapTiles and Routing sections signed with `secret` (key id 0),
/// and a Search section file.
fn add_search_inputs(dir: &Path) -> (PathBuf, [u8; 32], PathBuf, PathBuf) {
    use brumie_core::routing::testgraph::TestGraph;
    use brumie_packer::ban::BanRow;
    use brumie_packer::osm::places::OsmSearchData;
    let (secret, pubkey, pm) = routing_inputs(dir);
    let mut t = TestGraph::new();
    let a = t.node(2.1, 48.1);
    let b = t.node(2.102, 48.1);
    t.way(a, b);
    let routing = dir.join("routing.bin");
    std::fs::write(&routing, t.build()).unwrap();
    assert!(
        wrap_with_routing(dir, &secret, &pm, &routing)
            .status
            .success()
    );
    let row = BanRow {
        numero: 10,
        rep: String::new(),
        nom_voie: "Rue Blatin".into(),
        code_postal: "63000".into(),
        code_insee: "63113".into(),
        nom_commune: "Clermont-Ferrand".into(),
        lon: 2.1,
        lat: 48.1,
        nom_ld: String::new(),
    };
    let (section, _) = brumie_packer::search::build_search(&[row], &OsmSearchData::default());
    let search = dir.join("search.bin");
    std::fs::write(&search, section).unwrap();
    (secret, pubkey, dir.join("o.brumiepack"), search)
}

fn add_search(pack: &Path, search: &Path, secret: &Path, out: &Path) -> Output {
    packer(&[
        "add-search",
        "--pack",
        s(pack),
        "--search",
        s(search),
        "--ban-date",
        "20261220",
        "--key",
        s(secret),
        "--key-id",
        "0",
        "--out",
        s(out),
    ])
}

#[test]
fn add_search_keeps_other_sections() {
    let dir = temp_dir("addsearch");
    let (secret, pubkey, pack_in, search) = add_search_inputs(&dir);
    let out_path = dir.join("with-search.brumiepack");
    let out = add_search(&pack_in, &search, &secret, &out_path);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let trusted = [(0, PublicKey(pubkey))];
    let before = std::fs::read(&pack_in).unwrap();
    let before = Pack::open(&before, &trusted).expect("open input");
    let after = std::fs::read(&out_path).unwrap();
    let after = Pack::open(&after, &trusted).expect("open output");
    after.verify_sections().expect("verify");
    for k in [
        SectionKind::MapTiles,
        SectionKind::Routing,
        SectionKind::Atlas,
    ] {
        assert!(before.section(k).is_some(), "{k} in the input");
        assert_eq!(after.section(k), before.section(k), "{k} unchanged");
    }
    assert_eq!(
        after.section(SectionKind::Search).unwrap(),
        &std::fs::read(&search).unwrap()[..]
    );
    let m = after.manifest();
    assert_eq!(m.pack_id, "test");
    assert_eq!(m.osm_date, 20261201);
    assert_eq!(m.ban_date, 20261220);
    assert_eq!(
        m.attribution,
        "© OpenStreetMap contributors, © OpenMapTiles, Base Adresse Nationale"
    );

    // Running it again on the new pack replaces the Search section.
    let again = dir.join("again.brumiepack");
    assert!(
        add_search(&out_path, &search, &secret, &again)
            .status
            .success()
    );
    let bytes = std::fs::read(&again).unwrap();
    let p = Pack::open(&bytes, &trusted).expect("open again");
    // MapTiles, Routing, Atlas (wrap always adds one) and Search.
    assert_eq!(p.manifest().sections.len(), 4);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn add_search_rejects_pack_signed_with_other_key() {
    let dir = temp_dir("addsearch-key");
    let (_, _, pack_in, search) = add_search_inputs(&dir);
    let keys = dir.join("other");
    assert!(
        packer(&["keygen", "--out", s(&keys), "--name", "o"])
            .status
            .success()
    );
    let out_path = dir.join("with-search.brumiepack");
    let out = add_search(&pack_in, &search, &keys.join("o.secret"), &out_path);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("does not verify"), "{err}");
    assert!(!out_path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn add_search_rejects_non_search_section() {
    let dir = temp_dir("addsearch-bad");
    let (secret, _, pack_in, search) = add_search_inputs(&dir);
    std::fs::write(&search, b"not a search section").unwrap();
    let out_path = dir.join("with-search.brumiepack");
    let out = add_search(&pack_in, &search, &secret, &out_path);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not a search section"), "{err}");
    assert!(!out_path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrap_search_sets_ban_attribution() {
    let dir = temp_dir("wrapsearch");
    let (secret, pubkey, _, search) = add_search_inputs(&dir);
    let out_path = dir.join("w.brumiepack");
    let out = packer(&[
        "wrap",
        "--pmtiles",
        s(&dir.join("in.pmtiles")),
        "--search",
        s(&search),
        "--ban-date",
        "20261220",
        "--pack-id",
        "test",
        "--osm-date",
        "20261201",
        "--key",
        s(&secret),
        "--key-id",
        "0",
        "--out",
        s(&out_path),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&out_path).unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(pubkey))]).expect("open");
    pack.verify_sections().expect("verify");
    assert_eq!(
        pack.section(SectionKind::Search).unwrap(),
        &std::fs::read(&search).unwrap()[..]
    );
    assert_eq!(pack.manifest().ban_date, 20261220);
    assert_eq!(
        pack.manifest().attribution,
        "© OpenStreetMap contributors, © OpenMapTiles, Base Adresse Nationale"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ban_and_ban_date_go_together() {
    let common = [
        "--pbf",
        "x.pbf",
        "--bounds=2,45,3,46",
        "--planetiler",
        "x.jar",
        "--pack-id",
        "x",
        "--osm-date",
        "20261201",
        "--key",
        "missing.secret",
        "--key-id",
        "0",
        "--out",
        "o.brumiepack",
    ];
    for extra in [&["--ban", "a.csv.gz"][..], &["--ban-date", "20261220"][..]] {
        let mut args = vec!["build"];
        args.extend(common);
        args.extend(extra);
        let out = packer(&args);
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("required"), "{err}");
    }
    // Both given: gets past argument parsing and fails on the key.
    let mut args = vec!["build"];
    args.extend(common);
    args.extend(["--ban", "a.csv.gz", "b.csv.gz", "--ban-date", "20261220"]);
    let err = String::from_utf8_lossy(&packer(&args).stderr).into_owned();
    assert!(err.contains("missing.secret"), "{err}");
}

#[test]
fn no_middle_dot_in_the_section_or_attribution() {
    use brumie_core::search::SearchIndex;
    let dir = temp_dir("nodot");
    let (secret, pubkey, pack_in, search) = add_search_inputs(&dir);
    let out_path = dir.join("with-search.brumiepack");
    assert!(
        add_search(&pack_in, &search, &secret, &out_path)
            .status
            .success()
    );
    let bytes = std::fs::read(&out_path).unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(pubkey))]).expect("open");
    let section = pack.section(SectionKind::Search).unwrap();
    let index = SearchIndex::open(section).expect("search section opens");
    assert!(index.entry_count() >= 2, "commune and street");
    for id in 0..index.entry_count() {
        let e = index.entry(id).expect("entry");
        for text in [e.name, e.detail, e.street] {
            assert!(!text.contains('·'), "entry {id}");
        }
    }
    assert!(!pack.manifest().attribution.contains('·'));
    let _ = std::fs::remove_dir_all(&dir);
}
