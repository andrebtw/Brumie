# Plan 4.2: Drive-following logic — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Core follows a drive along a route (matching, progress, off route, rerouting, arrival), wrong exits at the next maneuver junction are routed in the background so a missed turn switches at once, and the owner tries it all in the viewer with simulated drives.

**Architecture:** A new core module `nav` (no_std, single-threaded) holds a `NavSession`: it matches each fix to the route, reports a `NavState`, and lists the routing jobs it wants (`NavJob`) without running them. Core routing gains what reroutes need: a bearing-aware origin, routes from a given edge, escaping a forbidden origin road (R9), U-turns at pack borders, and a shrinkable scratch. `crates/host` gets two routing threads (urgent and background) and a `NavDriver` that glues a session to them; the viewer uses the same `NavDriver` as the phone will. The viewer gets a simulated drive (generated fixes only) and moves `route_choices` off the UI thread. Task 1 fixes the render-thread crash carried over from Plan 4.1.

**Tech Stack:** Rust 2024 workspace (toolchain 1.99), `std::thread` + `Mutex`/`Condvar`/`mpsc` in `host`, `wgpu` 31 error handler in `ffi`, winit 0.30 user events in the viewer, Kotlin for Task 1. **No new crate anywhere** (the viewer's PRNG is hand-written).

**Spec:** `docs/superpowers/specs/2026-12-25-plan-4-2-nav-design.md` (the choices), which completes §7.2 of `docs/superpowers/specs/2026-12-25-plan-4-android-design.md` (read it all; §4 anti-goals, §5 constraints and §8 targets apply), and `CLAUDE.md`.

**Branch:** `plan-4-2-drive-following` off master. Commit per task, never push or merge without the owner saying so.

**Deviation for the owner to confirm:** the design note says `ffi` wraps the host workers for Kotlin. This plan leaves that wrapper to Plan 4.4, because its Kotlin API shape depends on the route choice and driving screens built there. The viewer still runs exactly the code the phone will run (`host::NavDriver`).

## Global Constraints

- Every Rust and Kotlin source file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`.
- `brumie-core` stays `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, single-threaded, builds for `riscv32imafc-unknown-none-elf`. Core deps stay `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2`. No new crate in any crate.
- **Never log or print a coordinate.** `Fix`, `Trip`, `MatchedPos`, `NavJob` (core) and `Job`, `JobResult` (host) implement `Debug` by hand and print `<hidden>` for every `LonLat`. Test assertion messages carry distances, counts, indexes and kinds only; never `assert_eq!` on a value holding a `LonLat` (compare fields, or use `assert!(a == b, "…")` with a message free of positions). No `println!`/`eprintln!` of positions, fixes or routes.
- **No trip trace.** Fixes live in memory only. `NavSession` keeps the last match and counters, never a list of fixes. The simulator keeps no fix history and never writes or replays fixes.
- Core memory stays bounded: `NavSession::update` does not allocate except to push at most `MAX_PENDING_JOBS = 4` jobs; ready routes are capped at `MAX_WRONG_EXITS = 2` plus one toll alternative.
- Battery: worker threads block on a `Condvar`, never poll or sleep-loop. Results wake the host through a `notify` callback.
- Routing never runs on the viewer's UI thread or the phone's render thread once Task 8 lands.
- Exact constants (core `nav`): `OFF_ROUTE_MIN_M = 40.0`, `OFF_ROUTE_FIXES = 3`, `OFF_ROUTE_HEADING_DEG = 45.0`, `HEADING_MIN_SPEED_MPS = 2.78` (10 km/h), `HOLD_ACCURACY_M = 50.0`, `PRECOMPUTE_LEAD_S = 15.0`, `PRECOMPUTE_MIN_M = 150.0`, `MAX_WRONG_EXITS = 2`, `READY_MATCH_M = 200.0`, `SWITCH_MARGIN_M = 10.0`, `ARRIVE_M = 30.0`, `ARRIVE_PAST_M = 100.0`, `REROUTE_RETRY_MS = 5_000`. Host: `BACKGROUND_MAX_LABELS = 1 << 18`, `SCRATCH_KEEP_LABELS = 1 << 16` (urgent keeps core's `MAX_LABELS`).
- End of every task: `cargo test --workspace`, `cargo test -p brumie-ffi --features dev-key`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf`. Task 1 also: `free -g` (stop if under 4 GB available), `cd android && ./gradlew assembleDebug check`, `scripts/check-apk.sh android/app/build/outputs/apk/debug/app-debug.apk`, `cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings`.
- Phone steps: the S23 is reached over wireless adb only (`~/Android/Sdk/platform-tools/adb devices`; the port changes on reconnect). If it is not listed, ask the owner to reconnect. Never send a power or sleep key to it. `connectedDebugAndroidTest` uninstalls the app: reload the pack from `/sdcard/Download/` afterwards.

## Review Focus

1. **GPS gap** (tunnel, 10 s without fixes at 90 km/h): the next fix lands about 250 m further on; matching resumes there, no false off route, never matches backwards. → Task 4 `resumes_after_gap`; Task 9 `tunnel_gives_no_fix_for_10_s_then_resumes`.
2. **Route over the same road twice** (out and back around a loop): fixes on the way back match the later pass, progress never jumps back to the first. → Task 4 `out_and_back_keeps_progress`.
3. **One wild fix** (a 50 m jump while accuracy says 15 m): no off route, no reroute. → Task 5 `single_jump_is_ignored`.
4. **Bad fix values** (NaN or infinite position, NaN speed or bearing, NaN or negative accuracy, time going backwards): the fix is ignored or held, the state never holds NaN, nothing panics. → Task 4 `bad_fixes_are_ignored`.
5. **Stopped at the junction** (red light, speed 0, GPS drifting toward the wrong exit): no instant switch, no off route. → Task 6 `stopped_at_junction_never_switches`.

---

### Task 1: Render thread survives panics and GPU errors (carry-over)

**Files:**
- Create: `crates/ffi/src/gpu_errors.rs`
- Modify: `crates/ffi/src/map.rs`, `crates/ffi/src/lib.rs`, `android/app/src/main/kotlin/org/brumie/app/map/RenderThread.kt`, `docs/superpowers/followups/plan-4-deferred.md` (delete the carry-over entry once fixed)

**Interfaces:**
- Produces:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
  pub enum GpuErrorKind { Validation, OutOfMemory, Internal }   // from wgpu::Error's variant; no strings kept
  pub struct GpuErrors { /* AtomicU64 count, AtomicU8 last kind, AtomicBool fatal */ }
  impl GpuErrors {
      pub fn new() -> Arc<Self>;
      pub fn record(&self, kind: GpuErrorKind);       // OutOfMemory and Internal also set `fatal`
      pub fn count(&self) -> u64;
      pub fn last(&self) -> Option<GpuErrorKind>;
      pub fn take_fatal(&self) -> bool;               // true once per fatal error
  }
  pub fn install(device: &wgpu::Device, errors: Arc<GpuErrors>);  // device.on_uncaptured_error; the handler never panics, never formats the error
  #[uniffi::export] impl MapView {
      pub fn gpu_error_count(&self) -> u64;
      pub fn last_gpu_error(&self) -> Option<GpuErrorKind>;
  }
  ```
  `install` runs on every device `MapView` creates. In `render_frame`, before drawing: if `take_fatal()`, drop the renderer, device and queue, and create new ones from the kept adapter, then reconfigure the attached surface; if that fails, drop the surface (no frame until the next attach). Validation errors are counted and drawing goes on.
  Kotlin: `RenderThread` runs every map call (`renderFrame`, `attachSurface`, `resize`, `detachSurface`, `setDark`, `close`) through `private inline fun guarded(call: String, block: () -> Unit): Boolean`, which catches `org.brumie.ffi.InternalException` and `MapException` and logs `Log.w(TAG, "$call failed: ${e::class.simpleName}")`: the class name only, never `e.message` (a panic message could carry anything). A failed `renderFrame` counts as "no more frames" (wait for the next request). After each frame, when `map.gpuErrorCount()` has grown, log `"GPU error: ${map.lastGpuError()} (total $n)"`.

- [ ] **Step 1: Write the failing Rust tests** (`gpu_errors.rs`, `map.rs`):
  ```rust
  #[test] fn records_each_kind()                  // record(Validation), record(Internal): count 2, last Some(Internal)
  #[test] fn fatal_kinds_request_recovery_once()   // Validation → take_fatal false; OutOfMemory → true, then false
  #[test] fn validation_error_is_recorded_not_raised() {
      // headless adapter and device set up as in crates/render-wgpu/tests/reference.rs; install(); create a buffer
      // with usage MAP_READ | MAP_WRITE (invalid); device.poll(wait); count() == 1, last() == Some(Validation), no panic
  }
  #[test] fn render_after_a_panic_under_the_lock() {
      // catch_unwind(|| { let _g = m.lock(); panic!("test") }); then m.render_frame(0) == false and camera_zoom() is finite
  }
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-ffi gpu_errors map` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** `gpu_errors.rs`, the recovery in `map.rs`, the two `MapView` getters, and the Kotlin `guarded` wrapper and GPU error log.
- [ ] **Step 4: Run** the Rust tests, then all end-of-task checks including Gradle, `check-apk.sh` and `cargo ndk … clippy` — Expected: PASS.
- [ ] **Step 5: Phone check.** `./gradlew installDebug`, load the pack, pan and zoom: unchanged behaviour, `adb logcat -s BrumieRender` shows no error lines. Delete the carry-over entry in `plan-4-deferred.md`.
- [ ] **Step 6: Commit** — `fix(android): survive render-thread panics and GPU errors`.

### Task 2: Route data for following, shrinkable scratch

**Files:**
- Modify: `crates/core/src/routing/route.rs` (`Route`, `assemble`, tests), `crates/core/src/routing/maneuver.rs` (`Maneuver`), `crates/core/src/routing/search.rs` (`SearchScratch`), every `Maneuver { … }` literal (2 outside `maneuver.rs`)

**Interfaces:**
- Produces:
  ```rust
  pub struct Route { /* as today */ pub edge_shape_index: Vec<u32> }
  // One per edge of `edges`: the shape index where that edge's driven part starts (0 for the first).
  pub struct Maneuver { /* as today */ pub edge_index: u32, pub toward: String }
  // edge_index: index in Route::edges of the edge driven from this maneuver on (Depart: 0; Arrive: the last edge).
  // toward: only when `street` and `road_ref` are both empty: the name (else the ref) of the first later route edge
  // with a non-empty name or ref, looking no further than the next maneuver's edge; else empty.
  impl SearchScratch {
      pub fn with_cap(cap: usize) -> Self;         // no longer test-only (R4 lifted): host workers use it
      pub fn shrink_to(&mut self, max_labels: usize); // clears, then shrinks labels to max_labels and heap to 4 × max_labels
      pub fn label_capacity(&self) -> usize;
  }
  ```
  `edge_shape_index` comes from the `start_index` `assemble` already computes per edge.

- [ ] **Step 1: Write the failing tests** (`route.rs` tests, `TestGraph`):
  ```rust
  #[test] fn edge_shape_index_marks_each_edge_start() {
      // 3-edge path: len == edges.len(); [0] == 0; non-decreasing; for k ≥ 1 shape[idx[k]] equals edge k's start node position
  }
  #[test] fn maneuver_edge_index_points_after_the_node() {
      // a Right turn: edges[m.edge_index] starts at the node at m.shape_index; Depart.edge_index == 0; Arrive's == edges.len() - 1
  }
  #[test] fn unnamed_link_points_toward_next_named_road() {
      // motorway exit over two unnamed link edges onto "Avenue X": the ExitRight has street "", road_ref "", toward "Avenue X"
  }
  #[test] fn toward_uses_ref_when_unnamed()     // next road unnamed with ref "D2089" → toward "D2089"
  #[test] fn named_street_has_no_toward()       // street non-empty → toward ""
  ```
  And in `search.rs`: `shrink_to_releases_capacity` (a search on a 30 × 30 grid, then `shrink_to(16)`: `label_capacity()` smaller than before) and `scratch_works_after_shrink` (the same search again gives the same path).
- [ ] **Step 2: Run** `cargo test -p brumie-core routing` — Expected: FAIL (fields and methods missing).
- [ ] **Step 3: Implement.** `shrink_to` also covers the `SearchLimit` path (callers shrink after any search).
- [ ] **Step 4: Run** all checks — Expected: PASS, riscv build passes.
- [ ] **Step 5: Commit** — `feat(core): route edge indexes, toward street, shrinkable scratch`.

### Task 3: Routing for reroutes

**Files:**
- Modify: `crates/core/src/routing/snap.rs` (`Nearby`), `crates/core/src/routing/search.rs` (`expand`, labels), `crates/core/src/routing/route.rs` (new functions), `crates/core/src/routing/mod.rs` (exports), tests that assert ruling R9's old `NoRoute`
- Modify: `docs/superpowers/followups/plan-2-deferred.md` (delete the three fixed entries: U-turns at pack borders, rerouting from a forbidden origin road, empty `street` on unnamed links — the last fixed by Task 2)

**Interfaces:**
- Produces:
  ```rust
  impl Nearby {
      /// Origin candidates preferring the direction of travel: among roads within DEST_WINDOW_M of the nearest
      /// usable one, the edge direction with the lowest `distance_m + 0.5 × angle_deg` among those within 90° of
      /// `bearing_deg`, alone (no opposing edge), unless it does not lead out (`leads_out` false): then its opposing
      /// edge too. No direction within 90°: same as `origin`.
      pub fn origin_heading(&self, g: &mut Graph, costing: &Costing, bearing_deg: f32) -> Vec<PathLocation>;
  }
  pub fn reroute(src: &dyn RoutingSource, from: LonLat, bearing_deg: Option<f32>, destination: LonLat,
                 t: RouteType, options: RouteOptions, scratch: &mut SearchScratch) -> Result<Route, RouteError>;
  // bearing None or non-finite → Nearby::origin.
  pub fn route_from_edge(src: &dyn RoutingSource, edge: GraphId, destination: LonLat,
                         t: RouteType, options: RouteOptions, scratch: &mut SearchScratch) -> Result<Route, RouteError>;
  // Seeds the search with that edge from fraction 0 only.
  ```
  **R9, forbidden origin road:** `Nearby::origin` (and `origin_heading`) no longer return empty when the nearest road is forbidden and no allowed road is within `DEST_WINDOW_M`: they return the nearest road itself. In `find_path`, a seed whose edge the costing forbids starts an *escaping* label; from an escaping label, forbidden moves are allowed and stay escaping, and an allowed move makes a normal label; a normal label never takes a forbidden edge. Destinations stay allowed-only. (Labels stay keyed by edge: forbidden edges are only reached by escaping labels.)
  **Pack borders:** in `expand`, a move whose end node cannot be read (its tile is missing) does not count against `dead_end`, so the U-turn stays possible there.

- [ ] **Step 1: Write the failing tests** (`TestGraph`; for the border case a test `RoutingSource` wrapping the section that returns `None` for one level-2 tile):
  ```rust
  #[test] fn uturn_allowed_at_pack_border() {
      // road A–B–C, C in the hidden tile. find_path from A→B at 0.5 to B→A at 0.9 → path [A→B, B→A] (today: NoRoute)
  }
  #[test] fn forbidden_origin_road_leaves_at_first_exit() {
      // origin on a toll motorway, NoTolls: route found, first edges are toll, it leaves at the first exit link, uses_tolls true
  }
  #[test] fn forbidden_edges_stay_forbidden_after_escape() {
      // same graph, a toll shortcut later: once off the toll road the route never re-enters a toll edge
  }
  #[test] fn heading_origin_starts_forward() {
      // two-way E–W street, car mid-street heading east, destination west, a block loop to the east:
      // reroute(.., Some(90.0), ..) first edge eastbound; reroute(.., None, ..) goes west directly
  }
  #[test] fn heading_origin_turns_back_from_a_dead_end() {
      // heading east into a 3-node cul-de-sac (does not lead out): first edge westbound allowed
  }
  #[test] fn parallel_carriageway_prefers_heading() {
      // two oneways 15 m apart (east and west), fix 5 m from the westbound one, heading 90° → starts on the eastbound
  }
  #[test] fn route_from_edge_starts_on_that_edge()    // edges[0] == edge, maneuvers[0].kind == Depart
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core routing` — Expected: the new tests FAIL; note which existing R9 tests now fail and why.
- [ ] **Step 3: Implement.** Update the R9 tests to the new behaviour (a route that escapes the forbidden road), keeping their names' intent in comments. `bearing_at(info, fraction)` helper in `snap.rs` (bearing of the shape segment holding that fraction; opposing direction = +180°).
- [ ] **Step 4: Run** all checks, including `crates/core/tests/routing_clermont.rs` and the viewer's routing tests — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(core): bearing-aware reroutes, escape a forbidden origin road, U-turns at pack borders`.

### Task 4: `nav` — matching and progress

**Files:**
- Create: `crates/core/src/nav/mod.rs` (types, `NavSession`), `crates/core/src/nav/line.rs` (route line projection)
- Modify: `crates/core/src/lib.rs` (`pub mod nav;`)

**Interfaces:**
- Consumes: `Route.edge_shape_index`, `Maneuver.edge_index` (Task 2).
- Produces:
  ```rust
  pub struct Fix { pub pos: LonLat, pub speed_mps: f32, pub bearing_deg: f32, pub accuracy_m: f32, pub time_ms: u64 }
  // speed or bearing NaN = unknown. time_ms is monotonic.
  pub struct Trip { pub destination: LonLat, pub route_type: RouteType, pub options: RouteOptions }
  pub enum NavStatus { OnRoute, OffRoute, Rerouting, Arrived }
  pub struct MatchedPos { pub pos: LonLat, pub shape_index: u32, pub along_m: f64 }
  pub struct NavState {
      pub status: NavStatus,
      pub matched: Option<MatchedPos>,   // last good match; None before the first
      pub maneuver: Option<u32>,         // index in route().maneuvers of the next maneuver
      pub distance_to_maneuver_m: f64,
      pub speed_limit_kmh: u8,           // 0 = unknown
      pub remaining_m: f64,
      pub remaining_s: f64,              // route.duration_s × remaining_m / line length
      pub generation: u32,               // +1 on every route switch
      pub ready_routes: u8,
  }
  impl NavSession {
      pub fn new(route: Route, trip: Trip) -> Self;
      pub fn update(&mut self, fix: &Fix) -> NavState;
      pub fn state(&self) -> NavState;
      pub fn route(&self) -> &Route;
      pub fn trip(&self) -> &Trip;
      pub fn generation(&self) -> u32;
  }
  // line.rs (pub(crate)):
  struct RouteLine;   // cumulative metres and segment bearings of route.shape (local equirectangular)
  impl RouteLine {
      fn new(shape: &[LonLat]) -> Self;
      fn length_m(&self) -> f64;
      fn along_of_index(&self, i: u32) -> f64;
      fn project(&self, p: LonLat, from_m: f64, to_m: f64, heading_deg: Option<f32>) -> Option<Projection>;
  }
  struct Projection { along_m: f64, distance_m: f64, bearing_deg: f32, segment: u32, point: LonLat }
  ```
  **Matching:** only segments in the window `[last_along − 30 m, last_along + 300 m + 2 × speed × seconds since the last good match]` (window end capped at 5 km; speed unknown counts as 30 m/s) are searched; segment score = distance, plus 30 m when the heading is known (speed ≥ `HEADING_MIN_SPEED_MPS`) and the segment points more than 90° away. A fix is **held** (state unchanged, nothing counted) when its position is not finite, its accuracy is not finite, negative or over `HOLD_ACCURACY_M`, or its time is earlier than the last fix's. A held fix never changes `status`.
  **Progress:** `maneuver` is the first maneuver whose along is beyond the match; speed limit from the span covering `shape_index`.
  **Arrival** (terminal; later fixes keep `Arrived`): `remaining_m ≤ ARRIVE_M`, or the projection sits at the line's end and the fix is within `ARRIVE_PAST_M` of the end point.

- [ ] **Step 1: Write the failing tests** (`nav/mod.rs`, routes built from `TestGraph` with `route()`: an L — 1 km east, then a right turn, 500 m south; first leg limit 50, second 30). Helper `fix_on(route, along_m, side_offset_m, speed, heading, t)`.
  ```rust
  #[test] fn follows_progress()                   // fixes every 100 m at 14 m/s: OnRoute, along ±5 m, distance_to_maneuver == 1000 − along ±5, remaining_m decreasing
  #[test] fn next_maneuver_advances_after_turn()  // 50 m after the turn, maneuver points at Arrive
  #[test] fn speed_limit_follows_spans()          // 50 before the turn, 30 after
  #[test] fn arrives_near_destination()           // fix 20 m before the end → Arrived; a later fix 300 m away keeps Arrived
  #[test] fn arrives_when_driving_past()          // fixes at end − 45 m and end + 25 m (20 m/s) → Arrived on the second
  #[test] fn resumes_after_gap()                  // fixes to 300 m, nothing for 10 s, next at 550 m at 25 m/s → along 550 ±5, OnRoute
  #[test] fn out_and_back_keeps_progress() {
      // route_from_edge: east 500 m, around a block loop, back west past the start. Fixes on the way back at
      // the same points as early fixes → along beyond the loop, never decreasing
  }
  #[test] fn bad_fixes_are_ignored() {
      // NaN lon, infinite lat, NaN accuracy, accuracy −1, accuracy 60, time earlier than the last: state equal to
      // the previous one field by field; no NaN in any f64 field; NaN speed and bearing alone still match (heading unknown)
  }
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core nav` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** with `libm`; `RouteLine` built once per route; `update` allocates nothing.
- [ ] **Step 4: Run** all checks — Expected: PASS, riscv build passes.
- [ ] **Step 5: Commit** — `feat(core): nav session matching and progress`.

### Task 5: `nav` — off route and reroute jobs

**Files:**
- Modify: `crates/core/src/nav/mod.rs`
- Create: `crates/core/src/nav/jobs.rs` (`NavJob`)

**Interfaces:**
- Consumes: `NavSession` (Task 4).
- Produces:
  ```rust
  pub const MAX_PENDING_JOBS: usize = 4;
  pub struct NavJob { pub generation: u32, pub kind: NavJobKind }
  pub enum NavJobKind {
      Reroute { from: LonLat, bearing_deg: Option<f32>, options: RouteOptions },
      Junction { maneuver: u32 },                                                       // Task 6
      TollAlternative { from: LonLat, bearing_deg: Option<f32>, options: RouteOptions }, // Task 6
  }
  impl NavSession {
      pub fn take_jobs(&mut self, out: &mut Vec<NavJob>);   // moves pending jobs into `out`
      pub fn accept_reroute(&mut self, generation: u32, result: Result<Route, RouteError>) -> bool;
  }
  ```
  **Off route:** a fix counts as *away* when its match distance exceeds `max(OFF_ROUTE_MIN_M, accuracy)` **and** either speed is under `HEADING_MIN_SPEED_MPS` (or bearing unknown) or its bearing is more than `OFF_ROUTE_HEADING_DEG` from the matched segment's. `OFF_ROUTE_FIXES` consecutive away fixes → status `Rerouting` and one `Reroute` job (from the fix, bearing when speed and bearing are known, trip options). A fix that is not away resets the count. Held fixes (Task 4) neither count nor reset.
  **Accept:** `Ok` with the current generation while a reroute is outstanding → route replaced, generation + 1, matching restarts at along 0, counters reset, status `OnRoute`; returns true. `Err` → status `OffRoute`; the first fix at least `REROUTE_RETRY_MS` later that is still away queues a new `Reroute`. Any other generation, or no outstanding reroute → false, nothing changes.
  **Back on route** while `Rerouting` or `OffRoute`: one fix that is not away → `OnRoute`, the outstanding reroute is cancelled (its result is refused).

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn three_far_fixes_go_off_route()       // 80 m off, heading 90° from the route, 14 m/s: OnRoute after 2, Rerouting after 3; exactly one Reroute job, current generation, bearing Some
  #[test] fn near_fixes_never_go_off_route()      // 10 fixes 35 m off, accuracy 5 → OnRoute, no job
  #[test] fn accuracy_widens_threshold()          // accuracy 45: three fixes 44 m off → OnRoute; three 46 m off → Rerouting
  #[test] fn parallel_heading_is_not_off_route()  // 60 m off, same heading as the route, 20 m/s → OnRoute (owner's rule: distance AND heading)
  #[test] fn slow_fixes_skip_heading()            // 1 m/s, route-parallel heading, three fixes 80 m off → Rerouting
  #[test] fn poor_accuracy_holds()                // five fixes 200 m off with accuracy 60 → OnRoute, matched unchanged
  #[test] fn single_jump_is_ignored()             // on-route fixes, one 50 m off (accuracy 15, heading 90° off), on-route again → OnRoute, no job
  #[test] fn reroute_result_switches_route()      // accept_reroute(g, Ok(r2)) → true; generation g + 1; a fix on r2 → OnRoute on r2
  #[test] fn stale_reroute_is_ignored()           // accept_reroute(g − 1, …) and a second accept for g → false
  #[test] fn failed_reroute_retries_after_5_s()   // Err → OffRoute; away fix 4 s later → no job; 5 s later → one Reroute
  #[test] fn back_on_route_cancels_reroute()      // Rerouting, then a fix on the route → OnRoute; accept_reroute(g, Ok(..)) → false
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core nav` — Expected: FAIL.
- [ ] **Step 3: Implement.** Jobs live in a `Vec` with capacity `MAX_PENDING_JOBS`; a new job of the same kind replaces a pending one.
- [ ] **Step 4: Run** all checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(core): off-route detection and reroute jobs`.

### Task 6: `nav` — wrong exits, instant switch, toll alternative

**Files:**
- Create: `crates/core/src/nav/junction.rs`
- Modify: `crates/core/src/nav/mod.rs`

**Interfaces:**
- Consumes: `Route.edge_shape_index`, `Maneuver.edge_index` (Task 2), `NavJob` (Task 5).
- Produces:
  ```rust
  pub fn is_decision(kind: ManeuverKind) -> bool;
  // true for SlightLeft, Left, SharpLeft, SlightRight, Right, SharpRight, Roundabout, ExitLeft, ExitRight, KeepLeft, KeepRight
  pub fn wrong_exits(g: &mut Graph, route: &Route, maneuver: u32) -> Vec<GraphId>;   // at most MAX_WRONG_EXITS
  impl NavSession {
      pub fn accept_ready(&mut self, generation: u32, maneuver: u32, exit: GraphId, result: Result<Route, RouteError>) -> bool;
      pub fn accept_toll_alternative(&mut self, generation: u32, result: Result<Route, RouteError>) -> bool;
      pub fn toggle_tolls(&mut self) -> bool;
      pub fn options(&self) -> RouteOptions;
  }
  ```
  **`wrong_exits`:** physical exits, so listed with `Costing::new(Fastest, RouteOptions::ALLOW_ALL)` (a wrong exit onto a toll road is still routed: Task 3's escape handles it). Plain junction: at the end node of `edges[edge_index − 1]`, the outgoing edges that costing allows, not forbidden by that edge's restriction bits, not its U-turn, not `edges[edge_index]`; sorted by absolute bearing difference to `edges[edge_index]`; first two. Roundabout: the ring is `edges[edge_index..]` while `roundabout`; the exit node is where the route leaves it. Exit *before*: at the last ring node before the exit node (entry node excluded) with a non-ring allowed outgoing edge, that edge. Exit *after*: follow the ring past the exit node (at most 8 ring edges) to the first node with a non-ring allowed outgoing edge, that edge.
  **Junction jobs:** the pending junction is the first decision maneuver ahead of the match. When `distance_to_it ≤ max(PRECOMPUTE_MIN_M, speed × PRECOMPUTE_LEAD_S)`, queue one `Junction { maneuver }` per (generation, maneuver). One junction at a time.
  **Ready routes:** `accept_ready` keeps the result if the generation is current, `maneuver` is the pending junction and `result` is `Ok` (at most `MAX_WRONG_EXITS`). Dropped when the match passes the junction's along + `READY_MATCH_M`, and on any route switch.
  **Instant switch**, checked on every fix before off-route counting, only when speed ≥ `HEADING_MIN_SPEED_MPS` and bearing known: project the fix on each ready route's first `READY_MATCH_M`; switch when `along ≥ 10 m`, `distance ≤ max(25 m, accuracy)`, bearing within `OFF_ROUTE_HEADING_DEG` of that segment, and `main distance − ready distance ≥ max(SWITCH_MARGIN_M, accuracy / 2)`. Switch = route replaced, generation + 1, `OnRoute`, matched on the new route, ready routes dropped, off-route count reset, outstanding reroute cancelled.
  **Toll alternative:** at `new` and after every route switch, queue `TollAlternative` from `route.shape[0]` with the first segment's bearing and the trip options with `tolls_allowed` flipped. `accept_toll_alternative` keeps an `Ok` of the current generation. `toggle_tolls` flips the trip's `tolls_allowed`; with an alternative kept: switch to it (as above) and return true; without: queue an urgent `Reroute` from the last fix with the new options, status `Rerouting`, return false.

- [ ] **Step 1: Write the failing tests** (`TestGraph`):
  ```rust
  #[test] fn lists_two_nearest_wrong_exits()          // 5-way junction, route turns right: the two exits nearest in angle to it; never the U-turn or the far left
  #[test] fn no_wrong_exit_through_a_restriction()    // a no-turn restriction removes that exit from the list
  #[test] fn roundabout_lists_exit_before_and_after() // 4-exit roundabout, route takes exit 2: exits 1 and 3
  #[test] fn junction_job_at_15_s_or_150_m()          // 20 m/s: job at 290 m, none at 320 m; 5 m/s: job at 145 m, none at 160 m
  #[test] fn one_junction_at_a_time()                 // one job per junction per generation; the next junction's job only after the first is passed
  #[test] fn wrong_exit_switches_on_first_fix()       // accept_ready(exit e); one fix 30 m along e, heading along e, 12 m/s → generation + 1, route == ready route, OnRoute, no Reroute job
  #[test] fn stopped_at_junction_never_switches()     // speed 0, fix 15 m along the wrong exit → no switch, still OnRoute
  #[test] fn ready_routes_dropped_after_junction()    // 200 m past the junction on the route → ready_routes == 0
  #[test] fn stale_ready_is_ignored()                 // old generation, or a maneuver that is not the pending junction → false
  #[test] fn toll_toggle_switches_at_once()           // accept_toll_alternative(g, Ok(alt)); toggle_tolls() → true, route == alt, options().tolls_allowed flipped, a TollAlternative job for g + 1
  #[test] fn toll_toggle_without_alternative_reroutes() // → false, Rerouting, a Reroute job with tolls_allowed flipped
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core nav` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all checks — Expected: PASS, riscv build passes.
- [ ] **Step 5: Commit** — `feat(core): pre-computed wrong exits, instant switch, toll alternative`.

### Task 7: `host` — two routing threads and `NavDriver`

**Files:**
- Create: `crates/host/src/routing.rs` (`RoutingWorkers`), `crates/host/src/nav.rs` (`NavDriver`)
- Modify: `crates/host/src/lib.rs` (modules, exports)

**Interfaces:**
- Consumes: `reroute`, `route_from_edge`, `route_choices`, `SearchScratch::{with_cap, shrink_to, label_capacity}` (Tasks 2–3), `NavSession`, `NavJob`, `wrong_exits` (Tasks 4–6), `LoadedPack::routing()`.
- Produces:
  ```rust
  pub const BACKGROUND_MAX_LABELS: usize = 1 << 18;
  pub const SCRATCH_KEEP_LABELS: usize = 1 << 16;
  pub struct WorkerOptions { pub urgent_max_labels: usize, pub background_max_labels: usize, pub keep_labels: usize }
  impl Default for WorkerOptions   // MAX_LABELS, BACKGROUND_MAX_LABELS, SCRATCH_KEEP_LABELS
  pub enum Job {
      Choices { id: u64, from: LonLat, to: LonLat, options: RouteOptions },             // urgent; a newer one replaces a queued older one
      Reroute { generation: u32, from: LonLat, bearing_deg: Option<f32>, trip: Trip },   // urgent, ahead of Choices
      TollAlternative { generation: u32, from: LonLat, bearing_deg: Option<f32>, trip: Trip }, // background, front of the queue
      Junction { generation: u32, route: Arc<Route>, maneuver: u32, trip: Trip },        // background, back of the queue
  }
  pub enum JobResult {
      Choices { id: u64, result: Result<Vec<RouteCard>, RouteError>, search_ms: u32 },
      Reroute { generation: u32, result: Result<Route, RouteError>, search_ms: u32 },
      TollAlternative { generation: u32, result: Result<Route, RouteError> },
      Ready { generation: u32, maneuver: u32, exit: GraphId, result: Result<Route, RouteError> },
  }
  pub struct RoutingWorkers;
  impl RoutingWorkers {
      pub fn spawn(pack: Arc<LoadedPack>, notify: Arc<dyn Fn() + Send + Sync>) -> Self;
      pub fn spawn_with(pack: Arc<LoadedPack>, notify: Arc<dyn Fn() + Send + Sync>, options: WorkerOptions) -> Self;
      pub fn submit(&self, job: Job);
      pub fn set_generation(&self, generation: u32);   // queued nav jobs of older generations are dropped before they start; results of late ones are not sent
      pub fn try_recv(&self) -> Option<JobResult>;
      pub fn scratch_label_capacities(&self) -> (usize, usize);   // (urgent, background), after the last job
  }
  impl Drop for RoutingWorkers   // signals shutdown, wakes both threads, joins them
  pub enum RerouteTiming { Ready, Urgent { ms: u32 } }    // ms: from the job's submit to its acceptance (wall clock)
  pub struct NavDriver;
  impl NavDriver {
      pub fn start(route: Route, trip: Trip, workers: &RoutingWorkers) -> Self;
      pub fn update(&mut self, fix: &Fix, workers: &RoutingWorkers) -> NavState;
      pub fn accept(&mut self, result: JobResult, workers: &RoutingWorkers) -> Option<JobResult>; // nav results consumed (None); Choices handed back
      pub fn toggle_tolls(&mut self, workers: &RoutingWorkers) -> bool;
      pub fn route(&self) -> &Route;
      pub fn state(&self) -> NavState;
      pub fn last_reroute(&self) -> Option<RerouteTiming>;
  }
  ```
  Threads `brumie-route-urgent` and `brumie-route-bg`, each with its own `Arc<LoadedPack>` clone, `RoutingSection` and `SearchScratch::with_cap(..)`, waiting on a `Condvar`. After every job: `scratch.shrink_to(keep_labels)`, update the capacity atomics, send the result, call `notify`. A `Junction` job lists `wrong_exits` and routes each with `route_from_edge`, checking the generation before each. A pack without routing gives `Err(RouteError::NoRoute)`. `NavDriver`, after every session call: moves `take_jobs` into `Job`s (it holds the `Trip` and an `Arc<Route>` of the current route), submits them, and calls `set_generation`.
  Test-only gate (`#[cfg(test)]` field in `WorkerOptions`): the background thread waits on it before each job, so tests can hold it mid-queue.

- [ ] **Step 1: Write the failing tests** (`routing.rs`, `nav.rs`; Clermont fixture opened with `testdata/dev.pub` as the existing host tests do; wait for results with a 10 s timeout, never sleep-poll):
  ```rust
  #[test] fn choices_come_back_with_their_id()
  #[test] fn newer_choices_replace_a_queued_one()      // ids 1 and 2 queued while urgent is busy: only 2 answered
  #[test] fn urgent_reroute_not_blocked_by_background() // gate closed with a Junction job held; a Reroute is answered meanwhile
  #[test] fn stale_jobs_never_start()                   // gate closed; Junction gen 1 queued; set_generation(2); open gate; a gen-2 TollAlternative answered, no Ready for gen 1
  #[test] fn background_cap_applies()                   // background_max_labels 64: a TollAlternative across town → Err(SearchLimit); the same as Reroute succeeds
  #[test] fn scratch_shrinks_after_big_search()         // keep_labels 1024: after a Choices job, urgent capacity ≤ 1024
  #[test] fn notify_called_per_result()                 // AtomicUsize in the notify closure == results received
  #[test] fn drop_joins_threads()                       // drop returns within 2 s with jobs queued
  #[test] fn driver_reroutes_after_wrong_turn() {
      // JAUDE → STATION; fixes along the shape for 200 m, then three 100 m off at 90°: Reroute submitted;
      // applying results via accept: generation + 1, a fix on the new route → OnRoute, last_reroute == Urgent { .. }
  }
  #[test] fn driver_switches_to_ready_route() {
      // drive toward the first decision maneuver until state.ready_routes > 0 (after accepting results), then one
      // fix 30 m along wrong_exits(..)[0]'s shape with its bearing at 12 m/s → generation + 1 on that fix, last_reroute == Ready
  }
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-host` — Expected: FAIL (modules missing).
- [ ] **Step 3: Implement.** No `println!`; panics inside a job are caught per job (`catch_unwind`) and reported as `Err(RouteError::NoRoute)` so a thread never dies.
- [ ] **Step 4: Run** all checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(host): urgent and background routing threads, nav driver`.

### Task 8: Viewer routing off the UI thread

**Files:**
- Modify: `crates/viewer/src/routing_ui.rs` (and its tests), `crates/viewer/src/app.rs`, `crates/viewer/src/main.rs`
- Modify: `docs/superpowers/followups/plan-2-deferred.md` (delete "`route_choices` runs on the UI thread")

**Interfaces:**
- Consumes: `RoutingWorkers`, `Job::Choices`, `JobResult::Choices` (Task 7).
- Produces:
  ```rust
  pub struct ChoicesRequest { pub id: u64, pub from: LonLat, pub to: LonLat, pub options: RouteOptions }
  impl RouteUi {
      pub fn on_right_click(&mut self, has_routing: bool, at: WorldPoint) -> Option<ChoicesRequest>;
      pub fn set_route(&mut self, from: LonLat, to: LonLat) -> ChoicesRequest;
      pub fn on_key(&mut self, has_routing: bool, key: UiKey) -> (bool, Option<ChoicesRequest>);
      pub fn on_choices(&mut self, id: u64, result: Result<Vec<RouteCard>, RouteError>) -> bool; // false: stale id
      pub fn selected_route(&self) -> Option<&Route>;
      pub fn trip(&self) -> Option<Trip>;    // destination, the selected card's first route type, current options
  }
  ```
  While a request is pending, the cards show one line `Computing routes…`. Cached results per toggle combination stay as today (a cached toggle answers at once, no request). `App` holds `pack: Arc<LoadedPack>` and `workers: RoutingWorkers`, created with `notify` = a winit `EventLoopProxy` sending `UserEvent::Routing`; `user_event` drains `try_recv` (Choices → `RouteUi::on_choices`; nav results → the drive, Task 10). The event loop becomes `EventLoop::<UserEvent>::with_user_event()`.

- [ ] **Step 1: Update the tests.** Existing `routing_ui` tests keep their assertions and settle requests synchronously through a helper `settle(&mut ui, &src, req)` that calls `route_choices` and `on_choices`. New tests:
  ```rust
  #[test] fn pending_shows_computing()      // after on_right_click × 2: cards_text() == ["Computing routes…"] until settled
  #[test] fn stale_choices_are_ignored()    // requests 1 then 2; on_choices(1, ..) → false; cards come from 2
  #[test] fn trip_follows_selection()       // trip().route_type == the selected card's first type; options follow the toggles
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-viewer` — Expected: FAIL (new API).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all checks — Expected: PASS. Manual: `cargo run -p brumie-viewer --release -- data/puy-de-dome.brumiepack --key testdata/dev.pub --key-id 0`, route across the département: the window keeps panning while "Computing routes…" shows.
- [ ] **Step 5: Commit** — `feat(viewer): compute route choices off the UI thread`.

### Task 9: Viewer drive simulator

**Files:**
- Create: `crates/viewer/src/sim.rs`
- Modify: `crates/viewer/src/main.rs` (`mod sim;`)

**Interfaces:**
- Consumes: `Fix` (Task 4), `wrong_exits`, `is_decision` (Task 6), `Graph`.
- Produces:
  ```rust
  pub const TIME_SPEEDS: [u32; 5] = [1, 2, 4, 8, 16];
  pub const TUNNEL_S: u64 = 10;
  pub enum GpsQuality { Clean, Normal, Poor, Tunnel }   // `G` cycles in this order
  pub struct SimPath { /* points: Vec<LonLat>, speed_mps per segment */ }
  impl SimPath {
      pub fn along_route(g: &mut Graph, route: &Route) -> SimPath;   // speeds from each edge's speed_kmh (via edge_shape_index)
      pub fn off_road(g: &mut Graph, from_edge: GraphId, max_m: f64) -> SimPath;
      // from_edge, then at each node the allowed outgoing edge nearest to straight on (never the U-turn), until max_m or a dead end
  }
  pub struct SimDrive;
  impl SimDrive {
      pub fn new(path: SimPath, seed: u64) -> Self;
      pub fn advance(&mut self, dt_sim_s: f64) -> Option<Fix>;  // moves the car; at most one fix per call: the latest whole simulated second crossed
      pub fn plan_turn(&mut self, at_point: u32, off: SimPath); // on reaching point `at_point` of the current path, continue on `off`
      pub fn follow(&mut self, path: SimPath);                  // continue on `path` from the true position's projection on its first 300 m
      pub fn set_quality(&mut self, q: GpsQuality);
      pub fn quality(&self) -> GpsQuality;
      pub fn finished(&self) -> bool;                            // end of path (or dead end) reached
  }
  pub fn side_exit(g: &mut Graph, route: &Route, after_shape_index: u32) -> Option<(u32, GraphId)>;
  // next node ≥ 50 m ahead with no maneuver and an allowed outgoing edge off the route (not the U-turn): (its shape index, that edge)
  // `SimPath::along_route` keeps the route's shape points one to one, so a route shape index is a path point index.
  ```
  Noise (per axis, gaussian by Box–Muller from a hand-written SplitMix64): Clean σ 0 m, accuracy 3; Normal σ 5 m, accuracy 5; Poor σ 15 m, accuracy 15, and each fix has a 1-in-15 chance of an extra 50 m jump in a random direction. Speed noise σ 0.3 m/s (Clean 0), bearing noise σ 3° (Poor 10°). `Tunnel`: no fix for `TUNNEL_S` simulated seconds, then back to the quality before it. The car stops (no fixes stop; speed 0) when the path ends.

- [ ] **Step 1: Write the failing tests** (straight `SimPath`s built by hand, and `TestGraph` for `off_road` and `side_exit`):
  ```rust
  #[test] fn one_fix_per_simulated_second()      // advance(0.25) × 8 → 2 fixes; advance(3.0) → 1 fix; time_ms strictly increasing
  #[test] fn drives_at_road_speed()              // segments at 10 m/s then 20 m/s: after 10 s, 100 m ±1 travelled
  #[test] fn clean_fixes_lie_on_path()           // every Clean fix within 0.01 m of the path
  #[test] fn noise_is_deterministic()            // same seed → identical fixes
  #[test] fn normal_noise_spread()               // 1000 Normal fixes: mean error between 3 and 8 m
  #[test] fn poor_has_jumps()                    // 300 Poor fixes: at least one ≥ 40 m off
  #[test] fn tunnel_gives_no_fix_for_10_s_then_resumes()
  #[test] fn off_road_goes_straight_on()         // T-junction: straight beats the turn; stops at a dead end
  #[test] fn planned_turn_takes_off_path()       // past at_point the car is on `off`
  #[test] fn follow_continues_from_true_position()
  #[test] fn side_exit_skips_maneuver_nodes()
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-viewer sim` — Expected: FAIL.
- [ ] **Step 3: Implement.** Nothing in `sim.rs` prints.
- [ ] **Step 4: Run** all checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(viewer): simulated drives with GPS noise`.

### Task 10: Viewer drive mode, owner check

**Files:**
- Create: `crates/viewer/src/drive_ui.rs`
- Modify: `crates/viewer/src/app.rs`, `crates/viewer/src/main.rs`
- Modify: `docs/superpowers/followups/plan-4-deferred.md`, `.superpowers/RESUME.md`

**Interfaces:**
- Consumes: `NavDriver`, `RoutingWorkers` (Task 7), `RouteUi::{selected_route, trip}` (Task 8), `SimDrive`, `SimPath`, `side_exit` (Task 9).
- Produces:
  ```rust
  pub enum DriveKey { StartStop, Faster, Slower, Gps, MissTurn, TurnOff, Tolls }
  // `d` StartStop, `+`/`=` Faster, `-` Slower, `g` Gps, `w` MissTurn, `W` TurnOff, `t`/`T` Tolls while driving (else the route-choice toggle)
  pub fn panel_lines(state: &NavState, route: &Route, last: Option<RerouteTiming>, speed: u32, gps: GpsQuality) -> Vec<String>;
  pub fn format_distance(m: f64) -> String;   // < 1000: rounded to 10 m, "350 m"; else one decimal, "1.2 km"
  ```
  Exact panel lines, in order:
  1. Status: `On route` / `Off route` / `Rerouting…` / `Arrived`
  2. `Next: {action}{target} · {distance}` where action is `Depart`, `Arrive`, `Continue`, `Slight left`, `Turn left`, `Sharp left`, `Slight right`, `Turn right`, `Sharp right`, `U-turn`, `Roundabout, exit {n}`, `Exit left`, `Exit right`, `Merge`, `Keep left`, `Keep right`; target is ` onto {street}`, else ` onto {road_ref}`, else ` toward {toward}`, else nothing.
  3. `Limit {n} km/h` / `Limit unknown`
  4. `{distance} · {minutes} min left` (minutes rounded up; under 60 s: `<1 min`)
  5. `Ready routes: {n}`
  6. `Last reroute: ready (0 ms)` / `Last reroute: {ms} ms` / `Last reroute: none`
  7. `×{speed} · GPS {clean|normal|poor|tunnel}`

  No line ever holds a position. While driving these lines replace the route cards in the overlay. Route line: the driven route only, navigation blue `#2F6BFF`, 8 px. Position: a 16 px dot (an overlay line of two points 0.5 m apart) in navigation blue at `state.matched` when on route; grey `#8A8F98` at the last fix otherwise. No camera follow (7.3).
  `App` drive loop, per redraw while driving: real `dt` × time speed → `sim.advance` → `driver.update` on each fix; when `state.generation` changes, `sim.follow(SimPath::along_route(new route))` and new overlay lines; `request_redraw` while driving and not arrived. `w`: next decision maneuver ahead → `sim.plan_turn(its shape_index, SimPath::off_road(wrong_exits(..)[0], 3000.0))`; `W`: `side_exit` → `plan_turn`. Neither key does anything without a target.

- [ ] **Step 1: Write the failing tests** (`drive_ui.rs`, `app.rs`):
  ```rust
  #[test] fn panel_on_route()             // exact 7 lines for a state 350 m before a right turn onto "Rue Blatin", limit 50, 12.3 km and 14 min left
  #[test] fn panel_street_fallbacks()     // street "" → ref; ref "" → "toward X"; all empty → "Next: Exit right · 350 m"
  #[test] fn panel_reroute_timings()      // Ready, Urgent { ms: 412 }, None → the three line 6 texts
  #[test] fn distances_format()           // 4 → "0 m", 346 → "350 m", 999 → "1.0 km", 1234 → "1.2 km"
  #[test] fn drive_keys()                 // route_key maps d + = - g w W t to DriveKey; existing key tests unchanged
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-viewer` — Expected: FAIL.
- [ ] **Step 3: Implement** `drive_ui.rs` and the `App` wiring.
- [ ] **Step 4: Run** all checks — Expected: PASS.
- [ ] **Step 5: Owner check.** `cargo run -p brumie-viewer --release -- data/puy-de-dome.brumiepack --key testdata/dev.pub --key-id 0`. The owner picks a town route and a long route, presses `d`, tries every speed and GPS quality, `w` at a turn (expected: `Last reroute: ready (0 ms)`, new route at once), `W` on a straight (expected: `Rerouting…`, then a new route; target under 1 s in Puy-de-Dôme), `t` while driving (switches at once once the alternative is ready), and drives to `Arrived`. Expected: no false `Off route` with Normal GPS, no position in stderr.
- [ ] **Step 6: Record** in `docs/superpowers/followups/plan-4-deferred.md`: urgent reroute times (town, long route), how often a ready route existed at `w`, background scratch peak from `scratch_label_capacities`, false off-route events seen per GPS quality, anything the owner noticed, and deferred findings and rulings. Update `.superpowers/RESUME.md` (state, next step 7.3).
- [ ] **Step 7: Commit** — `feat(viewer): simulated drive mode with live rerouting`.
