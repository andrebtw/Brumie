# Plan 4.3b: Labels — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The map shows street names along roads, road numbers, place and neighbourhood names, POI icons with names, house numbers and a fuel price-tag slot, placed without overlap and never across the route, steady while the map turns and tilts, at driving detail in simulated drives and full detail while browsing, in the viewer and on the phone.

**Architecture:** `crates/packer` builds a Figtree SDF glyph atlas (two weights, kerning, POI icons) and stores it in the pack as `SectionKind::Atlas = 4`. A new core module `atlas` parses it (untrusted input, fuzzed). A new core module `labels` (`no_std`, bounded) does three things: it extracts label candidates from decoded tiles (in the tile prep worker, cached with the mesh), lays out text (advances, kerning, glyphs along a projected road line), and places labels every frame (screen-space collision grid, route kept clear, priority with hysteresis, fades). `render-wgpu` uploads the atlas once as an `R8Unorm` texture and draws the placed sprites with an SDF pipeline. Viewer and phone pass the atlas and the detail level.

**Tech Stack:** Rust 2024 workspace, `wgpu` 31 + WGSL, `miniz_oxide` (already a core crate) for the atlas pixels. New crates in **`crates/packer` only**: `rustybuzz` 0.20 (MIT; shaping for advances and kerning, its re-exported `ttf_parser` for outlines) and `svgtypes` 0.15 (MIT OR Apache-2.0; SVG path data of the icons). No new crate in core, render-wgpu, ffi, host or viewer.

**Spec:** `docs/superpowers/specs/2026-12-26-plan-4-3-driving-view-design.md` ("Plan 4.3b: labels", "Calls made after the builder check", owner answer on local `name`), which completes §7.3 of `docs/superpowers/specs/2026-12-25-plan-4-android-design.md` (read it all; §4 anti-goals, §5 constraints and §8 targets apply), and `CLAUDE.md`. Carry-over (Task 1): `docs/superpowers/followups/plan-4-deferred.md` "Plan 4.3a", the puck snap. Mockup: `.superpowers/brainstorm/7365-1798312472/content/driving-detail.html` (option C).

**Branch:** `plan-4-3b-labels` off master. Commit per task, never push or merge without the owner saying so.

## Global Constraints

- Every Rust and Kotlin source file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`.
- `brumie-core` stays `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, single-threaded, builds for `riscv32imafc-unknown-none-elf`. Core deps stay `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2`. Packer deps added: `rustybuzz`, `svgtypes` (check each license, and every new transitive crate's, with `cargo tree -p brumie-packer -e normal --format '{p} {l}'`: all must be GPLv3-compatible per CLAUDE.md; stop and report otherwise).
- **Never log or print a coordinate**, anchor, label position or camera center. Label text is not a secret (it comes from the pack) but is never printed in normal runs; test messages may show it. Debug impls of types holding world points print `<hidden>` (as `Puck` does).
- Labels use the local `name` tag only (owner); `name_en` and `name:*` are ignored and the labels API takes no language.
- Core memory stays bounded: every `labels` buffer is allocated in `Placer::new` (or grown only up to its cap) and cleared per frame; caps below are hard limits, never exceeded by any input.
- Caps and constants (core `labels`): `MAX_LABEL_CHARS = 64`, `MAX_LINE_POINTS = 256`, `MAX_TILE_CANDIDATES = 512`, `MAX_FRAME_CANDIDATES = 2048`, `MAX_PLACED_LABELS = 384`, `MAX_PLACED_SPRITES = 8192`, `MAX_COLLISION_BOXES = 4096`, `MAX_ROUTE_SEGMENTS = 2048`, `MAX_PRICE_TAGS = 4096`, `MAX_PRICE_CHARS = 24`; `LINE_ANCHOR_SPACING = extent / 8` (tile units), `LABEL_REPEAT_PX = 280.0`, `LABEL_MATCH_PX = 48.0`, `LABEL_PADDING_PX = 2.0`, `ROUTE_CLEARANCE_PX = 3.0` (beyond the route casing's half width), `MAX_GLYPH_TURN_DEG = 25.0`, `UPRIGHT_HYSTERESIS_DEG = 10.0`, `LABEL_SCALE_MIN = 0.7`, `LABEL_SCALE_MAX = 1.15`, `FADE_MS = 150`, `HALO_PX = 1.6`, `HOUSENUMBER_BROWSE_MIN_ZOOM = 17.0`, `HOUSENUMBER_DRIVE_MIN_ZOOM = 15.0`, `HOUSENUMBER_DEST_RADIUS_M = 200.0`. Atlas (core `atlas`): `GLYPH_EM_PX = 32`, `SDF_SPREAD_PX = 6`, `MAX_ATLAS_SIDE = 2048`, `MAX_GLYPHS = 8192`, `MAX_KERN_PAIRS = 65536`.
- Label palette (from the approved mockup, scaled ×1.2 from its 300 px wide frame to logical px). Sizes are logical px at depth 1, times `clamp(1 / depth, LABEL_SCALE_MIN, LABEL_SCALE_MAX)`:

  | Role | Day text / halo | Night text / halo | Size, weight |
  |---|---|---|---|
  | Street, road number | `#3A3F47` / `#F2F0EB` | `#D7DBE2` / `#111418` | 12.5, SemiBold |
  | Neighbourhood (suburb, quarter, neighbourhood) | `#5A566E` / `#F2F0EB` | `#A39DC0` / `#111418` | 12, Bold, uppercase, letter spacing 0.14 em |
  | City / town / village *(plan writer's call, not in the mockup)* | `#2B2F36` / `#F2F0EB` | `#E8EAEE` / `#111418` | 16 / 14 / 12.5, Bold / Bold / SemiBold |
  | POI name | `#6B717C` / `#F2F0EB` | `#A9B0BB` / `#111418` | 11.5, SemiBold |
  | House number | `#8A919C` / `#F2F0EB` | `#8A919C` / `#111418` | 10, SemiBold |

  POI icon: disc 20 px wide, border 2 px in the halo color, white symbol 13 px. Disc colors (mockup): pharmacy `#2E8B57`, parking `#3D63C9`, fuel `#5B6472`, grocery `#7A6A9E`, bakery and restaurant `#9A7B4F`, other POIs `#7D8590` *(plan writer's call)*. Price pill *(neutral, never orange)*: day fill `#FFFFFF` border `#C9CDD3` text `#22262C`; night fill `#2A2F37` border `#3A404A` text `#E8EAEE`; 11 px Bold, 18 px high, 1 px border.
- Reserved colors stay out of base-map and label rules (extend `reserved_colors_not_in_base_map` to the label palette): navigation blue `#2F6BFF`, hazard orange `#FF7A2F`, closure red `#E5332A`, police blue `#3346C9`.
- Battery: label fades keep the frame loop running only while some opacity is between 0 and 1 (`RenderOutcome::labels_animating`); nothing redraws at 120 Hz once fades end and the camera is still.
- End of every task: `cargo test --workspace`, `cargo test -p brumie-ffi --features dev-key`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf`. Tasks touching `crates/core/src/atlas` or `labels::extract` also run their fuzz target 60 s (command in CLAUDE.md). Tasks touching `crates/ffi` or `android/` also: `free -g` (stop if under 4 GB available), `cd android && ./gradlew assembleDebug check`, `scripts/check-apk.sh android/app/build/outputs/apk/debug/app-debug.apk`, `cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings`.
- Reference images: regenerate with `BRUMIE_UPDATE_REFS=1 cargo test -p brumie-render-wgpu --test reference`, then open every changed PNG (Read tool) and say in the task report what it shows; a reference is never regenerated without being looked at. Label reference tests render with fades off (`set_label_fade(Duration::ZERO)`).
- Phone steps: the S23 is reached over wireless adb only (`~/Android/Sdk/platform-tools/adb devices`; the port changes on reconnect). If it is not listed, ask the owner to reconnect. Never send a power or sleep key to it. `connectedDebugAndroidTest` uninstalls the app: reload the pack from `/sdcard/Download/` afterwards. Two-finger gestures and frame timing: see memory note `brumie-test-phone` (uinput + SurfaceFlinger `--latency`).

## Review Focus

1. **Odd label text** (empty name, a 108-character name as in Puy-de-Dôme, emoji or CJK the atlas lacks, control characters, a NUL): no panic; over `MAX_LABEL_CHARS` the label is skipped, control characters are dropped, a character missing from the atlas draws the atlas's fallback box. → Task 4 `odd_text_is_safe`; Task 5 `missing_glyph_uses_fallback_box`.
2. **Pack without an atlas section, or an atlas that fails to parse**: the map still opens and draws, with no labels and no error shown. → Task 3 `pack_without_atlas_loads`; Task 8 `no_atlas_draws_no_labels`.
3. **Line labels on awkward geometry** (a hairpin, a line partly behind the camera when tilted, a road crossing the screen edge, the map turning past the point where text would read upside down): the label hides rather than garbles, never reads upside down, and does not flip back and forth near vertical. → Task 5 `sharp_bend_hides_line_label`, `line_behind_camera_is_skipped`, `upright_flip_has_hysteresis`.
4. **Dense data** (about 6 000 POIs and 1 600 house numbers in four z14 tiles of Clermont): caps hold, placement output stays bounded, no frame does unbounded work. → Task 4 `tile_candidates_are_capped`; Task 6 `caps_respected`.
5. **Zoom crossings and style switches** (z14 → z15 tiles replace each other, day ↔ night re-extracts every tile): labels already shown stay shown instead of fading out and back in. → Task 6 `same_label_from_new_tile_keeps_opacity`; Task 8 `zoom_crossing_keeps_labels`.

---

### Task 1: Puck blends on rejoin and reroute (carry-over)

**Files:**
- Modify: `crates/core/src/nav/glide.rs`, `crates/viewer/src/drive_ui.rs` (generation change), `docs/superpowers/followups/plan-4-deferred.md` (mark the open item fixed)

**Interfaces:**
- Produces (`core::nav`):
  ```rust
  impl Glide {
      pub fn continue_from(route: &Route, shown: &PuckPose, now_ms: u64) -> Glide;   // a new route's Glide starting where the puck is drawn
  }
  ```
  Both the rejoin (off route → on route inside one `Glide`) and a new `Glide` built with `continue_from` keep a display offset: `offset = shown position − logical position` (local metres) and `heading_offset = shown heading − logical heading` (shorter arc) at the switch; each `at()` returns the logical pose plus the offset, and the offset decays by `e^(−dt / GLIDE_BLEND_TAU_S)`. `along_m`, `segment` and `on_route` are the logical values. The viewer uses `continue_from` on every generation change when a pose was drawn, `new` otherwise.

- [ ] **Step 1: Write the failing tests** (`glide.rs`):
  ```rust
  #[test] fn rejoin_does_not_snap()        // off route 15 m beside the line, then an on-route fix: at 120 Hz steps the puck never moves more than speed × dt + 0.5 m in one step; within 1 m of the logical pose after 1.5 s
  #[test] fn reroute_does_not_snap()       // continue_from a pose 12 m from the new route's start: first at() is within 0.1 m of the old pose; within 1 m of the logical pose after 1.5 s
  #[test] fn heading_blends_the_short_way() // shown 350°, new route heading 10°: every heading in [350, 360) ∪ [0, 10]
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core glide` — Expected: FAIL.
- [ ] **Step 3: Implement**, then switch `drive_ui.rs` to `continue_from`.
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS (existing glide tests unchanged).
- [ ] **Step 5: Commit** — `fix(nav): puck blends into the route on rejoin and reroute`.

### Task 2: Atlas section format

**Files:**
- Create: `crates/core/src/atlas/mod.rs` (parser), `crates/core/src/atlas/write.rs` (feature `write`), `crates/core/fuzz/fuzz_targets/atlas.rs`, `crates/core/fuzz/seeds/atlas/` (two seeds written by a test helper)
- Modify: `crates/core/src/lib.rs`, `crates/core/src/pack/mod.rs` (`SectionKind::Atlas = 4`, `kind_from`, `Display` "glyph atlas"), `crates/core/fuzz/Cargo.toml`, `crates/ffi/src/pack.rs` / `crates/host/src/lib.rs` only if an exhaustive match needs the new kind

**Interfaces:**
- Produces (`core::atlas`):
  ```rust
  #[repr(u8)] pub enum FontWeight { SemiBold = 0, Bold = 1 }          // Figtree wght 600 and 700
  #[repr(u8)] pub enum IconKind { Fallback = 0, Disc = 1, Pharmacy = 2, Grocery = 3, Bakery = 4, Restaurant = 5, Fuel = 6, Parking = 7 }
  pub struct Rect { pub x: u16, pub y: u16, pub w: u16, pub h: u16 }
  pub struct GlyphInfo { pub rect: Rect, pub left: i8, pub top: i8, pub advance: f32 }   // px at GLYPH_EM_PX; left/top: box origin from pen/baseline (y up)
  pub struct GlyphAtlas { /* width, height, pixels: Vec<u8>, sorted glyph and kern tables, icon rects */ }
  impl GlyphAtlas {
      pub fn parse(bytes: &[u8]) -> Result<GlyphAtlas, AtlasError>;
      pub fn size(&self) -> (u16, u16);
      pub fn pixels(&self) -> &[u8];                                   // width × height, one byte per px, 128 = edge
      pub fn glyph(&self, w: FontWeight, c: char) -> Option<&GlyphInfo>;
      pub fn kerning(&self, w: FontWeight, left: char, right: char) -> f32;   // px at GLYPH_EM_PX, 0 when none
      pub fn icon(&self, k: IconKind) -> Option<Rect>;
      #[cfg(any(test, feature = "test-util"))] pub fn test_monospace(advance: f32) -> GlyphAtlas;   // every char of U+0020..=U+024F in both weights, 1×1 pixels, all icons
  }
  pub enum AtlasError { Truncated, BadMagic, UnsupportedVersion(u16), BadHeader, BadTable, BadPixels }
  #[cfg(feature = "write")] pub struct AtlasParts { pub width: u16, pub height: u16, pub pixels: Vec<u8>, pub glyphs: Vec<(FontWeight, char, GlyphInfo)>, pub kerning: Vec<(FontWeight, char, char, f32)>, pub icons: Vec<(IconKind, Rect)> }
  #[cfg(feature = "write")] pub fn write_atlas(parts: &AtlasParts) -> Vec<u8>;
  ```
  Encoding (little endian): `b"BRAT"`, `version u16 = 1`, `em_px u8 = 32`, `spread_px u8 = 6`, `width u16`, `height u16`, `glyph_count u32`, `kern_count u32`, `icon_count u16`; glyph records `weight u8, codepoint u32, x u16, y u16, w u8, h u8, left i8, top i8, advance u16` (1/64 px), sorted by `(weight, codepoint)`, unique; kern records `weight u8, left u32, right u32, adjust i16` (1/64 px), sorted, unique; icon records `kind u8, x u16, y u16, w u16, h u16`, sorted, unique; then a zlib stream that inflates to exactly `width × height` bytes (inflate with a `width × height` limit). The parser rejects: sides 0 or over `MAX_ATLAS_SIDE`, counts over `MAX_GLYPHS`/`MAX_KERN_PAIRS`/icon kinds, unknown weight or icon kind, a codepoint that is not a `char`, unsorted or duplicate records, any rect outside the atlas, trailing bytes after the stream, a wrong pixel count.

- [ ] **Step 1: Write the failing tests** (`atlas/mod.rs`, building inputs with `write_atlas`):
  ```rust
  #[test] fn round_trip()                    // 3 glyphs × 2 weights, 2 kern pairs, 2 icons, 64×32 pixels: parse(write(p)) gives the same lookups, kerning(…) for an absent pair is 0.0
  #[test] fn rejects_bad_tables()            // unsorted glyphs, duplicate kern pair, rect past the edge, weight 2, icon kind 9, codepoint 0xD800 → BadTable
  #[test] fn rejects_bad_pixels()            // stream inflating to one byte short, one byte long, garbage → BadPixels
  #[test] fn rejects_oversized_header()      // width 4096, glyph_count MAX_GLYPHS + 1 → BadHeader, before any allocation of that size
  #[test] fn every_truncation_is_an_error()  // every prefix of a valid atlas → Err, no panic
  #[test] fn atlas_section_kind_is_known()   // pack with an Atlas section opens; section(SectionKind::Atlas) returns it
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core atlas` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** parser, writer and `SectionKind::Atlas`.
- [ ] **Step 4: Add the fuzz target** `atlas` (`GlyphAtlas::parse` on raw bytes; on success call every lookup for a few chars) and write two seeds (a tiny atlas, one with kerning) from a `#[test] #[ignore] fn write_atlas_seeds()`. Run it 60 s.
- [ ] **Step 5: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 6: Commit** — `feat(core): glyph atlas pack section`.

### Task 3: Packer builds the atlas

**Files:**
- Create: `crates/packer/src/atlas.rs`, `crates/packer/src/sdf.rs`, `crates/packer/icons/{pharmacy,grocery,bakery,restaurant,fuel,parking}.svg` + `crates/packer/icons/LICENSE.md`, `crates/packer/tests/atlas.rs`
- Modify: `crates/packer/Cargo.toml`, `crates/packer/src/lib.rs`, `crates/packer/src/main.rs` (`wrap`, `build`, new `add-atlas`), `crates/host/src/lib.rs` (`LoadedPack::atlas`), `testdata/clermont.brumiepack` (rebuilt with `add-atlas`), `testdata/README.md`, `crates/core/fuzz/seeds/atlas/` (+ the fixture's atlas section as a seed)

**Interfaces:**
- Produces (`brumie_packer::atlas`):
  ```rust
  pub struct AtlasStats { pub glyphs: usize, pub kern_pairs: usize, pub missing: Vec<char>, pub width: u16, pub height: u16 }
  pub fn label_chars(tiles: &PmTiles) -> BTreeSet<char>;               // every char of label text in the pack's tiles, plus each one's uppercase
  pub fn build_atlas(chars: &BTreeSet<char>) -> Result<(Vec<u8>, AtlasStats), String>;   // the section bytes
  ```
  `label_chars` walks every tile id of every zoom inside the PMTiles header bounds, decodes it, and reads `name` in `transportation_name`, `place`, `poi`, `ref` in `transportation_name`, `housenumber` in `housenumber`. `build_atlas` adds the fixed set: U+0020–U+007E, `€` `·` `’` `«` `»`, and `àâæçéèêëîïôœùûüÿ` with their uppercase. Font: `include_bytes!` of `android/app/src/main/res/font/figtree.ttf` (OFL; `android/licenses/Figtree-OFL.txt`), instanced at `wght` 600 and 700 through `rustybuzz::Face::set_variations`. Advances come from shaping each char alone; kerning from shaping every ordered pair of the glyph set per weight and keeping `|pair advance − sum of advances| ≥ 0.01 em`. Outlines from `ttf_parser` at the same variation, flattened (tolerance 0.05 px at `GLYPH_EM_PX`), SDF by exact distance to segments with nonzero winding for the sign, value `128 + d × 127 / SDF_SPREAD_PX` clamped (inside > 128). Icons: Maki 8.2.0 SVGs (CC0-1.0, https://github.com/mapbox/maki, `icons/<name>.svg`), the `d` attributes parsed with `svgtypes::SimplifyingPathParser`, scaled to a 32 px box; `Disc` is a filled circle of diameter 32; `Fallback` is a 20 × 26 rectangle outline 3 px thick. Shelf packing into width 1024 (grow to 2048 when needed), height rounded up to a multiple of 64; over `MAX_ATLAS_SIDE` is an error. Characters without a glyph in Figtree go to `missing` and are printed as a count plus `U+XXXX` codepoints.
- `wrap` and `build` always add the Atlas section built from the PMTiles they wrap. `add-atlas --pack --key --key-id --out` copies every other section byte for byte (like `add-search`), adds or replaces the Atlas section and re-signs.
- `brumie_host::LoadedPack::atlas(&self) -> Option<GlyphAtlas>` parses on each call (callers keep the result); `None` when the section is missing or fails to parse. Loading never fails because of the atlas.

- [ ] **Step 1: Fetch the icons.** Download the six Maki 8.2.0 SVGs into `crates/packer/icons/` and write `LICENSE.md` (CC0-1.0, source URL, version). If the network is unavailable, stop and ask the owner.
- [ ] **Step 2: Write the failing tests:**
  ```rust
  // sdf.rs
  #[test] fn square_sdf_signs()           // a 10 px square: center > 128, 3 px outside < 128, edge pixel within ±16 of 128
  #[test] fn ring_has_a_hole()            // 'O' SemiBold: center of the counter < 128, a point on the stroke > 128
  // tests/atlas.rs (fixture: testdata/clermont.brumiepack map section)
  #[test] fn atlas_holds_every_label_char()   // every char of label_chars(fixture) has a glyph in both weights; stats.missing is empty
  #[test] fn atlas_has_fixed_set_and_icons()  // '€', '·', 'É', 'œ', '0'..='9' in both weights; every IconKind present
  #[test] fn kerning_is_extracted()           // at least one of ("A","V"), ("T","o"), ("V","a") has kerning < 0 in SemiBold
  #[test] fn bold_is_wider()                  // advance('m', Bold) > advance('m', SemiBold)
  #[test] fn missing_chars_are_reported()     // build_atlas with '漢' added: stats.missing == ['漢'], atlas still builds
  #[test] fn add_atlas_keeps_other_sections() // add-atlas on a pack: MapTiles, Routing, Search bytes identical; Atlas parses
  // crates/host
  #[test] fn pack_without_atlas_loads()       // a pack with only MapTiles: load_pack Ok, atlas() None
  ```
- [ ] **Step 3: Run** `cargo test -p brumie-packer && cargo test -p brumie-host` — Expected: FAIL.
- [ ] **Step 4: Implement** `sdf.rs`, `atlas.rs`, the subcommands and `LoadedPack::atlas`. Check licenses (Global Constraints).
- [ ] **Step 5: Rebuild the fixture**: `cargo run -p brumie-packer --release -- add-atlas --pack testdata/clermont.brumiepack --key keys/dev.secret --key-id 0 --out testdata/clermont.brumiepack.new && mv testdata/clermont.brumiepack.new testdata/clermont.brumiepack`; document it in `testdata/README.md`. Add the fixture's Atlas section to the fuzz seeds. Run the `atlas` fuzz target 60 s. Note the atlas size and glyph count in the task report.
- [ ] **Step 6: Rebuild the Puy-de-Dôme pack** the same way into `data/puy-de-dome.brumiepack` (not committed) and record its atlas size, glyph count and missing chars in the task report.
- [ ] **Step 7: Run** all end-of-task checks — Expected: PASS, reference images unchanged (tiles are byte-identical).
- [ ] **Step 8: Commit** — `feat(packer): Figtree SDF glyph atlas with POI icons in every pack`.

### Task 4: Label candidates and label palette

**Files:**
- Create: `crates/core/src/labels/mod.rs` (types, exports), `crates/core/src/labels/extract.rs`
- Modify: `crates/core/src/lib.rs`, `crates/core/src/style.rs` (`LabelPalette` in `Style`), `crates/core/fuzz/fuzz_targets/mvt.rs` (run `extract` on decoded tiles), `docs/design/README.md` (new "Labels" section with the palette table)

**Interfaces:**
- Produces (`core::labels`):
  ```rust
  pub enum Detail { Driving, Browsing }
  pub enum LabelKind { Street, RoadRef, City, Town, Village, Neighbourhood, Poi(PoiClass), HouseNumber }
  pub enum PoiClass { Pharmacy, Grocery, Bakery, Restaurant, Fuel, Parking, Other }   // Other: Browsing only
  pub enum Geom { Point(WorldPoint), Line { points: Vec<WorldPoint>, anchor_m: f32 } }   // anchor_m: distance along points, world units × 2^z of the tile
  pub struct LabelCandidate { pub kind: LabelKind, pub priority: u8, pub text: String, pub geom: Geom, pub rank: u16, pub feature_id: Option<u64>, pub key: u64 }   // Debug hides geom
  pub fn extract(tile: &Tile, id: TileId) -> Vec<LabelCandidate>;
  ```
  Mapping (OpenMapTiles schema, checked against the Puy-de-Dôme pack):
  - `transportation_name`: `name` → `Street` line labels for classes motorway, trunk, primary, secondary, tertiary, minor, service, and `path` with subclass `pedestrian`; `ref` → `RoadRef` line labels for motorway, trunk, primary. Skip `*_construction`, `track`, other `path`, `busway`. Anchors every `LINE_ANCHOR_SPACING` along each line starting at half a spacing (a shorter line gets one anchor at its middle); `RoadRef` anchors are shifted by half a spacing from `Street` ones.
  - `place`: city → `City`, town → `Town`, village → `Village`, suburb / quarter / neighbourhood → `Neighbourhood`; others skipped. `rank` from `rank` (missing = 99).
  - `poi`: pharmacy → `Pharmacy`; grocery/supermarket and shop/convenience → `Grocery`; bakery → `Bakery`; restaurant and fast_food → `Restaurant`; fuel with subclass fuel → `Fuel`; parking/parking → `Parking`; any other class → `Other`. A POI needs a non-empty `name`, except `Fuel` and `Parking`, which may be unnamed (icon only). `rank` from `rank`, `feature_id` from the MVT feature id.
  - `housenumber`: `housenumber` → `HouseNumber`.
  Text: control characters removed, trimmed; empty → skipped (except unnamed Fuel/Parking); more than `MAX_LABEL_CHARS` chars → skipped. Lines keep at most `MAX_LINE_POINTS` points (a longer line is cut into pieces). At most `MAX_TILE_CANDIDATES` per tile, keeping the best by (class priority below, then `rank`, then feature order). `key` = FNV-1a 64 of (kind, text) — the identity used for matching across tiles and frames.
- Produces (`core::style`):
  ```rust
  pub struct TextPaint { pub color: Rgba, pub halo: Rgba, pub size_px: f32, pub weight: FontWeight, pub uppercase: bool, pub letter_spacing_em: f32 }
  pub struct LabelPalette { pub street: TextPaint, pub city: TextPaint, pub town: TextPaint, pub village: TextPaint, pub neighbourhood: TextPaint, pub poi: TextPaint, pub house_number: TextPaint,
                            pub icon_fill: [Rgba; 7] /* PoiClass order */, pub icon_symbol: Rgba, pub price_fill: Rgba, pub price_border: Rgba, pub price_text: TextPaint }
  pub struct Style { /* as today */ pub labels: LabelPalette }   // values in Global Constraints
  ```
  Class priority (plan writer's call, spec §10), most important first: City/Town → Street on motorway/trunk/primary and RoadRef → Neighbourhood and Village → Street on secondary/tertiary → everyday POIs (Fuel, Pharmacy, Grocery, Bakery, Restaurant, Parking) → Street on minor/service/pedestrian → `Other` POIs → HouseNumber. `extract` stores it as `LabelCandidate::priority` (0 = most important, one step per group above), since the road class is not kept in `LabelKind`.

- [ ] **Step 1: Write the failing tests** (`extract.rs`, synthetic tiles built with `mvt::encode` from `test-util`; `style.rs`):
  ```rust
  #[test] fn streets_and_refs_from_transportation_name() // a primary with name + ref: one Street and one RoadRef candidate per anchor; a track with a name: none
  #[test] fn line_anchors_are_spaced()                   // a straight 4096-unit line: anchors at 256, 768, …; a 300-unit line: one anchor at 150
  #[test] fn places_by_class()                           // city, town, village, suburb, quarter, neighbourhood, hamlet → 6 candidates, hamlet skipped
  #[test] fn poi_classes_map()                           // each OMT class/subclass above → its PoiClass; fuel/charging_station → Other; unnamed parking kept, unnamed bakery skipped
  #[test] fn local_name_only()                           // name "Rue X", name_en "X Street": text "Rue X"
  #[test] fn odd_text_is_safe()                          // "", "\0", "a\u{7}b", 65 chars, "🙂 漢字" → skipped, skipped, "ab", skipped, kept as is; no panic
  #[test] fn tile_candidates_are_capped()                // 3 000 named POIs + 100 streets: ≤ MAX_TILE_CANDIDATES, every street kept (higher priority)
  #[test] fn keys_match_across_tiles()                   // the same street name in two tiles: same key
  // style.rs
  #[test] fn label_palette_exact()                       // day and night values equal the Global Constraints table
  ```
  Extend `reserved_colors_not_in_base_map` to every color of `LabelPalette`.
- [ ] **Step 2: Run** `cargo test -p brumie-core -- labels style` — Expected: FAIL.
- [ ] **Step 3: Implement**, update the `mvt` fuzz target and `docs/design/README.md`. Run the `mvt` fuzz target 60 s.
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(core): label candidates from tiles, label palette`.

### Task 5: Text layout

**Files:**
- Create: `crates/core/src/labels/layout.rs`

**Interfaces:**
- Consumes: `GlyphAtlas` (Task 2), `TextPaint`, `LabelPalette` (Task 4).
- Produces:
  ```rust
  pub struct Sprite { pub uv: Rect, pub center: [f32; 2], pub size: [f32; 2], pub rotation_rad: f32,   // screen px
                      pub fill: Rgba, pub halo: Rgba, pub halo_px: f32, pub opacity: f32 }
  pub struct Shaped { pub width: f32, pub cap_height: f32, pub glyphs: Vec<(Rect, f32 /* pen x */, i8, i8)> }  // at the paint's size
  pub fn shape(atlas: &GlyphAtlas, paint: &TextPaint, text: &str, scale: f32, out: &mut Shaped);
  pub fn layout_point(atlas: &GlyphAtlas, palette: &LabelPalette, kind: &LabelKind, text: &str, price: Option<&str>,
                      at: [f32; 2], scale: f32, out: &mut Vec<Sprite>) -> [f32; 4];   // returns the bounding box
  pub fn layout_line(atlas: &GlyphAtlas, paint: &TextPaint, text: &str, screen_line: &[[f32; 2]], anchor_px: f32,
                     scale: f32, flipped: &mut bool, out: &mut Vec<Sprite>, boxes: &mut Vec<[f32; 4]>) -> bool;
  ```
  `shape`: advances plus kerning (`cap_height` = top of the `'H'` glyph at that size, used to center text vertically), letter spacing, uppercase when the paint says so; a char without a glyph uses `IconKind::Fallback` with the advance of `'0'`. `scale` already includes the pixel ratio and the depth factor. `layout_point`: text centered on `at` for places and house numbers; for POIs the icon (a `Disc` sprite in the class color with a 2 px halo-colored border, then the class symbol in `icon_symbol`, `Other` has no symbol) centered on `at`, then the price pill when `price` is `Some` (three `Disc` sprites: left half, a middle stretched from the disc's center column, right half; fill/border/text from the palette), then the name, left-aligned, 4 px after the icon or pill. `layout_line`: glyphs centered on the anchor along the screen polyline, each rotated to the local tangent; returns `false` (nothing pushed) when the text is longer than the line on screen, when two consecutive glyphs turn by more than `MAX_GLYPH_TURN_DEG`, or when any glyph leaves the screen. Upright: text runs left to right; `*flipped` (kept per label across frames) changes only when the mean direction passes 90° + `UPRIGHT_HYSTERESIS_DEG` from screen right. One collision box per glyph: the axis-aligned box of the rotated glyph plus `LABEL_PADDING_PX`.

- [ ] **Step 1: Write the failing tests** (`GlyphAtlas::test_monospace(10.0)` unless noted):
  ```rust
  #[test] fn shape_uses_advances_and_kerning()     // a test atlas with kerning(A, V) = -2: width("AV") == 2 advances - 2 at scale 1 (scaled by size / GLYPH_EM_PX)
  #[test] fn uppercase_and_spacing()               // neighbourhood paint: "les salins" shapes as "LES SALINS", width includes 9 × 0.14 em
  #[test] fn missing_glyph_uses_fallback_box()     // a char the atlas lacks: one Fallback sprite, width as for '0'
  #[test] fn poi_layout_order()                    // fuel with price: disc, symbol, 3 pill pieces, pill text, then name glyphs, left to right; without price no pill
  #[test] fn line_label_follows_a_curve()          // a quarter circle of radius 300 px: every glyph's rotation within 5° of the circle's tangent at its center
  #[test] fn sharp_bend_hides_line_label()         // a hairpin (180° within 20 px): false, nothing pushed
  #[test] fn too_short_line_hides_label()          // line shorter than the text: false
  #[test] fn text_never_upside_down()              // the same line drawn right-to-left: glyph order reversed, rotations within ±90°
  #[test] fn upright_flip_has_hysteresis()          // direction 95° from screen right with flipped=false stays unflipped; at 101° it flips; back at 95° it stays flipped
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core layout` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(core): label text layout for points and curved lines`.

### Task 6: Placement

**Files:**
- Create: `crates/core/src/labels/place.rs`, `crates/core/src/labels/grid.rs`

**Interfaces:**
- Consumes: `LabelCandidate` and its `priority` (Task 4); `layout_point`, `layout_line`, `Sprite` (Task 5); `Camera` (`world_to_screen`, `depth`, `effective_pixel_ratio`).
- Produces:
  ```rust
  pub struct Keepout { pub points: Vec<WorldPoint>, pub half_width_px: f32 }   // a route line; Debug hides points
  pub struct PriceTags { /* sorted (feature_id, text), at most MAX_PRICE_TAGS, texts cut to MAX_PRICE_CHARS chars */ }
  impl PriceTags { pub fn new(tags: Vec<(u64, String)>) -> PriceTags; pub fn get(&self, id: u64) -> Option<&str>; }
  pub struct PlaceInput<'a> {
      pub camera: &'a Camera, pub atlas: &'a GlyphAtlas, pub palette: &'a LabelPalette, pub detail: Detail,
      pub tiles: &'a [&'a [LabelCandidate]],    // nearest tile first; at most MAX_FRAME_CANDIDATES are looked at
      pub route: &'a [Keepout], pub markers: &'a [[f32; 4]],   // screen boxes of puck and pin
      pub destination: Option<WorldPoint>, pub prices: &'a PriceTags, pub dt_s: f32, pub fade_s: f32,
  }
  pub struct Placer { /* buffers sized at new(); previous frame's shown labels (key, screen anchor, opacity, flipped) */ }
  impl Placer {
      pub fn new() -> Placer;
      pub fn place(&mut self, input: &PlaceInput) -> &[Sprite];   // sprites in draw order, opacity applied
      pub fn animating(&self) -> bool;                             // some opacity strictly between 0 and 1
      pub fn shown_boxes(&self) -> &[[f32; 4]];                    // collision boxes of labels placed this frame (tests)
  }
  ```
  Each frame: filter candidates by `detail` (Driving: no `Other` POIs; `HouseNumber` only at zoom ≥ `HOUSENUMBER_DRIVE_MIN_ZOOM` within `HOUSENUMBER_DEST_RADIUS_M` of `destination`; Browsing: everything, `HouseNumber` at zoom ≥ `HOUSENUMBER_BROWSE_MIN_ZOOM`); sort by (priority, shown last frame first, rank, key, nearest tile) — stable, so equal inputs give equal outputs. Mark route keep-outs in the grid as screen segments (simplified to points ≥ 4 px apart, at most `MAX_ROUTE_SEGMENTS`, half width + `ROUTE_CLEARANCE_PX`), and the marker boxes. For each candidate in order: lay it out at its anchor (line labels project the line through `world_to_screen`; a point or any line vertex near the anchor with `None` skips it), scale `clamp(1 / depth(anchor), LABEL_SCALE_MIN, LABEL_SCALE_MAX) × pixel ratio`; reject when any box hits the grid, leaves the screen, or a shown label with the same `key` lies within `LABEL_REPEAT_PX`; else insert its boxes. A candidate matches a previous frame's label when the keys are equal and the screen anchors are within `LABEL_MATCH_PX`: it inherits opacity and `flipped`. Opacity moves toward 1 (placed) or 0 (not placed) by `dt_s / fade_s` (`fade_s == 0` snaps). Labels fading out are drawn but hold no boxes. Collision: a uniform screen grid (cell size and storage: builder's call) whose buffers are allocated in `new()` or on a screen size change, never per frame beyond the caps; a label is accepted only when all its boxes fit under `MAX_COLLISION_BOXES`.

- [ ] **Step 1: Write the failing tests** (`place.rs`, `test_monospace` atlas, synthetic candidates, camera 1080 × 2340 at ratio 2.75):
  ```rust
  #[test] fn no_two_placed_labels_overlap()       // 400 random candidates (seeded): no two shown_boxes of different labels intersect
  #[test] fn nothing_covers_the_route()           // a route keep-out across the screen and 200 candidates on it: no shown box within half width + ROUTE_CLEARANCE_PX of the route's screen segments
  #[test] fn labels_may_sit_beside_the_route()    // a street running parallel 30 px from the route: its label is shown
  #[test] fn markers_are_kept_clear()             // puck box at the screen point of a POI: that POI not shown
  #[test] fn same_input_same_output()             // two Placers, same inputs, 3 frames: identical sprites
  #[test] fn caps_respected()                     // 10 × MAX_FRAME_CANDIDATES candidates: ≤ MAX_PLACED_LABELS labels, ≤ MAX_PLACED_SPRITES sprites, ≤ MAX_COLLISION_BOXES boxes
  #[test] fn higher_priority_wins()               // a city and an Other POI at the same point: the city
  #[test] fn shown_label_keeps_its_place()        // A shown, then an equal-priority B overlapping A appears: A stays, B hidden
  #[test] fn same_label_from_new_tile_keeps_opacity() // frame 1 from tile z14, frame 2 the same key 5 px away from tile z15: opacity stays 1 (fade 150 ms, dt 1/120)
  #[test] fn rotation_keeps_labels_steady()       // bearing 0 → 90 in 1° steps (dt 1/120): no label goes shown → hidden → shown within 30 frames; a shown line label's anchor moves ≤ 25 px per step
  #[test] fn driving_hides_other_pois()           // Driving: Other POI hidden, Pharmacy shown; Browsing: both
  #[test] fn house_numbers_near_destination_only() // Driving at zoom 16: house number 100 m from destination shown, 400 m hidden; Browsing at zoom 16: hidden, at 17: shown
  #[test] fn repeated_names_are_spaced()          // one street, anchors 100 px apart on screen: shown ones ≥ LABEL_REPEAT_PX apart
  #[test] fn fades_and_stops_animating()          // a new label: opacity 0 < o < 1 after one 1/120 s frame, animating() true; 1 after 150 ms, animating() false
  #[test] fn price_tag_shows_on_fuel()            // a Fuel candidate with feature_id 7 and PriceTags [(7, "1,79 €")]: pill sprites present; without it: none
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core place` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(core): label placement with collision, route keep-out and fades`.

### Task 7: SDF sprite drawing

**Files:**
- Create: `crates/render-wgpu/src/text.rs`, `crates/render-wgpu/src/text.wgsl`
- Modify: `crates/render-wgpu/src/lib.rs` (pipeline setup, draw order), `crates/render-wgpu/tests/reference.rs` (+ `sprites_day.png`, `sprites_night.png`)

**Interfaces:**
- Consumes: `GlyphAtlas`, `Sprite` (Tasks 2, 5).
- Produces:
  ```rust
  impl MapRenderer {
      pub fn set_atlas(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, atlas: Arc<GlyphAtlas>);   // uploads R8Unorm once; replaces any previous one
      #[doc(hidden)] pub fn set_test_sprites(&mut self, sprites: Vec<Sprite>);   // drawn after placed labels, for reference images
  }
  ```
  `text.rs`: a second pipeline in the same pass and sample count, premultiplied alpha blending, a bind group with the atlas texture (linear filtering, clamp) and the screen-to-clip uniform. Each sprite is 4 vertices / 6 indices (`MAX_PLACED_SPRITES` sprites, buffers sized once): screen position (rotated quad around `center`), uv, fill, halo, halo threshold, opacity. Fragment: `d` = texture sample; edge width from `fwidth(d)`; fill alpha `smoothstep(0.5 − e, 0.5 + e, d)`; halo alpha at `0.5 − halo_px / (2 × SDF_SPREAD_PX × px_per_atlas_px)`; color = fill over halo, times opacity; sRGB handling as the map pipeline does (`srgb_target`). Draw order: tiles, ground lines, haze, **labels**, pin, puck. No atlas set: the text pass is skipped.

- [ ] **Step 1: Write the failing tests:** reference images `sprites_day` and `sprites_night` (synthetic flat tiles, fixture atlas from `testdata/clermont.brumiepack`): a row of each POI icon disc + symbol, "Rue Blatin" upright, the same rotated 30°, "LES SALINS", a price pill "1,79 €", the fallback box, all laid out with `layout_point`/`layout_line` and passed through `set_test_sprites`. Unit test in `text.rs`: `quad_rotates_about_center` (90° rotation maps the quad's right edge to its bottom edge).
- [ ] **Step 2: Run** `cargo test -p brumie-render-wgpu` — Expected: FAIL.
- [ ] **Step 3: Implement.** Existing references must match unchanged.
- [ ] **Step 4: Generate and inspect** the two PNGs: crisp glyph edges, even halos, no atlas bleeding (no fragments of neighbor glyphs), discs round, symbols centered, pill ends round.
- [ ] **Step 5: Run** all end-of-task checks including the Android ones — Expected: PASS.
- [ ] **Step 6: Commit** — `feat(render): SDF text and icon sprites from the pack atlas`.

### Task 8: Labels in the renderer

**Files:**
- Modify: `crates/render-wgpu/src/prep.rs` (`PreparedTile::labels`), `crates/render-wgpu/src/lib.rs` (cache entry, placement per frame, `RenderOutcome`), `crates/render-wgpu/src/tessellate.rs` (`OverlayLine::avoid_labels`), `crates/render-wgpu/src/overlay.rs`, `crates/render-wgpu/tests/reference.rs` (+ new PNGs), `crates/viewer/src/drive_ui.rs` and `crates/viewer/src/routing_ui.rs` (set `avoid_labels`)

**Interfaces:**
- Consumes: `extract` (Task 4), `Placer`, `PlaceInput`, `Keepout`, `PriceTags` (Task 6), the sprite pass (Task 7).
- Produces:
  ```rust
  pub struct PreparedTile { pub key: CacheKey, pub mesh: Option<TileMesh>, pub labels: Vec<LabelCandidate> }
  pub struct OverlayLine { /* as today */ pub avoid_labels: bool }   // true: active route and route-choice lines; false: trail
  pub struct RenderOutcome { pub pending_tiles: usize, pub uploaded_tiles: usize, pub labels_animating: bool }
  impl MapRenderer {
      pub fn set_label_detail(&mut self, d: Detail);           // default Browsing
      pub fn set_price_tags(&mut self, tags: PriceTags);
      pub fn set_label_fade(&mut self, fade: Duration);        // default FADE_MS
  }
  ```
  The worker (and `Inline`) runs `labels::extract` next to tessellation; the cache entry keeps the candidates even when the mesh is empty. Each frame, for every visible request, the candidates of the mesh drawn there (own or stand-in), keeping only anchors inside the requested tile's area, in request order, go to `Placer::place`; keep-outs come from overlay lines with `avoid_labels` (half width = casing width / 2, else line width / 2, logical px × ratio); marker boxes from the drawn puck and pin meshes' screen bounds; `destination` = `overlay.pin`. `dt` from `Instant` between renders, clamped to 0..=0.1 s. Placement runs on the render thread every frame the map is drawn.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn worker_results_carry_labels()      // prep.rs: a stub tile with one named street → PreparedTile.labels has it
  #[test] fn no_atlas_draws_no_labels()         // lib.rs headless: same frame with and without labels in the tiles, no atlas set → identical RGBA
  #[test] fn labels_animating_ends()            // fade 150 ms: first frame labels_animating true; after frames covering 200 ms, false
  #[test] fn zoom_crossing_keeps_labels()       // zoom 13.9 → 14.1 over 10 frames (fade on, dt 1/120): every label shown in the first frame whose anchor stays on screen is shown at opacity 1 in the last
  ```
  Reference images (synthetic tiles with label layers, fixture atlas, fades off): `labels_browsing_day` (streets along curved roads, a neighbourhood, a town, 6 POI classes + 2 Other, house numbers at zoom 17), `labels_browsing_night` (same), `labels_driving_day` (pitch 50, bearing 20, route with casing across a labeled street, puck, pin, house numbers near the pin, a fuel POI with price "1,79 €", Other POIs absent), `labels_driving_night`, `labels_rotated_tilted` (bearing 120, pitch 60, Browsing).
- [ ] **Step 2: Run** `cargo test -p brumie-render-wgpu` — Expected: FAIL.
- [ ] **Step 3: Implement** and set `avoid_labels` in the viewer's overlay lines.
- [ ] **Step 4: Generate and inspect** the five PNGs: no overlaps, nothing across the route, street names follow curves and read upright, near labels slightly larger than far ones, house numbers only near the pin in the driving images, price pill neutral (not orange). All earlier references unchanged (their tiles have no label layers or no atlas is set).
- [ ] **Step 5: Run** all end-of-task checks including the Android ones — Expected: PASS.
- [ ] **Step 6: Commit** — `feat(render): place and draw labels every frame`.

### Task 9: Viewer and phone, owner check

**Files:**
- Modify: `crates/viewer/src/app.rs` (atlas, detail, sample prices, redraw while animating), `crates/ffi/src/map.rs` (atlas on attach, keep drawing while animating, label stats), `crates/ffi/src/stats.rs`, `docs/superpowers/followups/plan-4-deferred.md` ("Plan 4.3b" section)

**Interfaces:**
- Consumes: `LoadedPack::atlas` (Task 3), `set_atlas`, `set_label_detail`, `set_price_tags`, `RenderOutcome::labels_animating` (Tasks 7, 8).
- Produces: viewer — the atlas is parsed once at startup and set on the renderer when graphics start; detail is `Driving` while a drive runs, `Browsing` otherwise; key `p` (search box closed) toggles sample prices (every `Fuel` candidate's feature id in the visible tiles gets "1,79 €", every other one "1,85 € · 3 j"); `labels_animating` keeps redraws coming. ffi — `MapView` parses the atlas once in `new` and sets it on the renderer at attach; detail `Browsing`; `render_frame` returns `true` while `labels_animating`; frame stats gain label placement time (p95 ms) next to cpu.

- [ ] **Step 1: Write the failing tests:** viewer `price_key_toggles_samples` and `drive_sets_driving_detail` (pure functions in `app.rs`); ffi `fixture_map_view_has_labels` (desktop, no surface: `MapView` built from the fixture has an atlas) and `animating_labels_keep_frames_coming` (after the first drawn frame with labels, `render_frame` returns true until the fade ends).
- [ ] **Step 2: Run** `cargo test -p brumie-viewer -p brumie-ffi` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks including the Android ones, then `cargo run --release -p brumie-viewer -- data/puy-de-dome.brumiepack --key keys/dev.pub --key-id 0` (the Task 3 rebuild): browse Clermont at zoom 14–18 day and night (`n`), rotate and tilt (`q`/`e`/`r`/`f`), start a drive (`d`) and watch driving-level labels in follow mode, `p` for price tags, a missed turn (`w`).
- [ ] **Step 5: Phone check.** `adb push data/puy-de-dome.brumiepack /sdcard/Download/`, `./gradlew installDebug`, load the pack through the picker. Browse with full detail: pan, fling, pinch, rotate and tilt over Clermont at 120 Hz. Measure as in Plan 4.3a (SurfaceFlinger latency, late-frame share, p95) plus the overlay's label placement p95; target p95 frame interval 8.3 ms while moving (spec §8). Look for flicker while rotating and for labels across each other. Record everything in `plan-4-deferred.md` under "Plan 4.3b".
- [ ] **Step 6: Owner check.** Ask the owner to try the viewer drive and the phone build. Record their verdict and tuning asks (sizes, colors, priorities, fade, the parking disc `#3D63C9` being close to police blue) in `plan-4-deferred.md`. Tuning is a follow-up commit, not a re-plan.
- [ ] **Step 7: Commit** — `feat(viewer,ffi): labels in the viewer and on the phone`.
