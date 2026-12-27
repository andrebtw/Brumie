# Plan 4.3a: Camera and driving view — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The map loads tiles without stutter, rotates and tilts (perspective, up to 60°), follows a simulated drive heading-up with a smooth puck, and shows the new road colors, casings, route casing, grey driven trail, arrow puck and blue pin, in the viewer and (rotate, tilt, colors, stutter fix) on the phone.

**Architecture:** Tile decoding and tessellation move to a worker thread in `render-wgpu` (`TilePrep`); the render thread only uploads within a time budget. `core::view::Camera` gains `bearing_deg` and `pitch_deg` with an exact perspective projection, a tilted ground footprint and level-of-detail tile selection; the renderer draws every mesh through a 3×3 projective matrix from core and clips stand-in tiles in the fragment shader instead of with scissor rects. New pure core pieces drive the camera: `Motion::ease_to`, `nav::Glide` (smooth position along the route) and `view::FollowCamera` (heading-up follow mode). The viewer wires them into simulated drives; the phone gets rotate and tilt gestures.

**Tech Stack:** Rust 2024 workspace, `wgpu` 31 + WGSL, `lyon_tessellation` 1, `std::thread` + `Mutex`/`Condvar`/`mpsc::sync_channel` in `render-wgpu`, winit 0.30 in the viewer, Kotlin + Compose gestures on Android. **No new crate anywhere.**

**Spec:** `docs/superpowers/specs/2026-12-26-plan-4-3-driving-view-design.md` ("Plan 4.3a" and the owner decisions), which completes §7.3 of `docs/superpowers/specs/2026-12-25-plan-4-android-design.md` (read it all; §4 anti-goals, §5 constraints and §8 targets apply), and `CLAUDE.md`. Stutter input: `docs/superpowers/followups/plan-4-deferred.md` "Stutter input for 7.3".

**Branch:** `plan-4-3a-camera-driving-view` off master. Commit per task, never push or merge without the owner saying so.

## Global Constraints

- Every Rust and Kotlin source file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`.
- `brumie-core` stays `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, single-threaded, builds for `riscv32imafc-unknown-none-elf`. Core deps stay `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2`. No new crate in any crate (threads in `render-wgpu` use `std` only).
- **Never log or print a coordinate**, camera center, puck position or fix. Test assertion messages carry distances, angles, counts and pixel values only. `PuckPose` implements `Debug` by hand with `pos: <hidden>` (as `MatchedPos` does).
- Core memory stays bounded: `visible_tiles` returns at most `MAX_VISIBLE_TILES = 256`; `Glide` allocates only in `new` (one `RouteLine` per route); `FollowCamera` and `Motion` never allocate.
- Battery: the prep worker blocks on a `Condvar`, never polls. A frame with nothing new to show is not drawn (Task 1). The GPU never draws at 120 Hz while nothing moves (spec §4).
- Reserved colors stay out of base map rules (existing `reserved_colors_not_in_base_map` test): navigation blue `#2F6BFF`, hazard orange `#FF7A2F`, closure red `#E5332A`, police blue `#3346C9`.
- Exact colors (design note, owner's picks): motorway day `#E3E0EF` night `#5A566E`; trunk day `#EEECF4` night `#4A4759`; route casing day `#1E48B8` night `#0B1F5C`; driven trail day `#A9B0BB` night `#4B515B`; puck navigation blue with a white border, no accuracy circle; destination pin navigation blue with a white border and white dot. Casing colors (from the approved mockup, `gen_detail.py`): motorway/trunk casing day `#BCB7D0` night `#2C2A38`; other roads' casing day `#E4E0D8` night `#0C0E11`.
- Exact camera constants (core `view`): `MAX_PITCH_DEG = 60.0`, `CAMERA_DISTANCE_SCREENS = 1.5`, `MIN_DEPTH = 0.05`, `LOD_LEVELS = 3`, `EASE_S = 0.35`, `FOLLOW_PITCH_DEG = 50.0`, `PUCK_SCREEN_Y = 0.75`, `FOLLOW_ZOOM_TAU_S = 1.0`, `FOLLOW_BEARING_TAU_S = 0.3`, `FOLLOW_ENTER_TAU_S = 0.4`. Core `nav`: `GLIDE_EXTRAPOLATE_MAX_S = 1.5`, `GLIDE_BLEND_TAU_S = 0.25`. Render: `UPLOAD_BUDGET_MS = 2.0`, `PREP_RESULTS_CAP = 8`, `STYLE_SWITCH_MAX_MS = 1000`, `HAZE_HEIGHT = 0.38`.
- End of every task: `cargo test --workspace`, `cargo test -p brumie-ffi --features dev-key`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf`. Tasks touching `crates/ffi` or `android/` also: `free -g` (stop if under 4 GB available), `cd android && ./gradlew assembleDebug check`, `scripts/check-apk.sh android/app/build/outputs/apk/debug/app-debug.apk`, `cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings`.
- Reference images: regenerate with `BRUMIE_UPDATE_REFS=1 cargo test -p brumie-render-wgpu --test reference`, then open every changed PNG (Read tool) and say in the task report what it shows; a reference is never regenerated without being looked at.
- Phone steps: the S23 is reached over wireless adb only (`~/Android/Sdk/platform-tools/adb devices`; the port changes on reconnect). If it is not listed, ask the owner to reconnect. Never send a power or sleep key to it. `connectedDebugAndroidTest` uninstalls the app: reload the pack from `/sdcard/Download/` afterwards.

## Review Focus

1. **Bearing wrap and bad camera values** (bearing 350° → 10°, NaN bearing or pitch, pitch 89°, bearing 720°): the camera turns the short way, pitch clamps to 0..=60, NaN counts as 0, nothing panics. → Task 3 `bad_bearing_and_pitch_are_sanitized`; Task 8 `ease_turns_the_short_way`.
2. **Route behind the camera while tilted** (a route that loops back under the car, the trail behind the puck): no spikes, no triangles across the screen. → Task 7 `ground_lines_behind_the_camera_are_clipped`.
3. **Day/night switch while tiles load**: never a patchwork of day and night tiles; old-style results arriving late are never drawn under the new style once it shows. → Task 2 `style_switch_shows_all_at_once`.
4. **Fast fling across a big pack**: the worker's queue follows the camera (stale requests dropped), memory stays bounded. → Task 1 `want_replaces_the_queue`, `results_are_bounded`.
5. **GPS fix behind the gliding puck, car stopped, route switch**: the puck never moves backward on one route, stops extrapolating after 1.5 s, never holds NaN. → Task 9 `glide_never_moves_backward`, `glide_stops_after_extrapolate_max`, `glide_ignores_bad_speed`.

---

### Task 1: Tiles prepared off the render thread

**Files:**
- Create: `crates/render-wgpu/src/prep.rs`
- Modify: `crates/render-wgpu/src/lib.rs` (`render`, `RenderOutcome`, test helpers), `crates/ffi/src/map.rs`, `crates/ffi/src/pack.rs` (`TileSource for PackHandle`), `crates/viewer/src/app.rs` (`UserEvent::Tiles`), `crates/render-wgpu/tests/reference.rs` (call sites)

**Interfaces:**
- Produces (`render-wgpu`):
  ```rust
  pub struct PrepJob { pub key: CacheKey, pub style: Arc<Style>, pub pixel_ratio: f32 }
  pub struct PreparedTile { pub key: CacheKey, pub mesh: Option<TileMesh> }   // None: nothing to draw
  pub struct TilePrep { /* one worker thread, Mutex<VecDeque<PrepJob>> + Condvar, sync_channel(PREP_RESULTS_CAP) */ }
  impl TilePrep {
      pub fn spawn(source: Arc<dyn TileSource + Send + Sync>, notify: Arc<dyn Fn() + Send + Sync>) -> TilePrep;
      pub fn want(&self, jobs: Vec<PrepJob>);       // replaces the queue (order kept: nearest first); skips the key being prepared
      pub fn try_recv(&self) -> Option<PreparedTile>;
      pub fn in_flight(&self) -> usize;              // queued + being prepared + finished but not received
  }   // Drop: stop flag, notify the Condvar, join
  pub enum TileFeed<'a> {
      Inline { source: &'a dyn TileSource, max_new_tiles: usize },   // tests and reference images: prepared in render()
      Worker(&'a TilePrep),
  }
  pub struct RenderOutcome { pub pending_tiles: usize, pub uploaded_tiles: usize }
  impl MapRenderer {
      pub fn render(&mut self, device, queue, target, camera: &Camera, style: &Style, feed: TileFeed<'_>) -> RenderOutcome;
      pub fn has_ready_tiles(&self, prep: &TilePrep) -> bool;   // a result waits to be uploaded
  }
  ```
  Worker mode per frame: drain `try_recv` and upload until `UPLOAD_BUDGET_MS` of wall time is spent (at least one upload when any is ready; leftover results stay in the channel), then `want()` every visible key that is neither cached nor already wanted this generation. The worker calls `notify` after each result. `tessellate_tile` keeps running inside `catch_unwind` per feature as today; a panic in the worker thread outside it drops that job only.
- `ffi`: `MapView` owns a `TilePrep` spawned on first attach with the pack (`impl TileSource for PackHandle`, so `Arc<PackHandle>` coerces) and a no-op `notify`. `render_frame` skips acquiring and drawing when no input was applied, no motion is active, the camera and style equal the last drawn ones and `!has_ready_tiles`; it still returns `true` while `prep.in_flight() > 0`. `MAX_NEW_TILES_PER_FRAME` is deleted.
- Viewer: `TilePrep` with `notify` sending `UserEvent::Tiles`, which requests a redraw.

- [ ] **Step 1: Write the failing tests** (`prep.rs`, with a `TileSource` stub that counts calls and can block on a `Barrier`):
  ```rust
  #[test] fn prepares_wanted_tiles_and_notifies()   // want 3 jobs → 3 results with those keys, notify called 3 times
  #[test] fn want_replaces_the_queue()              // worker blocked on job A; want [B, C]; then want [D]: results are A then D only
  #[test] fn results_are_bounded()                  // want 50 jobs, never recv: after the worker blocks, in_flight() == 50 and at most PREP_RESULTS_CAP + 1 meshes exist (count TileMesh allocs via the stub's call count ≤ PREP_RESULTS_CAP + 1)
  #[test] fn missing_tile_gives_none()              // stub returns None → PreparedTile { mesh: None }
  #[test] fn drop_joins_the_worker()                // drop while a job runs: returns after the job, stub sees no later call
  ```
  And in `lib.rs` tests (headless, skip when no adapter): `worker_feed_matches_inline_frame` — render one Clermont camera with `Worker` until `pending_tiles == 0` (loop, max 200 frames, `sleep(1 ms)` between) and compare to the `Inline { max_new_tiles: usize::MAX }` frame: identical RGBA.
- [ ] **Step 2: Run** `cargo test -p brumie-render-wgpu prep worker_feed` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** `prep.rs`, `TileFeed` in `render`, and the call sites (reference tests and helpers use `Inline`; `render_budgeted_frames`/`render_frame_sequence` keep their `max_new_tiles` argument through `Inline`).
- [ ] **Step 4: Wire** the viewer and `ffi`, including the skipped idle frame. Add `idle_frame_is_not_drawn` in `ffi` (desktop, no surface: call `render_frame` twice with no input; `frames_rendered()` unchanged and no panic).
- [ ] **Step 5: Run** all end-of-task checks including the Android ones — Expected: PASS.
- [ ] **Step 6: Commit** — `perf(render): prepare tiles on a worker thread, upload within a time budget`.

### Task 2: Tile-loading gaps, phone measurement

**Files:**
- Modify: `crates/render-wgpu/src/lib.rs` (style switch, stand-in recency), `crates/render-wgpu/src/cache.rs` (`touch`), `crates/render-wgpu/src/tessellate.rs` (`tessellate_tile` gains `pixel_ratio`), `docs/superpowers/followups/plan-4-deferred.md`

**Interfaces:**
- Produces:
  ```rust
  pub fn tessellate_tile(tile: &Tile, style: &Style, style_zoom: u8, tile_zoom: u8, pixel_ratio: f32) -> TileMesh;
  // tolerance = TOLERANCE_PX / pixel_ratio in logical px (0.25 device px); bad ratios count as 1 (Camera::effective_pixel_ratio rules)
  impl<V> TileCache<V> { pub fn touch(&mut self, key: &CacheKey); }   // marks used, like get, without returning
  ```
  `StyleGeneration` bumps on a style change **or** an effective pixel ratio change, so meshes of another ratio are never reused. **Style switch:** after a bump, the renderer keeps drawing the previous generation's meshes and background for every visible tile until all visible tiles have a mesh of the new generation, or `STYLE_SWITCH_MAX_MS` passed; then it shows the new generation everywhere in one frame. Stand-ins drawn in a frame are `touch`ed.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn touched_keys_survive_eviction()        // cache.rs: fill to MAX_CACHED_TILES, touch the oldest, insert one more: the touched key is still there, the next oldest is gone
  #[test] fn tolerance_is_in_device_px()            // tessellate.rs: a circle-like ring tessellated at ratio 1 and at 3 → more vertices at 3
  #[test] fn style_switch_shows_all_at_once()       // lib.rs headless: render_frame_sequence over day frames (budget 2) until done, then night frames (budget 2):
                                                    // every night-sequence frame before pending == 0 equals the last day frame byte for byte;
                                                    // the first frame with pending == 0 equals the Inline night frame
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-render-wgpu` — Expected: the three new tests FAIL.
- [ ] **Step 3: Implement** the three changes (the worker passes `PrepJob::pixel_ratio`, filled since Task 1 from `camera.effective_pixel_ratio() as f32`; `Inline` passes the same).
- [ ] **Step 4: Run** all end-of-task checks including the Android ones — Expected: PASS. Reference images unchanged at ratio 1 (the tests render at 1).
- [ ] **Step 5: Phone measurement.** `./gradlew installDebug`, load the Puy-de-Dôme pack. With the frame stats overlay: (a) first 5 s after opening, (b) pan and fling over Clermont for 20 s, (c) double taps across whole zooms, (d) day/night switch. Record fps, p95 frame time and cpu p95 for each in `plan-4-deferred.md` next to the old numbers, rewrite "Stutter input for 7.3" as fixed or re-list what is left (the zoom-out area never shown before is expected to stay empty for a frame or two: record it). Target: p95 under 8.3 ms in (a)–(c).
- [ ] **Step 6: Commit** — `fix(render): atomic style switch, stand-ins kept, device-px tolerance`.

### Task 3: Camera bearing and pitch

**Files:**
- Modify: `crates/core/src/view/mod.rs`, every `Camera { … }` literal (15, in `core`, `render-wgpu`, `ffi`, `viewer`), callers of `world_to_screen`/`screen_to_world`

**Interfaces:**
- Produces (`core::view`):
  ```rust
  pub struct Camera { /* as today */ pub bearing_deg: f64, pub pitch_deg: f64 }
  // bearing_deg: compass direction at the top of the screen (0 = north up, 90 = east up).
  // pitch_deg: 0 = looking straight down, up to MAX_PITCH_DEG.
  impl Camera {
      pub fn effective_bearing(&self) -> f64;   // NaN/inf → 0, wrapped to [0, 360)
      pub fn effective_pitch(&self) -> f64;     // NaN → 0, clamped to 0..=MAX_PITCH_DEG
      pub fn world_to_screen(&self, p: WorldPoint) -> Option<[f32; 2]>;   // None when depth ≤ MIN_DEPTH (behind the camera)
      pub fn screen_to_world(&self, s: [f32; 2]) -> Option<WorldPoint>;   // None above the horizon
      pub fn depth(&self, p: WorldPoint) -> f64;                          // W below; 1.0 everywhere at pitch 0
      pub fn local_to_clip(&self) -> [[f64; 3]; 3];                       // column-major; "local px" = (p - center) * scale, not rotated
      pub fn tile_clip_matrix(&self, tile: TileId, extent: f64) -> [[f32; 3]; 3];   // mesh units 0..extent → clip (x, y, w), computed in f64
      pub fn footprint(&self) -> [WorldPoint; 4];                         // ground under the screen corners: TL, TR, BR, BL
      pub fn center_for(&self, anchor: WorldPoint, screen: [f32; 2]) -> WorldPoint;   // center putting `anchor` at `screen`
      pub fn drag(&mut self, from: [f32; 2], to: [f32; 2]);              // ground point under `from` ends under `to`
      pub fn rotate_about(&mut self, delta_deg: f64, anchor: [f32; 2]);   // positive = map turns clockwise; anchor's ground point stays put
      pub fn tilt_by(&mut self, delta_deg: f64);                          // about the screen center, clamped
  }
  ```
  Projection (exact). Let `s` be today's scale, `(hx, hy)` the half size, `θ = effective_pitch`, `D = CAMERA_DISTANCE_SCREENS × height` (px). Local px `l = (p − center) × s`, rotated by the bearing so the bearing's direction points to screen up: `(x, y)`. Then `W = (D − y·sinθ) / D`, `screen = (hx + x / W, hy + y·cosθ / W)`. Inverse for a screen offset `(u, v)`: `y = v·D / (D·cosθ + v·sinθ)` (no ground point when the denominator ≤ 0), `x = u·W`. At pitch 0 and bearing 0 every existing result is unchanged (existing tests stay as they are, with `Option` unwrapped). With D = 1.5 screens and pitch ≤ 60° the horizon is never on screen. `pan_pixels(dx, dy)` becomes `drag(mid − d, mid)` with `mid` the screen center; `zoom_at` keeps the anchor's ground point under the anchor.

- [ ] **Step 1: Write the failing tests** (`view/mod.rs`):
  ```rust
  #[test] fn flat_camera_is_unchanged()             // bearing 0, pitch 0: world_to_screen/screen_to_world equal the old formulas on 20 sample points (1e-3 px)
  #[test] fn bearing_points_heading_up()             // bearing 90: a point east of the center is straight above it on screen (x within 1e-3, y smaller)
  #[test] fn tilted_round_trip()                    // bearing 37, pitch 55: screen → world → screen within 1e-2 px for a 9×9 grid over the viewport
  #[test] fn tilt_shrinks_the_far_side()             // pitch 50: depth at the top edge's ground point > 1 > depth at the bottom edge's
  #[test] fn footprint_is_a_trapezoid_when_tilted()  // pitch 60, bearing 0: top edge wider than bottom edge (world units), both edges horizontal
  #[test] fn matrix_matches_world_to_screen()        // tile_clip_matrix applied to the 4 mesh corners of 3 visible tiles == world_to_screen converted to clip, within 1e-4
  #[test] fn drag_keeps_ground_under_finger()        // pitch 45, bearing 20: after drag(a, b), screen_to_world(b) == old screen_to_world(a) within 1e-9 world units
  #[test] fn rotate_about_keeps_anchor()              // rotate_about(30, a): ground under a unchanged; bearing += 30 (mod 360)
  #[test] fn center_for_places_anchor()               // world_to_screen(anchor) == screen after center = center_for(anchor, screen)
  #[test] fn bad_bearing_and_pitch_are_sanitized()    // NaN/inf/720/-90 bearing, NaN/89/-5 pitch: effective values are 0/0/0/270 and 0/60/0; no panic in any method
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core view` — Expected: FAIL (fields missing).
- [ ] **Step 3: Implement**, add `bearing_deg: 0.0, pitch_deg: 0.0` to every literal and handle the `Option`s at the call sites (the viewer's right click ignores a click with no ground point; the renderer's `tile_screen`/`screen_rect` users are replaced in Task 5, so map them with `unwrap_or` for now).
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS, reference images unchanged.
- [ ] **Step 5: Commit** — `feat(core): camera bearing and pitch with perspective projection`.

### Task 4: Tilted footprint and level of detail

**Files:**
- Modify: `crates/core/src/view/mod.rs` (`visible_tiles`)

**Interfaces:**
- Produces: `Camera::visible_tiles(&self, min_zoom: u8, max_zoom: u8) -> Vec<TileRequest>` (same signature), now covering `footprint()` (a convex quad) with disjoint tiles of mixed zooms, nearest first (sorted by the smallest `depth` of the tile's corners, ties by distance to the center as today).
  Algorithm: `z0 = floor(zoom)` clamped to `[min_zoom, max_zoom]`. Start from the tiles at `zmin = max(min_zoom, z0 − LOD_LEVELS)` covering the footprint's bounding box. Keep a tile only if it intersects the footprint quad (separating-axis test). A kept tile at zoom `z` whose corners' smallest depth `w` (clamped to ≥ 1) wants `z0 − floor(log2(w))` (clamped to ≥ `zmin`) is split into its four children while `z` is below that; else it is emitted with `draw == source`. Over `MAX_VISIBLE_TILES`: retry with `z0 − 1`, then the existing 16 × 16 last resort around the center tile. Overzoom keeps today's rule (`draw.z ≤ max_zoom`).

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn flat_view_keeps_todays_tiles()      // pitch 0, bearing 0: identical output to the old function for the existing test cameras
  #[test] fn tilted_view_covers_the_footprint()  // pitch 60, bearing 30, 1080×2340 at ratio 2.75, zoom 16.4: the ground point of every screen point on a 20×40 grid lies in exactly one returned tile
  #[test] fn far_tiles_use_lower_zoom()          // same camera: the tile under the bottom center is z16, the one under the top center is z15 or lower; no tile below z13
  #[test] fn tiles_are_disjoint()                // no returned tile is an ancestor of another
  #[test] fn tilted_count_is_small()             // same camera: count ≤ 64; at zoom 10 over Puy-de-Dôme's area: ≤ MAX_VISIBLE_TILES
  #[test] fn rotated_flat_view_skips_corner_tiles() // pitch 0, bearing 45: fewer tiles than the bounding box holds, all intersecting the rotated viewport
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core view` — Expected: the new tests FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(core): tile selection for tilted views with level of detail`.

### Task 5: Perspective renderer

**Files:**
- Modify: `crates/render-wgpu/src/shader.wgsl`, `crates/render-wgpu/src/lib.rs`, `crates/render-wgpu/src/tessellate.rs` (overlay in local px), `crates/render-wgpu/tests/reference.rs` (+ new PNGs)

**Interfaces:**
- Consumes: `Camera::tile_clip_matrix`, `local_to_clip`, `footprint`, `effective_pitch` (Task 3); `visible_tiles` (Task 4).
- Produces: one uniform layout for every draw:
  ```rust
  #[repr(C)] struct DrawUniform { m: [[f32; 4]; 3], clip: [f32; 4], srgb_target: f32, _pad: [f32; 3] }
  // m: the 3×3 matrix (columns padded to vec4) from mesh/local/screen units to clip (x, y, w); clip: x0, y0, x1, y1 in the mesh's own units
  ```
  The vertex shader outputs `vec4(c.x, c.y, 0.0, c.z)` and passes the mesh position; the fragment shader discards outside `clip`. Scissor rects are gone. A tile's own mesh clips to `[0, 0, MESH_EXTENT, MESH_EXTENT]`; a stand-in clips to the requested tile's area expressed in the stand-in's mesh units. Overlay lines are tessellated in local px (Task 3's definition) and clipped (Liang–Barsky, existing code) to the footprint's bounding box in local px plus the line width; they draw with `local_to_clip`. Uniform slots: `MAX_VISIBLE_TILES` for tiles, then one for ground overlays and one for screen-space overlays. **Haze** when pitched: a screen-space quad over the top `HAZE_HEIGHT` of the screen, from the style background at alpha `pitch / MAX_PITCH_DEG` at the top edge to alpha 0, drawn after ground overlays.

- [ ] **Step 1: Write the failing reference tests** (`reference.rs`): `tilted_day` (Clermont pack camera of `clermont_day.png`, bearing 30, pitch 50) and `rotated_night` (synthetic tiles, bearing 120, pitch 0). Generate them only after Step 3, and look at them.
- [ ] **Step 2: Run** `cargo test -p brumie-render-wgpu --test reference` — Expected: FAIL (missing PNGs / methods).
- [ ] **Step 3: Implement** shader, uniform, clip-rect stand-ins, ground-space overlay and haze. Existing references must still match unchanged (flat camera); if any differs by more than the existing tolerance, stop and report.
- [ ] **Step 4: Generate and inspect** `tilted_day.png` and `rotated_night.png`: roads continuous across tile borders, no gaps or seams between zoom levels, haze at the top of the tilted one only. Run `gl_frame_covers_whole_target` and the stand-in tests unchanged.
- [ ] **Step 5: Run** all end-of-task checks including the Android ones — Expected: PASS.
- [ ] **Step 6: Commit** — `feat(render): perspective drawing, shader-clipped stand-ins, haze`.

### Task 6: Road colors, widths and casings

**Files:**
- Modify: `crates/core/src/style.rs`, `crates/render-wgpu/src/tessellate.rs` (width per zoom), `docs/design/README.md` (new "Map colors" section with the values below), reference PNGs (regenerated)

**Interfaces:**
- Produces:
  ```rust
  pub enum Width { Fixed(f32), Stops(&'static [(u8, f32)]) }   // stops: (style zoom, logical px), linear between, constant outside
  impl Width { pub fn at(&self, style_zoom: u8) -> f32; }
  pub enum Paint { Fill(Rgba), Line { color: Rgba, width: Width } }
  ```
  Palette: motorway and trunk as in Global Constraints; casings: motorway/trunk `major_casing`, all other road classes `casing` (values in Global Constraints). Every road class gets a casing rule (same filter and `min_zoom`, width = fill width + 2.0 px at style zoom ≥ 13, + 1.0 px below). Orders: casings `20..=25` (minor … motorway), fills `30..=35`, so all casings draw under all fills. Fill widths (logical px) at style zooms 10 / 13 / 15 / 17: motorway 2.5 / 5 / 8 / 14; trunk 2.5 / 4.5 / 7 / 12; primary 2 / 4 / 7 / 12; secondary 1.5 / 3.5 / 6 / 11; tertiary 1 / 3 / 5 / 10; minor/service/track/path (from z12) 1 / 2 / 3.5 / 8. *(Widths and casing widths: plan writer's call, matched to the approved mockup; adjust after the owner looks.)*

- [ ] **Step 1: Write the failing tests** (`style.rs`):
  ```rust
  #[test] fn road_colors_exact()            // motorway/trunk fills and both casing colors, day and night, equal the Global Constraints values
  #[test] fn every_road_class_has_a_casing() // for each class: one casing rule, color = casing (major for motorway/trunk), order below every fill order
  #[test] fn casing_is_wider_than_fill()     // at style zooms 10..=18, casing width at(z) == fill at(z) + (2.0 if z >= 13 else 1.0)
  #[test] fn width_stops_interpolate()       // Width::Stops(&[(10, 2.0), (12, 4.0)]): at(9) 2.0, at(11) 3.0, at(14) 4.0
  ```
  `reserved_colors_not_in_base_map` keeps passing with the new colors.
- [ ] **Step 2: Run** `cargo test -p brumie-core style` — Expected: FAIL.
- [ ] **Step 3: Implement** and update `tessellate.rs` to use `width.at(style_zoom)`.
- [ ] **Step 4: Regenerate and inspect** every reference PNG (all change): lavender motorways, visible casings, no amber left. Update `docs/design/README.md`.
- [ ] **Step 5: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 6: Commit** — `feat(style): lavender motorways, road casings, widths per zoom`.

### Task 7: Route casing, driven trail, puck and pin

**Files:**
- Modify: `crates/core/src/style.rs` (overlay colors), `crates/render-wgpu/src/tessellate.rs`, `crates/render-wgpu/src/lib.rs`, `crates/viewer/src/drive_ui.rs`, `crates/viewer/src/routing_ui.rs`, `crates/viewer/src/app.rs`, `crates/render-wgpu/tests/reference.rs` (+ new PNGs)

**Interfaces:**
- Produces:
  ```rust
  // core::style
  pub struct OverlayColors { pub route_casing: Rgba, pub trail: Rgba }
  impl OverlayColors { pub const DAY: Self; pub const NIGHT: Self; }   // values in Global Constraints
  // render-wgpu
  pub struct OverlayLine { pub points: Vec<WorldPoint>, pub color: Rgba, pub width_px: f32, pub casing: Option<Casing> }
  pub struct Casing { pub color: Rgba, pub width_px: f32 }   // total width, drawn just under its line
  pub struct Puck { pub pos: WorldPoint, pub heading_deg: f32 }
  pub struct MapOverlay { pub lines: Vec<OverlayLine>, pub puck: Option<Puck>, pub pin: Option<WorldPoint> }
  impl MapRenderer { pub fn set_overlay(&mut self, overlay: MapOverlay); }   // replaces set_overlay_lines
  ```
  Lines are ground overlays (Task 5). Puck and pin are screen-space meshes at the projected point (skipped when `world_to_screen` is `None`), not foreshortened: puck = the mockup arrow (tip (0, −15), (12, 12), notch (0, 6), (−12, 12), logical px) in `NAV_BLUE` with a 3.5 px white border, rotated by `heading_deg − bearing`; pin = the mockup teardrop (24 px wide, tip at the point, head center 21 px above, white dot r 4.5) in `NAV_BLUE` with a 2 px white border, upright. Draw order: tiles, lines, haze, pin, puck. Widths (from the mockup): route fill 12 px with an 17 px casing; trail 14 px, no casing.
  Viewer: the driving route is two lines, driven part in `trail` and the rest in `NAV_BLUE` with the route casing; the old position dot is replaced by `Puck` (until Task 11: at `state.matched`, heading from the route, or the last fix when off route); `pin` at the route's destination in both the route choice and driving screens. Route-choice lines keep their colors, no casing.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn casing_draws_under_its_line()                // tessellate: casing triangles come before the line's, wider by the difference
  #[test] fn ground_lines_behind_the_camera_are_clipped() // pitch 60: a line from 5 screen heights behind the center to 2 ahead: every vertex, through local_to_clip, has w > MIN_DEPTH
  #[test] fn puck_turns_with_heading_minus_bearing()      // heading 90, bearing 90: the tip vertex is straight above the puck's screen point
  #[test] fn hidden_puck_is_skipped()                     // puck behind the camera: no puck vertices
  ```
  Reference images: `driving_day` and `driving_night` (synthetic tiles, pitch 50, bearing 20, a route with a turn, trail behind the puck, pin ahead).
- [ ] **Step 2: Run** `cargo test -p brumie-render-wgpu` — Expected: FAIL.
- [ ] **Step 3: Implement** renderer and viewer changes. `route_lines.png` changes only if the casing API changed it (route-choice lines have no casing): it must still match.
- [ ] **Step 4: Generate and inspect** `driving_day.png` and `driving_night.png` against the mockup's look (casing visible, trail grey, puck white-bordered, pin upright).
- [ ] **Step 5: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 6: Commit** — `feat(render): route casing, driven trail, arrow puck, destination pin`.

### Task 8: Eased camera moves, rotate and tilt gestures

**Files:**
- Modify: `crates/core/src/view/motion.rs`, `crates/ffi/src/map.rs`, `android/app/src/main/kotlin/org/brumie/app/map/MapGestures.kt`, `android/app/src/androidTest/kotlin/org/brumie/app/MapLifecycleTest.kt` (call sites)
- Create: `android/app/src/main/kotlin/org/brumie/app/map/TwoFingerGesture.kt`, `android/app/src/test/kotlin/org/brumie/app/map/TwoFingerGestureTest.kt`

**Interfaces:**
- Produces (core):
  ```rust
  pub struct CameraPose { pub center: WorldPoint, pub zoom: f64, pub bearing_deg: f64, pub pitch_deg: f64 }
  impl Camera { pub fn pose(&self) -> CameraPose; pub fn set_pose(&mut self, p: CameraPose); }   // set_pose sanitizes like the setters
  impl Motion { pub fn ease_to(&mut self, camera: &Camera, to: CameraPose, duration_s: f64); }  // replaces running motion
  ```
  Ease: ease-out cubic over `duration_s` (default callers use `EASE_S`); center linear in world space, zoom linear, bearing along the shorter arc, pitch linear; the last step sets exactly `to` (bearing wrapped). Flings keep working when tilted (they use `pan_pixels`).
- Produces (ffi): `pan(dx, dy, x, y)` (finger position after the move; the folded shift is applied as `drag(last − shift, last)` after the pinch scale), `rotate_by(delta_deg: f32, x: f32, y: f32)`, `tilt_by(delta_deg: f32)`, getters `camera_bearing()`, `camera_pitch()`. `PendingInput` folds rotation (sum, last anchor) and tilt (sum); apply order: pinch scale, shift, rotation, tilt, then the motion request. Rotation and tilt count as finger moves (they turn a queued fling into a stop).
- Produces (Kotlin): `internal class TwoFingerGesture(touchSlopPx: Float)` with `fun classify(dy1: Float, dy2: Float, dx1: Float, dx2: Float, fingerAngleDeg: Float, spanRatio: Float, rotationDeg: Float): Mode` where `enum class Mode { Undecided, Tilt, PinchRotate }`. Tilt when both fingers moved vertically in the same direction past the touch slop, each finger's vertical move ≥ 2× its horizontal move, the line between the fingers within 30° of horizontal, and `|spanRatio − 1| < 0.1`; otherwise `PinchRotate` once any move passes the slop. The decision holds for the rest of the gesture. In `PinchRotate`, rotation applies only after the gesture's accumulated rotation passes 8°, then fully (no jump: the 8° are applied too). Tilt: `0.3°` per dp of the centroid's vertical move, up = more tilt.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  // motion.rs
  #[test] fn ease_ends_exactly_on_target()      // after stepping past EASE_S: pose == target (bearing wrapped)
  #[test] fn ease_turns_the_short_way()        // 350 → 10: every intermediate bearing within [350, 360) ∪ [0, 10]
  #[test] fn fling_works_when_tilted()          // pitch 45: a fling moves the center and ends
  // ffi map.rs
  #[test] fn rotation_and_tilt_fold()           // rotate_by(10), rotate_by(5), tilt_by(20) then render_frame: bearing 15, pitch 20
  #[test] fn rotation_stops_a_queued_fling()
  #[test] fn flat_pan_is_unchanged()            // pitch 0: pan(dx, dy, x, y) moves the camera exactly as the old pan(dx, dy)
  ```
  Kotlin (`TwoFingerGestureTest`): `parallelVerticalMoveIsTilt`, `pinchIsNotTilt`, `fingersOneAboveTheOtherAreNotTilt`, `smallRotationIsIgnoredUntil8Degrees`, `decisionHolds`.
- [ ] **Step 2: Run** `cargo test -p brumie-core motion` and `cargo test -p brumie-ffi map` and `cd android && ./gradlew testDebugUnitTest` — Expected: FAIL.
- [ ] **Step 3: Implement** core, ffi and Kotlin (MapGestures uses `calculateRotation()` and the classifier for two-finger gestures; one-finger behavior unchanged).
- [ ] **Step 4: Run** all end-of-task checks including the Android ones — Expected: PASS.
- [ ] **Step 5: Phone check.** `./gradlew installDebug`, load the pack: two-finger rotate, two-finger tilt up to 60°, pinch without accidental rotation, pan and fling while tilted (the map stays under the finger), all at 120 Hz on the frame stats overlay. The phone has no recenter or compass yet (7.4): rotate back by hand. Note p95 while panning tilted in `plan-4-deferred.md`.
- [ ] **Step 6: Commit** — `feat(map): eased camera moves, rotate and tilt gestures`.

### Task 9: Smooth position along the route

**Files:**
- Create: `crates/core/src/nav/glide.rs`
- Modify: `crates/core/src/nav/line.rs` (`RouteLine::point_at`), `crates/core/src/nav/mod.rs` (exports)

**Interfaces:**
- Produces:
  ```rust
  pub struct PuckPose { pub pos: LonLat, pub heading_deg: f32, pub along_m: f64, pub segment: u32, pub on_route: bool }   // Debug hides pos
  pub struct Glide { /* RouteLine, anchor along/time/speed, shown along, last step time, off-route pose */ }
  impl Glide {
      pub fn new(route: &Route) -> Glide;                         // build again on every route switch (generation change)
      pub fn on_fix(&mut self, state: &NavState, fix: &Fix);      // OnRoute/Arrived with a match: anchor = (matched.along_m, fix.time_ms, speed); else off-route pose from the fix
      pub fn at(&mut self, now_ms: u64) -> Option<PuckPose>;      // None before the first fix
  }
  pub fn split_route(shape: &[LonLat], pose: &PuckPose) -> (Vec<LonLat>, Vec<LonLat>);   // driven ..= pose.pos, pose.pos ..= end
  pub(crate) fn RouteLine::point_at(&self, along_m: f64) -> (LonLat, f32, u32);       // position, bearing, segment; clamped to the line
  ```
  On route: `target = anchor_along + speed × min(now − anchor_time, GLIDE_EXTRAPOLATE_MAX_S)`, clamped to the route length; `shown += (target − shown) × (1 − e^(−dt / GLIDE_BLEND_TAU_S))`, and `shown` never decreases. Heading = the route's bearing at `shown`. Off route: the position blends toward the last fix with the same time constant (in local metres), heading = fix bearing when its speed ≥ `HEADING_MIN_SPEED_MPS`, else unchanged. NaN, negative or infinite speed counts as 0; time going backwards counts as dt 0.

- [ ] **Step 1: Write the failing tests** (`glide.rs`, straight 1 km test route):
  ```rust
  #[test] fn glide_moves_between_fixes()            // fix at 100 m, 20 m/s, t0; at t0+500 ms: along in (100, 110]
  #[test] fn glide_never_moves_backward()          // next fix at 105 m while shown is 112 m: shown stays ≥ 112 at every later step until passed
  #[test] fn glide_stops_after_extrapolate_max()   // no fix for 5 s at 20 m/s: along ≤ 100 + 20 × 1.5 + 1e-6
  #[test] fn glide_ignores_bad_speed()             // NaN, -3, inf speeds: no NaN in the pose, along stays at the anchor
  #[test] fn glide_off_route_follows_the_fix()     // OffRoute state: pose converges to the fix (< 1 m after 2 s), on_route false
  #[test] fn split_route_meets_at_the_puck()       // driven.last() == ahead.first() == pose.pos; driven + ahead cover the shape in order
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core glide` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(nav): smooth puck position along the route`.

### Task 10: Follow camera

**Files:**
- Create: `crates/core/src/view/follow.rs`
- Modify: `crates/core/src/view/mod.rs` (exports)

**Interfaces:**
- Produces:
  ```rust
  pub struct FollowInput { pub puck: WorldPoint, pub heading_deg: f32, pub speed_mps: f32, pub distance_to_maneuver_m: f64 }   // INFINITY when none
  pub struct FollowCamera { /* smoothed zoom, bearing, pitch, puck screen offset */ }
  impl FollowCamera {
      pub fn new() -> Self;
      pub fn step(&mut self, camera: &mut Camera, input: &FollowInput, dt_s: f64);
  }
  pub fn follow_zoom(speed_mps: f32, distance_to_maneuver_m: f64) -> f64;
  ```
  `follow_zoom`: by speed in km/h, linear between ≤ 20 → 17.0, 50 → 16.3, 80 → 15.6, 110 → 15.0, ≥ 130 → 14.6; when `distance_to_maneuver_m < 300`, add `0.6 × (1 − d / 300)`; clamp to `14.5..=17.5`; NaN speed counts as 0. *(Curve: plan writer's call, spec §10.)* `step`: zoom → `follow_zoom` with `FOLLOW_ZOOM_TAU_S`, bearing → heading along the shorter arc with `FOLLOW_BEARING_TAU_S`, pitch → `FOLLOW_PITCH_DEG` with `FOLLOW_ENTER_TAU_S`; the puck's screen point moves from where it was on the first step to `(0.5 × width, PUCK_SCREEN_Y × height)` with `FOLLOW_ENTER_TAU_S`; then `center = center_for(puck, that point)` (exact every frame, so the puck never lags the camera).

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn follow_zoom_curve()                   // 0 km/h → 17.0, 80 → 15.6, 200 → 14.6; monotonic non-increasing in speed; near maneuver ≥ far; bounds
  #[test] fn puck_settles_low_center()             // 3 s of 1/120 s steps: puck's screen point within 1 px of (w/2, 0.75 h)
  #[test] fn heading_up_after_settling()           // heading 135: bearing within 0.5° of 135 after 3 s; pitch within 0.5° of 50
  #[test] fn turns_the_short_way()                 // heading jumps 350 → 10: bearing passes through 0, never 180
  #[test] fn bad_dt_and_inputs_are_safe()          // dt NaN/negative/huge (clamped to MAX_STEP_S), NaN heading: no NaN in the camera
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core follow` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(view): heading-up follow camera`.

### Task 11: Viewer driving view, owner check

**Files:**
- Modify: `crates/viewer/src/app.rs`, `crates/viewer/src/drive_ui.rs`, `crates/viewer/src/sim.rs` (`SimDrive::now_ms`), `docs/superpowers/followups/plan-4-deferred.md`

**Interfaces:**
- Consumes: `Glide`, `split_route` (Task 9), `FollowCamera` (Task 10), `Motion::ease_to` (Task 8), `MapOverlay` (Task 7).
- Produces: `Drive` owns a `Glide` (rebuilt on each generation change) and feeds it every fix; `Drive::pose(now_ms) -> Option<PuckPose>`; `SimDrive::now_ms(&self) -> u64` (the simulator's clock, so time speeds work). Each drive frame: pose → `split_route` → overlay (trail, route with casing, puck, pin); in follow mode `FollowCamera::step`. Keys (search box closed): `c` follow mode on/off (on when a drive starts; any drag, wheel, rotate or tilt turns it off), `q`/`e` rotate −15°/+15° eased, `r`/`f` tilt +10°/−10° eased, `x` north up and flat eased. Shift + left drag: horizontal moves rotate (0.25° per px), vertical moves tilt (0.25° per px, up = more). The viewer redraws continuously only while a drive moves or a motion runs.

- [ ] **Step 1: Write the failing tests** (pure functions in `app.rs` / `drive_ui.rs`): `camera_keys_map` (`c q e r f x` map to their actions, and are text while the search box is open), `drag_leaves_follow_mode`, `drive_pose_uses_sim_clock` (at time speed 4, `pose(now)` advances 4× faster than at 1).
- [ ] **Step 2: Run** `cargo test -p brumie-viewer` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks, then `cargo run --release -p brumie-viewer -- data/puy-de-dome.brumiepack --key keys/dev.pub --key-id 0`: start a simulated drive (`d`), check follow mode, the puck gliding with no jumps at 1 Hz fixes, the trail turning grey behind it, rotate/tilt keys, Shift-drag, `c` to come back to follow, night mode (`n`), a missed turn (`w`).
- [ ] **Step 5: Owner check.** Ask the owner to try the same in the viewer and the phone build from Task 8 (rotate, tilt, colors, no stutter). Record their verdict and any tuning asks in `plan-4-deferred.md` under "Plan 4.3a". Tuning the zoom curve, widths or constants is a follow-up commit, not a re-plan.
- [ ] **Step 6: Commit** — `feat(viewer): follow mode, smooth puck and trail in simulated drives`.
