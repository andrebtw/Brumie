# Plan 1 follow-ups (deferred review findings)

Findings from the Plan 1 ("map on screen") task reviews and the final
whole-branch review (PR #1, merged at e1dfdaf) that were left for later.
None of them affects a Plan 1 user; each says when it starts to matter.
Delete an entry when it is fixed.

## Before the phone app (v0.1)

- **Tile preparation is synchronous** (`crates/render-wgpu/src/lib.rs`,
  `crates/viewer/src/pack_source.rs`). Each integer zoom change
  re-tessellates every visible tile on the render thread: up to 256 × ~18 ms
  on real data, and a hostile tile still costs ~0.3 s (release, desktop)
  within the budgets. `LoadedPack::tile` also re-opens `PmTiles` (header +
  root directory inflate) on every read. Fix: prepare tiles off-thread with a
  per-frame budget, keep the previous tile drawn until the new one is ready,
  and cache the parsed `PmTiles` once.
- **Tessellation budget headroom measured on one pack only.**
  `TILE_VERTEX_BUDGET` (2^19) and `TILE_WORK_BUDGET` (2^25) have 4.6× and
  5.1× headroom on Puy-de-Dôme (mostly rural). Re-run the ignored
  `budgets_have_headroom_on_real_data` test on a big-city pack (Paris, Lyon).
- **Work budget is charged only on vertex emission.** A path that makes lyon
  do heavy intersection work while emitting few vertices could bypass it. Not
  demonstrated; moving tessellation off-thread is the real mitigation.
- **Attribution size is unbounded and replaces the OSM credit**
  (`crates/viewer/src/overlay.rs`). A 64 KiB attribution rasterizes wider
  than `max_texture_dimension_2d` and `create_texture_with_data` panics; a
  non-empty manifest attribution replaces `© OpenStreetMap contributors`
  instead of adding to it. Fix: cap the text (e.g. 512 bytes, wrapped) and
  always show the OSM credit (rule 6).
- **"© OpenMapTiles" credit.** The Planetiler default profile uses the
  OpenMapTiles schema (CC-BY 4.0), which asks for credit next to the OSM
  attribution. User decision: add later. It is a pack (manifest) change.
- **Motorway/trunk ambers vs hazard orange** (`crates/core/src/style.rs`,
  DAY motorway `#F2B84B`, trunk `#F5CB6E`). Close to hazard orange and the
  "No tolls" gold; CLAUDE.md says orange means hazards only. Design question
  for the user before the v0.1 UI.
- **Wrap uses ~3× the PMTiles size in memory** (`crates/packer`). Revisit
  before building the France base pack (several GB).

## Robustness (untrusted input)

- **MVT memory amplification ~35×** (`crates/core/src/mvt/mod.rs`). A 4 MiB
  tile of empty features decodes to ~150 MB of structs; per-layer caps don't
  stop it. Add a tile-wide feature/value cap (e.g. 200 k). Matters for tier 1.
- **Degenerate holes drop the valid holes after them**
  (`crates/core/src/mvt/mod.rs`). A ring with < 3 points or zero area sets
  `last_exterior_kept = false`, so following valid holes are dropped
  (courtyards filled in). Leave the flag unchanged for unclassifiable rings.
- **`tile_hilbert_id` doesn't check `x, y < 2^z`** (`crates/core/src/geo.rs`).
  It is `pub`; `n - 1 - x` overflows. The only caller guards it. Return
  `Option<u64>` or document the precondition.
- **No tessellator fuzz target.** Star and comb regression tests stand in
  (building wgpu under the fuzzer's sanitizers is costly).
- **Lyon panic messages go to stderr** and could contain tile-local
  positions (not world coordinates). The viewer binary could install a quiet
  panic hook.
- **A pack file modified after mmap verification bypasses the hashes**
  (`crates/viewer/src/pack_source.rs`). Parsers are robust, so the worst case
  is garbage, not unsafety. Documented in code.
- `pan_pixels(NaN)` jumps to the world center; ignore non-finite input.
- Clamping far coordinates distorts rather than clips (garbage input only).
- Key file read in the viewer is unbounded (user-chosen local path).
- Pack sections may overlap the header or each other (harmless: every
  section is hashed).

## Viewer and renderer polish

- **Verification error can be hidden** (`crates/viewer/src/pack_source.rs`).
  With extra keys, a `BadSignature` from the official key is replaced by the
  dev-key error. Choose the key set by key id, or report the first error
  unless it is `UnknownKey`.
- **Test helpers ship in the renderer's public API**
  (`render_to_rgba*`, `HEADLESS_*`, pollster, `expect()`s in
  `crates/render-wgpu/src/lib.rs`). Move behind a `test-util` feature.
- **GPU tests pass with no GPU** (`crates/render-wgpu/tests/reference.rs`,
  and the GL full-frame test). Fail when `BRUMIE_REQUIRE_GPU=1`.
- No clear message when lavapipe can't present and GL is chosen; surface
  alpha mode left at default (prefer Opaque).
- A `Timeout` from `get_current_texture` leaves the previous frame on screen.
- Failed tiles are cached as `None` (fine for a static pack).
- Draw ranges are unused (relies on sorted indices).
- `MAX_CACHED >= MAX_VISIBLE` is stated only in a comment; make it a
  `const _: () = assert!(...)`.
- `render` doesn't check the target size against the camera.
- `visible_tiles` builds its Vec without `reserve`.
- Report the wgpu GL "scissor not reset before MSAA resolve" bug upstream.

## Test gaps

- MVT: `truncated_input_errors` asserts nothing; no test for an explicit
  closing duplicate point or large valid coordinates; `pbf::key` accepts
  field 0; per-feature word limit checked after the read.
- PMTiles: header fields (bounds, center, e7) untested; the truncation test
  only reaches the `open` branch.
- Pack: tamper test flips only `pack_id` (add section-table and key-id
  flips); duplicate `trusted_keys` test; the writer can emit a manifest over
  the reader's 64 KiB cap (the packer's self-check catches it).
- Packer: overwrite test doesn't check bytes; non-32-byte secret untested;
  `data/tmp` and `.part` files left behind.
- Camera: pan direction, zoom clamp and `zoom_at` limit untested; `In`
  filter tested only through "minor"; the >256-tiles window test doesn't
  assert the kept tiles are nearest the center; deep overzoom (z18–20) has no
  render-level test.
- Viewer: no test for the official-key path, a wrong extra key, or the exit
  code; the overlay test needs system fonts.
- Fuzz targets `pack.rs` and `pmtiles.rs` are not rustfmt-clean.

## Data

- Puy-de-Dôme pack uses a bbox (`scripts/build-puy-de-dome.sh`,
  `2.38,45.28,3.99,46.26`), so neighbouring départements appear cut with
  straight edges. The bbox contains the whole département (margins ~0.4–0.8
  km, from memory: confirm against the OSM boundary). Use Planetiler
  `--polygon` if département-shaped packs are wanted; the v0.1 France base +
  région packs make this moot.
