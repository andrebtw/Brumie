// SPDX-License-Identifier: GPL-3.0-or-later
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
    assert_eq!(pack.manifest().pack_id, "test");
    assert_eq!(pack.manifest().osm_date, 20261201);
    assert_eq!(pack.manifest().ban_date, 0);
    assert_eq!(pack.manifest().attribution, "© OpenStreetMap contributors");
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
    assert_eq!(pack.manifest().attribution, "© OpenStreetMap contributors");
    assert!(pack.section(SectionKind::MapTiles).is_some());
    assert!(pack.section(SectionKind::Routing).is_some());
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
