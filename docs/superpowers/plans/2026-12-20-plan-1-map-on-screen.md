# Plan 1: Map on Screen — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a signed map pack for Puy-de-Dôme from OSM and show it in a desktop viewer window (pan, zoom, day/night), drawn by the wgpu renderer.

**Architecture:** `brumie-core` (`no_std` + `alloc`) reads signed pack files, PMTiles v3 and Mapbox Vector Tiles from byte slices, and holds the projection, camera and style. `brumie-packer` runs Planetiler on an OSM extract and wraps its PMTiles output in a signed pack. `brumie-render-wgpu` tessellates tiles and draws them. `brumie-viewer` is a winit window that opens a pack, checks its signature and shows the map.

**Tech Stack:** Rust 2024 edition workspace; core: `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2`; renderer: `wgpu`, `lyon`; viewer: `winit`, `glyphon`, `memmap2`; packer: `clap`, `rand_core`; Planetiler (Java 21) for map tiles; lavapipe (`vulkan-swrast`) for reference-image tests.

**Spec:** `docs/superpowers/specs/2026-12-19-v0.1-build-design.md` (§3, §5, §9, §11) and `CLAUDE.md`. Plan 1 of 5 (map on screen → routing → search → Android app → hazards).

## Global Constraints

- Every source file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`; every `Cargo.toml` has `license = "GPL-3.0-or-later"`.
- `brumie-core` is `#![no_std]` with `extern crate alloc;`, and must build for `riscv32imafc-unknown-none-elf` (ESP32-P4 class). No `std`, filesystem, threads or GPU in core.
- Core dependencies are limited to `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2`. Any other core crate needs the user's approval first.
- Every dependency licence is GPLv3-compatible (MIT, Apache-2.0, BSD, MPL-2.0, Zlib, LGPL-3.0, GPL-3.0).
- Never log or print coordinates, even in debug output. Errors may name a tile id or section, never a lon/lat.
- All parsing of pack, PMTiles and MVT data treats input as untrusted: no panics, hard size limits, a fuzz target per parser.
- No unbounded allocation in the render loop: tile caches have fixed capacity.
- OSM attribution `© OpenStreetMap contributors` is visible on every map screen, including the viewer.
- Night background is graphite `#111418`, never pure black.

## Review Focus

1. **Truncated or partly downloaded files** (pack, PMTiles, MVT): expect a clear error, never a panic or out-of-bounds slice. → Tests in Tasks 3, 4, 5.
2. **Decompression bombs** (a small gzip tile that inflates to gigabytes): expect a `TooLarge` error at the limit. → Task 4.
3. **Tampered or wrongly signed packs** (one byte changed in a section, unknown key id, valid signature from an untrusted key): expect rejection with a reason the viewer shows. → Tasks 5 and 9.
4. **Zooming past the pack's max zoom**: expect the max-zoom tiles to be scaled up (overzoom), not a blank map. → Task 7.
5. **Degenerate geometry** (rings with fewer than 3 points, zero-area polygons, zero-length lines, coordinates far outside the tile extent): expect them to be skipped or clamped, no crash, no tessellator error aborting the tile. → Tasks 3 and 8.

---

### Prerequisites (user, once)

- Boot bare metal (RTX 2080 Ti, 32 GB). The viewer uses the NVIDIA Vulkan driver; tests use lavapipe.
- `sudo pacman -S vulkan-swrast` (lavapipe).
- `rustup target add riscv32imafc-unknown-none-elf`
- `rustup toolchain install nightly && cargo install cargo-fuzz` (fuzzing only).

---

### Task 1: Workspace and core skeleton

**Files:**
- Create: `Cargo.toml` (workspace), `rust-toolchain.toml`, `.gitignore`, `crates/core/Cargo.toml`, `crates/core/src/lib.rs`
- Modify: `CLAUDE.md` (Commands section)

**Interfaces:**
- Produces: workspace members `crates/core` (package `brumie-core`), later `crates/packer`, `crates/render-wgpu`, `crates/viewer`. Core features: `write` (pack writing and signing, used by packer), `test-util` (MVT/PMTiles encoders for tests).

- [ ] **Step 1:** Workspace `Cargo.toml` with `resolver = "3"`, shared `[workspace.package]` (`edition = "2024"`, `license = "GPL-3.0-or-later"`), members `crates/*`. `rust-toolchain.toml` pins stable `1.99` with targets `riscv32imafc-unknown-none-elf`. `.gitignore`: `target/`, `data/`, `keys/*.secret`, `*.pmtiles` outside `testdata/`.
- [ ] **Step 2:** `crates/core/src/lib.rs`: `#![no_std]`, `extern crate alloc;`, `#![forbid(unsafe_code)]`, with an empty `pub mod geo;` placeholder file so later tasks add to it.
- [ ] **Step 3:** Verify:
  - `cargo test --workspace` → passes (0 tests).
  - `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf` → builds.
  - `cargo clippy --workspace -- -D warnings` → clean.
- [ ] **Step 4:** Fill the CLAUDE.md "Commands" section with those three commands plus `cargo fmt --check` and `cargo +nightly fuzz run <target> -- -max_total_time=60` (from `crates/core`).
- [ ] **Step 5:** Commit `chore: cargo workspace and no_std core skeleton`.

---

### Task 2: Projection and tile math

**Files:**
- Create: `crates/core/src/geo.rs`
- Test: inline `#[cfg(test)] mod tests` in the same file (core tests run on the host with `std` available to the test harness only)

**Interfaces:**
- Produces:
  - `pub struct LonLat { pub lon: f64, pub lat: f64 }`
  - `pub struct WorldPoint { pub x: f64, pub y: f64 }` (Web Mercator, both in `0.0..=1.0`, y pointing down)
  - `pub struct TileId { pub z: u8, pub x: u32, pub y: u32 }` (derive `Copy, Eq, Hash, Ord, Debug`)
  - `pub fn project(p: LonLat) -> WorldPoint` (clamps lat to ±85.051_128_78)
  - `pub fn unproject(p: WorldPoint) -> LonLat`
  - `pub fn tile_containing(p: WorldPoint, z: u8) -> TileId` (clamps to valid range)
  - `pub fn tile_origin(t: TileId) -> WorldPoint` and `pub fn tile_size(z: u8) -> f64`
  - `pub fn tile_hilbert_id(t: TileId) -> u64` (PMTiles v3 tile id)

- [ ] **Step 1: Failing tests**

```rust
#[test] fn origin_projects_to_center() { let w = project(LonLat{lon:0.0,lat:0.0}); assert!((w.x-0.5).abs()<1e-12 && (w.y-0.5).abs()<1e-12); }
#[test] fn round_trip_clermont() { let p = LonLat{lon:3.0863,lat:45.7772}; let q = unproject(project(p)); assert!((p.lon-q.lon).abs()<1e-9 && (p.lat-q.lat).abs()<1e-9); }
#[test] fn polar_lat_is_clamped() { assert!(project(LonLat{lon:0.0,lat:89.9}).y >= 0.0); assert!(project(LonLat{lon:0.0,lat:-89.9}).y <= 1.0); }
#[test] fn tile_containing_edges() { assert_eq!(tile_containing(WorldPoint{x:1.0,y:1.0},2), TileId{z:2,x:3,y:3}); assert_eq!(tile_containing(WorldPoint{x:-0.1,y:0.0},2), TileId{z:2,x:0,y:0}); }
#[test] fn hilbert_ids_match_pmtiles_spec() {
    assert_eq!(tile_hilbert_id(TileId{z:0,x:0,y:0}), 0);
    assert_eq!(tile_hilbert_id(TileId{z:1,x:0,y:0}), 1);
    assert_eq!(tile_hilbert_id(TileId{z:1,x:0,y:1}), 2);
    assert_eq!(tile_hilbert_id(TileId{z:1,x:1,y:1}), 3);
    assert_eq!(tile_hilbert_id(TileId{z:1,x:1,y:0}), 4);
    assert_eq!(tile_hilbert_id(TileId{z:2,x:0,y:0}), 5);
    assert_eq!(tile_hilbert_id(TileId{z:12,x:3423,y:1763}), 19_078_479); // PMTiles spec test vector
}
```

- [ ] **Step 2:** `cargo test -p brumie-core geo` → FAIL (missing items).
- [ ] **Step 3:** Implement in `geo.rs` using `libm` (`log`, `tan`, `atan`, `sinh`, `floor`). Hilbert id = sum of `4^i` for `i < z` plus the Hilbert index of (x, y) at order z, per https://github.com/protomaps/PMTiles/blob/main/spec/v3/spec.md. Add `libm = "0.2"` to core.
- [ ] **Step 4:** `cargo test -p brumie-core geo` → PASS; riscv build still passes.
- [ ] **Step 5:** Commit `feat(core): web mercator projection and tile ids`.

---

### Task 3: Mapbox Vector Tile decoder

**Files:**
- Create: `crates/core/src/mvt/mod.rs`, `crates/core/src/mvt/pbf.rs` (minimal protobuf reader), `crates/core/src/mvt/encode.rs` (`#[cfg(any(test, feature = "test-util"))]`)
- Create: `crates/core/fuzz/fuzz_targets/mvt.rs` (+ `crates/core/fuzz/Cargo.toml`)

**Interfaces:**
- Produces:
  - `pub fn decode(bytes: &[u8]) -> Result<Tile, MvtError>`
  - `pub struct Tile { pub layers: Vec<Layer> }`
  - `pub struct Layer { pub name: String, pub extent: u32, pub keys: Vec<String>, pub values: Vec<Value>, pub features: Vec<Feature> }`
  - `pub struct Feature { pub id: Option<u64>, pub kind: GeomType, pub tags: Vec<u32>, pub geometry: Vec<u32> }`
  - `pub enum GeomType { Unknown, Point, LineString, Polygon }`
  - `pub enum Value { String(String), Float(f32), Double(f64), Int(i64), Uint(u64), Bool(bool) }`
  - `impl Layer { pub fn tag(&self, f: &Feature, key: &str) -> Option<&Value> }`
  - `pub fn decode_geometry(kind: GeomType, cmds: &[u32]) -> Result<Geometry, MvtError>`
  - `pub enum Geometry { Points(Vec<[i32; 2]>), Lines(Vec<Vec<[i32; 2]>>), Polygons(Vec<Polygon>) }`, `pub struct Polygon { pub exterior: Vec<[i32; 2]>, pub holes: Vec<Vec<[i32; 2]>> }`
  - `pub enum MvtError { Truncated, BadWireType, BadVarint, BadUtf8, BadCommand, BadTagIndex, TooLarge }`
  - test-util: `pub fn encode(tile: &Tile) -> Vec<u8>` and `pub fn encode_geometry(g: &Geometry) -> Vec<u32>`
- Limits (constants in `mvt/mod.rs`): `MAX_LAYERS = 64`, `MAX_FEATURES_PER_LAYER = 200_000`, `MAX_COORDS_PER_TILE = 2_000_000`.

- [ ] **Step 1: Failing tests** in `mvt/mod.rs`:
  - `round_trip_layers_tags_and_geometry`: build a `Tile` with layer `"transportation"` (extent 4096), one LineString feature tagged `class = "primary"`, one Polygon feature in layer `"water"`; `decode(&encode(&t))` equals `t`, and `layer.tag(f, "class") == Some(&Value::String("primary".into()))`.
  - `polygon_holes_by_winding`: an exterior ring (clockwise in y-down tile coords, positive shoelace area) followed by a counter-clockwise ring decodes to one `Polygon` with one hole; a second clockwise ring starts a second polygon.
  - `degenerate_rings_are_dropped`: a ring with 2 points and a zero-area ring are left out of the result without error.
  - `truncated_input_errors`: for every prefix `bytes[..n]` of a valid tile with `n < len`, `decode` returns `Err` or `Ok` and never panics.
  - `bad_tag_index_errors`: a feature tag index beyond `keys.len()` → `Err(MvtError::BadTagIndex)`.
- [ ] **Step 2:** `cargo test -p brumie-core mvt --features test-util` → FAIL.
- [ ] **Step 3:** Implement the protobuf reader (varint, zigzag, wire types 0/1/2/5 only) and decoder per the MVT 2.1 spec. Geometry: MoveTo=1, LineTo=2, ClosePath=7; command integer `id | count << 3`; parameters zigzag-encoded deltas. Classify rings by the sign of the shoelace area. Check limits as you go and return `TooLarge`.
- [ ] **Step 4:** Tests PASS. Add the `mvt` fuzz target (`decode` then `decode_geometry` on every feature). Run `cargo +nightly fuzz run mvt -- -max_total_time=60` → no crashes.
- [ ] **Step 5:** Commit `feat(core): mapbox vector tile decoder`.

---

### Task 4: PMTiles v3 reader

**Files:**
- Create: `crates/core/src/pmtiles/mod.rs`, `crates/core/src/pmtiles/gzip.rs`, `crates/core/src/pmtiles/write.rs` (`#[cfg(any(test, feature = "test-util"))]`)
- Create: `crates/core/fuzz/fuzz_targets/pmtiles.rs`

**Interfaces:**
- Consumes: `TileId`, `tile_hilbert_id` (Task 2).
- Produces:
  - `pub struct PmTiles<'a>` with `pub fn open(bytes: &'a [u8]) -> Result<Self, PmError>`, `pub fn header(&self) -> &Header`, `pub fn tile(&self, t: TileId) -> Result<Option<Vec<u8>>, PmError>` (returns decompressed MVT bytes)
  - `pub struct Header { pub min_zoom: u8, pub max_zoom: u8, pub bounds: (LonLat, LonLat), pub center: LonLat, pub center_zoom: u8, pub tile_type: TileType, pub tile_compression: Compression, pub internal_compression: Compression, … offsets/lengths }`
  - `pub enum Compression { Unknown, None, Gzip, Brotli, Zstd }`, `pub enum TileType { Unknown, Mvt, Png, Jpeg, Webp, Avif }`
  - `pub enum PmError { BadMagic, UnsupportedVersion(u8), Truncated, UnsupportedCompression, BadDirectory, Decompress, TooLarge, NotVectorTiles }`
  - `pub(crate) fn gunzip(data: &[u8], limit: usize) -> Result<Vec<u8>, PmError>`
  - test-util: `pub fn write_pmtiles(tiles: &[(TileId, Vec<u8>)], compression: Compression) -> Vec<u8>` (root directory only, sorted by tile id)
- Limits: `MAX_TILE_BYTES = 4 * 1024 * 1024` decompressed, `MAX_DIRECTORY_BYTES = 16 * 1024 * 1024`, max directory depth 4.

- [ ] **Step 1: Failing tests:**
  - `reads_tiles_uncompressed_and_gzip`: write 3 tiles at z0, z1 and z14 with `Compression::None` and with `Gzip`; `open` then `tile(id)` returns each original body; a missing tile returns `Ok(None)`.
  - `run_length_entries`: a directory entry with `run_length = 4` serves the same bytes for 4 consecutive tile ids.
  - `leaf_directories`: a hand-built file whose root entry points to a leaf directory (run_length 0) resolves tiles through the leaf.
  - `gzip_bomb_is_rejected`: a gzip stream of 10 MiB of zeros → `tile()` returns `Err(PmError::TooLarge)`.
  - `truncated_never_panics`: every prefix of a valid file → `open`/`tile` return `Err`, never panic.
  - `rejects_raster`: `tile_type = Png` → `open` returns `Err(PmError::NotVectorTiles)`.
- [ ] **Step 2:** `cargo test -p brumie-core pmtiles --features test-util` → FAIL.
- [ ] **Step 3:** Implement per the PMTiles v3 spec (127-byte header, magic `PMTiles`, version 3; directories = varint count, delta tile ids, run lengths, lengths, offsets where 0 means "previous offset + previous length"). `miniz_oxide` has no gzip framing: `gunzip` parses the gzip header (magic `1f 8b`, method 8, flags FEXTRA/FNAME/FCOMMENT/FHCRC) and inflates the raw deflate body with `miniz_oxide::inflate::decompress_to_vec_with_limit`. Parse the root directory once in `open` and keep it; decode leaf directories on lookup. Add `miniz_oxide = { version = "0.8", default-features = false, features = ["with-alloc"] }`.
- [ ] **Step 4:** Tests PASS; fuzz target `pmtiles` (open + look up 32 tile ids derived from the input) runs 60 s clean; riscv build passes.
- [ ] **Step 5:** Commit `feat(core): pmtiles v3 reader with bounded gzip`.

---

### Task 5: Signed pack container

**Files:**
- Create: `crates/core/src/pack/mod.rs` (reader + verify), `crates/core/src/pack/write.rs` (`#[cfg(feature = "write")]`), `crates/core/src/keys.rs`
- Create: `crates/core/fuzz/fuzz_targets/pack.rs`

**Interfaces:**
- Produces:
  - `pub struct PublicKey(pub [u8; 32]);` and in `keys.rs`: `pub const TRUSTED_KEYS: &[(u8, PublicKey)] = &[];` (production keys added when generated; key id 0 is reserved for development keys and never added here)
  - `pub enum SectionKind { MapTiles = 1, Routing = 2, Search = 3 }`
  - `pub struct Manifest { pub pack_id: String, pub build_date: u32, pub osm_date: u32, pub ban_date: u32, pub attribution: String, pub sections: Vec<SectionEntry> }` (dates as `yyyymmdd`, `ban_date = 0` when absent)
  - `pub struct SectionEntry { pub kind: SectionKind, pub offset: u64, pub len: u64, pub sha512: [u8; 64] }`
  - `pub struct Pack<'a>`: `pub fn open(bytes: &'a [u8], trusted: &[(u8, PublicKey)]) -> Result<Self, PackError>` (checks magic, version, key, signature and section bounds; not hashes), `pub fn verify_sections(&self) -> Result<(), PackError>` (full SHA-512 of every section; run at install), `pub fn manifest(&self) -> &Manifest`, `pub fn section(&self, k: SectionKind) -> Option<&'a [u8]>`, `pub fn key_id(&self) -> u8`
  - `pub enum PackError { BadMagic, UnsupportedVersion(u16), Truncated, UnknownKey(u8), BadSignature, BadManifest, SectionOutOfBounds, SectionHashMismatch(SectionKind) }` with `impl Display` giving short user-facing reasons ("signature does not match", "unknown signing key 7", …)
  - write: `pub fn write_pack(m: &PackInfo, sections: &[(SectionKind, &[u8])], key_id: u8, key: &ed25519_dalek::SigningKey) -> Vec<u8>` where `PackInfo` is `Manifest` without `sections`
- File layout (all integers little-endian):

```
0    magic   b"BRUMPACK"
8    u16     format version = 1
10   u8      key id
11   u8      reserved = 0
12   u32     manifest length M
16   M bytes manifest: string = u16 len + UTF-8; u32 dates;
             u16 section count; per section: u8 kind, u64 offset, u64 len, [u8;64] sha512
16+M 64 bytes Ed25519 signature over bytes [0, 16+M)
...  section data, each section starting on a 4096-byte boundary
```

- [ ] **Step 1: Failing tests:**
  - `round_trip`: write a pack with one `MapTiles` section using a key from `SigningKey::from_bytes(&[7; 32])`, key id 0; `open` with `[(0, pk)]` succeeds, `verify_sections` succeeds, `section(MapTiles)` equals the input, manifest fields equal the input.
  - `section_starts_aligned`: `entry.offset % 4096 == 0`.
  - `tampered_section_fails_hash`: flip one byte inside the section → `open` succeeds, `verify_sections` returns `SectionHashMismatch(MapTiles)`.
  - `tampered_manifest_fails_signature`: flip one byte of `pack_id` → `open` returns `BadSignature`.
  - `unknown_key_id`: open with trusted list `[(1, pk)]` → `UnknownKey(0)`.
  - `wrong_key`: signed with key A, opened with key B under the same id → `BadSignature`.
  - `truncated_never_panics`: every prefix → `Err`.
  - `trusted_keys_has_no_dev_key`: `TRUSTED_KEYS.iter().all(|(id, _)| *id != 0)`.
- [ ] **Step 2:** `cargo test -p brumie-core pack --features write` → FAIL.
- [ ] **Step 3:** Implement. Add `ed25519-dalek = { version = "2", default-features = false }` (feature `alloc` only if required) to core. SHA-512 for section hashes: `ed25519-dalek` already depends on `sha2`; add `sha2 = { version = "0.10", default-features = false }` as a direct core dependency (approved 2026-12-20). Use `verify_strict`.
- [ ] **Step 4:** Tests PASS; `pack` fuzz target (open with a fixed test key, then `verify_sections`) runs 60 s clean; riscv build passes with `--no-default-features` and with `--features write`.
- [ ] **Step 5:** Commit `feat(core): signed pack container`.

---

### Task 6: Packer CLI and Puy-de-Dôme build

**Files:**
- Create: `crates/packer/Cargo.toml`, `crates/packer/src/main.rs`, `crates/packer/src/planetiler.rs`, `crates/packer/tests/wrap.rs`
- Create: `scripts/fetch-osm.sh`, `scripts/build-puy-de-dome.sh`
- Create: `testdata/clermont.brumiepack` + `testdata/dev.pub` + `testdata/README.md` (ODbL attribution note for the fixture)

**Interfaces:**
- Consumes: `brumie_core::pack::write_pack` (feature `write`), `PmTiles::open` (to validate Planetiler output before wrapping).
- Produces CLI `brumie-packer`:
  - `keygen --out <dir> --name <name>` → `<name>.secret` (32 raw bytes, mode 0600) and `<name>.pub` (32 raw bytes)
  - `wrap --pmtiles <file> --pack-id <id> --osm-date <yyyymmdd> --key <secret> --key-id <u8> --out <file>`
  - `build --pbf <file> --bounds <minlon,minlat,maxlon,maxlat> --planetiler <jar> --pack-id <id> --osm-date <yyyymmdd> --key <secret> --key-id <u8> --out <file>` = run Planetiler to a temp PMTiles, then `wrap`
  - Attribution written into every manifest: `© OpenStreetMap contributors`
- Pack file extension: `.brumiepack`.

- [ ] **Step 1: Failing test** `crates/packer/tests/wrap.rs`: build a tiny PMTiles with core's `write_pmtiles` (test-util), run the packer binary's `keygen` and `wrap` into a temp dir (`assert_cmd`-style via `std::process::Command` on `env!("CARGO_BIN_EXE_brumie-packer")`), open the result with `Pack::open` + `verify_sections` using the generated public key, and check `section(MapTiles)` equals the PMTiles bytes. Also: `wrap` on a non-PMTiles file exits non-zero with a message containing `not a PMTiles file`.
- [ ] **Step 2:** `cargo test -p brumie-packer` → FAIL.
- [ ] **Step 3:** Implement with `clap` (derive). Keygen uses `rand_core::OsRng`. `planetiler.rs` runs `java -Xmx8g -jar <jar> --osm_path=<pbf> --bounds=<bounds> --output=<tmp>.pmtiles --download --force` (check flag spellings against the pinned Planetiler version's `--help`); stream its output through but never parse or print coordinates from it. Packer is `std` and may use any GPL-compatible crate.
- [ ] **Step 4:** Tests PASS.
- [ ] **Step 5:** `scripts/fetch-osm.sh` downloads `https://download.geofabrik.de/europe/france/auvergne-rhone-alpes-latest.osm.pbf` and a pinned Planetiler release jar into `data/` (skip if present). `scripts/build-puy-de-dome.sh` generates `keys/dev` if missing (key id 0) and runs `build` with bounds `2.38,45.28,3.99,46.26` (Puy-de-Dôme bounding box; refine if a border area is missing) into `data/puy-de-dome.brumiepack`. Run both; expect a pack file and Planetiler finishing without error.
- [ ] **Step 6:** Build the small committed fixture: same script with bounds `3.05,45.76,3.12,45.80` (central Clermont-Ferrand) into `testdata/clermont.brumiepack`, and copy the dev public key to `testdata/dev.pub`. Keep the fixture under 2 MB (lower Planetiler's max zoom if needed). `testdata/README.md`: "Map data © OpenStreetMap contributors, ODbL 1.0."
- [ ] **Step 7:** Commit `feat(packer): keygen, wrap and planetiler build; clermont fixture`.

---

### Task 7: Camera and default styles (core)

**Files:**
- Create: `crates/core/src/view.rs`, `crates/core/src/style.rs`

**Interfaces:**
- Consumes: `geo` types (Task 2), `mvt::{Layer, Feature, Value}` (Task 3).
- Produces:
  - `pub struct Camera { pub center: WorldPoint, pub zoom: f64, pub width: u32, pub height: u32 }` (zoom 0 = whole world in 256 px)
  - `impl Camera { pub fn world_to_screen(&self, p: WorldPoint) -> [f32; 2]; pub fn screen_to_world(&self, s: [f32; 2]) -> WorldPoint; pub fn pan_pixels(&mut self, dx: f32, dy: f32); pub fn zoom_at(&mut self, factor: f64, screen: [f32; 2]); pub fn visible_tiles(&self, min_zoom: u8, max_zoom: u8) -> Vec<TileRequest> }`
  - `pub struct TileRequest { pub draw: TileId, pub source: TileId }` (`source` is the tile to fetch; it differs from `draw` when overzooming past `max_zoom`)
  - `pub struct Rgba(pub [u8; 4])`
  - `pub struct Style { pub background: Rgba, pub rules: Vec<Rule> }`
  - `pub struct Rule { pub layer: &'static str, pub filter: Filter, pub paint: Paint, pub order: i16, pub min_zoom: u8 }`
  - `pub enum Filter { Any, Eq(&'static str, &'static str), In(&'static str, &'static [&'static str]) }`
  - `pub enum Paint { Fill(Rgba), Line { color: Rgba, width_px: f32 } }`
  - `impl Style { pub fn day() -> Style; pub fn night() -> Style; pub fn matching<'s>(&'s self, layer: &Layer, f: &Feature, zoom: u8) -> impl Iterator<Item = &'s Rule> }`
- Zoom clamp: `0.0..=20.0`. Center clamped to the world `0..1`. Integer tile zoom = `floor(zoom)` clamped to `[min_zoom, max_zoom]`.

- [ ] **Step 1: Failing tests:**
  - `center_maps_to_viewport_middle`: `world_to_screen(center) == [w/2, h/2]`.
  - `screen_world_round_trip`.
  - `zoom_at_keeps_point_under_cursor`: the world point under `[100, 50]` is the same before and after `zoom_at(2.0, [100, 50])`.
  - `visible_tiles_at_z0`: a 512×512 camera at zoom 1 centered at (0.5, 0.5) returns the 4 z1 tiles.
  - `overzoom_uses_max_zoom_source`: camera zoom 17.5 with `max_zoom = 14` → every request has `draw.z == 14`, `source.z == 14`, and no request is empty (map not blank).
  - `visible_tiles_bounded`: a 4000×4000 camera never returns more than 256 requests.
  - `night_background_is_graphite`: `Style::night().background == Rgba([0x11, 0x14, 0x18, 0xff])`.
  - `motorway_rule_matches`: a `transportation` feature with `class = "motorway"` matches a `Line` rule in both styles.
- [ ] **Step 2:** `cargo test -p brumie-core view style` → FAIL.
- [ ] **Step 3:** Implement. Styles target Planetiler's default OpenMapTiles layers (`water`, `landcover`, `landuse`, `park`, `transportation` by `class`, `building` from z14, `boundary`). Day uses light neutrals; night uses graphite `#111418` background with dark greys. Navigation blue `#2F6BFF`, hazard orange `#FF7A2F` and closure red `#E5332A` are reserved and must not appear in base map rules (add a test asserting this). The style is a Rust table for now; the style source format and per-tier compilation is a later plan.
- [ ] **Step 4:** Tests PASS; riscv build passes.
- [ ] **Step 5:** Commit `feat(core): camera, tile selection with overzoom, day/night styles`.

---

### Task 8: wgpu renderer

**Files:**
- Create: `crates/render-wgpu/Cargo.toml`, `src/lib.rs`, `src/tessellate.rs`, `src/cache.rs`, `src/shader.wgsl`
- Test: `crates/render-wgpu/tests/reference.rs`, refs in `crates/render-wgpu/tests/ref/*.png`

**Interfaces:**
- Consumes: `Camera`, `TileRequest`, `Style`, `mvt::decode`, `decode_geometry`.
- Produces:
  - `pub trait TileSource { fn tile(&self, id: TileId) -> Option<Vec<u8>>; fn zoom_range(&self) -> (u8, u8); }`
  - `pub struct MapRenderer` with `pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self` and `pub fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::TextureView, camera: &Camera, style: &Style, source: &dyn TileSource)`
  - `pub fn tessellate_tile(tile: &mvt::Tile, style: &Style, z: u8) -> TileMesh` (`TileMesh { vertices: Vec<Vertex>, indices: Vec<u32>, draws: Vec<DrawRange> }`, vertices in tile-local units `0..extent`, sorted by rule `order`)
  - `pub struct TileCache` (LRU, capacity `MAX_CACHED_TILES = 256`, keyed by `(TileId, style generation)`)
  - test helper: `pub fn render_to_rgba(camera, style, source) -> Vec<u8>` using a headless device

- [ ] **Step 1: Failing tests:**
  - `tessellate_skips_degenerate_geometry` (unit): a tile with a 2-point ring, a zero-area polygon, a zero-length line and a line with coordinates at ±100 000 tessellates without panic; the valid feature in the same tile still produces triangles.
  - `cache_is_bounded` (unit): inserting 1000 tiles leaves `len() == 256`.
  - `reference_day` / `reference_night` (integration): render a synthetic tile (built with core's test-util encoder: water polygon, motorway line, building, park) at 256×256 and compare against `tests/ref/synthetic_day.png` / `synthetic_night.png`: per-channel difference ≤ 2 and at most 0.1 % of pixels differing. If `BRUMIE_UPDATE_REFS=1`, write the image instead and pass.
  - `reference_clermont`: render `testdata/clermont.brumiepack` (opened with `testdata/dev.pub`) at zoom 15 over its center, 512×512, against `tests/ref/clermont_day.png`.
- [ ] **Step 2:** `cargo test -p brumie-render-wgpu` → FAIL.
- [ ] **Step 3:** Implement. Tessellate with `lyon` (fills: `FillTessellator`, even-odd off, holes as sub-paths; lines: `StrokeTessellator`, width converted from `width_px` at the tile's zoom). One pipeline, per-tile uniform with the tile → clip transform; 4× MSAA. Headless tests request an adapter with `force_fallback_adapter: true` on the Vulkan backend so they run on lavapipe; skip with a clear message (not a failure) if no adapter is found. Write and commit the reference PNGs after checking them by eye.
- [ ] **Step 4:** Tests PASS on lavapipe.
- [ ] **Step 5:** Commit `feat(render-wgpu): tile tessellation, bounded cache, reference images`.

---

### Task 9: Desktop viewer

**Files:**
- Create: `crates/viewer/Cargo.toml`, `src/main.rs`, `src/app.rs`, `src/overlay.rs`, `src/pack_source.rs`

**Interfaces:**
- Consumes: `Pack::open`, `Pack::verify_sections`, `PmTiles`, `MapRenderer`, `TileSource`, `Camera`, `Style`.
- Produces CLI: `brumie-viewer <pack> [--key <pub-file> --key-id <u8>]`. Without `--key` only `TRUSTED_KEYS` are trusted.
- `pub fn load_pack(path: &Path, extra_keys: &[(u8, PublicKey)]) -> Result<LoadedPack, String>` in `pack_source.rs` (mmap with `memmap2`, `open` + `verify_sections`, wraps `PmTiles` as a `TileSource`); the `Err` string is the user-facing reason.

- [ ] **Step 1: Failing tests** in `pack_source.rs`:
  - `loads_fixture`: `load_pack("testdata/clermont.brumiepack", &[(0, dev_pub)])` → `Ok`, zoom range non-empty.
  - `rejects_untrusted`: no extra keys → `Err` containing `unknown signing key 0`.
  - `rejects_tampered`: copy the fixture to a temp file, flip a byte in the map section → `Err` containing `does not match`.
- [ ] **Step 2:** `cargo test -p brumie-viewer` → FAIL.
- [ ] **Step 3:** Implement the window with `winit` + `wgpu` (default adapter = RTX 2080 Ti on bare metal). Start at the PMTiles header center/center zoom. Mouse drag pans, wheel zooms at the cursor, `N` toggles day/night. Overlay with `glyphon`: bottom-right `© OpenStreetMap contributors` always visible; top-left pack status `Signed by Brumie · verified · built <date> · OSM <date>` (dev key shows `Signed with development key`). On load error, print the reason and exit with code 1; never open a map from a rejected pack.
- [ ] **Step 4:** Tests PASS. Manual check: `cargo run -p brumie-viewer --release -- data/puy-de-dome.brumiepack --key keys/dev.pub --key-id 0` shows Clermont-Ferrand and the Puy-de-Dôme; pan to the edges of the département, zoom from 6 to 18 (past max zoom, map stays drawn), toggle night (graphite background), attribution visible at all times.
- [ ] **Step 5:** Commit `feat(viewer): desktop map viewer with signature status`.

---

### Task 10: Final verification

- [ ] Run every command in the CLAUDE.md Commands section, the riscv core build, and all three fuzz targets for 60 s each. All pass.
- [ ] `cargo tree -p brumie-core -e normal` lists only `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2` plus their transitive deps.
- [ ] `grep -rn "lon\|lat" --include=*.rs crates | grep -i "print\|log\|trace\|debug!"` returns nothing that prints coordinates.
- [ ] Commit any fixes; the branch is ready for review.
