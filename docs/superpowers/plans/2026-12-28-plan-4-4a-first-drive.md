# Plan 4.4a: First drive — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On the S23, search a place, tap Go and drive there with turn-by-turn guidance, instant reroutes and the toll switch: with the phone's GPS (no Google services) or, in debug builds, a simulated drive along the route. Navigation is violet.

**Architecture:** The viewer's simulated drive and its drive glue (NavDriver + Glide + overlay) move into `crates/host`, so the viewer, its measuring harness and the phone share one copy; the route overlay is clipped to the view there (carry-over). `crates/ffi` gains a `Navigator` object (per pack): it owns the `RoutingWorkers` (drained on every notify), the latest GPS fix (memory only), search, single-route planning and the running trip; debug builds (feature `sim-drive`) can feed the trip from a simulator thread. `MapView` pulls the trip's overlay and follow input on the render thread each frame and runs follow mode (paused by gestures, back after 8 s, recenter). Kotlin adds GPS through `LocationManager`, the driving screen (turn card, toll switch, speed, bottom panel) and a bare Search → place → Go path; all text from FR/EN string resources.

**Tech Stack:** Rust 2024 workspace, UniFFI 0.33, wgpu 31; Kotlin + Jetpack Compose (Material 3), `android.location.LocationManager`. No new crate anywhere, no new Gradle dependency.

**Spec:** `docs/superpowers/specs/2026-12-28-plan-4-4-full-app-design.md` (sections "Colors", "Driving", "4.4a: first drive", "Left to the builder"), which completes §7.4 of `docs/superpowers/specs/2026-12-25-plan-4-android-design.md` (read it all; §4 anti-goals, §5 constraints and §8 targets apply), and `CLAUDE.md`. Mockup: `docs/design/plan-4-4/6-driving-arrival-options.html` (driving screen, frame 240 px wide) and `2-violet-navigation.html`. Carry-overs: `docs/superpowers/followups/plan-4-deferred.md` "Plan 4.2" (roundabout `toward`, results queue contract) and "Plan 4.3b" (`set_overlay` / `mark_route` cost).

**Branch:** `plan-4-4a-first-drive` off master. Commit per task, never push or merge without the owner saying so.

## Global Constraints

- Every Rust and Kotlin source file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`.
- `brumie-core` stays `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, single-threaded, builds for `riscv32imafc-unknown-none-elf`. No new crate in any Rust crate, no new Gradle dependency.
- **Privacy:** never log, print, `toString`, persist or put in a `Bundle`/`rememberSaveable` a coordinate, GPS fix, search query, search hit, route or destination. Rust `Debug` of every new type holding a position prints `<hidden>` (as `Fix` does). Kotlin never passes a `Location`, `GeoPoint`, `GpsFix` or `SearchHit` to `Log`. Nothing about a trip is written to storage; if the process dies the trip is gone (no trip resume). Rust errors crossing the FFI carry no strings.
- **Debug only:** the simulator is compiled only with the ffi feature `sim-drive`, which Gradle enables for debug builds only (with `dev-key`). Release builds keep the sim methods as stubs returning `NavError::NotAvailable` and contain no simulator code. The simulator generates fixes in memory, one at a time; nothing records or replays them.
- **Threads:** routing and search never run on the UI or render thread. Everything done under the `Navigator` lock is bounded and short (matching, overlay building, queue moves); the render thread takes it once per frame, after the `MapView` render lock (order: `inner` → navigator; the navigator never takes a `MapView` lock).
- Colors (design note, mockup):
  - Navigation: day `NAV_VIOLET = #7C3AED`, casing `#4C1D95`; night `NAV_VIOLET_NIGHT = #9B6BFF`, casing `#2E1065`. Route ahead, puck fill and destination pin use the fill of the mode. Trail unchanged (day `#A9B0BB`, night `#4B515B`). Both violets are reserved: they replace `NAV_BLUE #2F6BFF` in the reserved list (with `HAZARD_ORANGE`, `CLOSURE_RED`, `POLICE_BLUE #3346C9`).
  - Driving screen (mockup px × 1.5 = dp): turn card fill `#7C3AED`, white text, margins 15 dp, radius 24 dp, padding 15 × 18 dp, distance 36 sp ExtraBold, road 20 sp; lanes 33 × 30 dp, radius 7.5 dp, gap 6 dp, inactive `#FFFFFF` at 25 % with white arrow, active `#FFFFFF` with `#7C3AED` arrow; "then" chip `#5B21B6`, radius 15 dp, 16.5 sp, under the card at its left. Toll switch 60 dp square, radius 18 dp, **top right under the turn card**. Speed disc 69 dp (night `#1B1F25` text `#E8EAEE`; day `#FFFFFF` text `#2B2F36`), 24 sp ExtraBold with "km/h" 12 sp; limit disc 51 dp, `#FFFFFF`, 6 dp ring `#E5332A`, text `#111418` 19.5 sp ExtraBold; bottom left, above the panel. Bottom panel radius 27 dp top corners, padding 15 × 21 dp (night `#1B1F25` / text `#E8EAEE`; day `#FFFFFF` / `#2B2F36`), arrival time 30 sp ExtraBold, "23 min, 31 km" 19.5 sp; End `#E5332A`, white, radius 18 dp, top right of the panel; badges 15 sp, radius 12 dp (night `#262B33`, day `#F3F0FA`). Day values are the plan writer's call (the mockup shows night only).
- **No "·" separators** in any new text: "23 min, 31 km".
- FR + EN: every UI string in `values/strings.xml` and `values-fr/strings.xml`; turn text built in Kotlin from structured data (core returns none).
- Constants (builder's calls, from the design note's "Left to the builder"): GPS interval 1000 ms during a trip, 5000 ms otherwise while the app is visible, off when it is not (until 4.4c's foreground service); `FOLLOW_RETURN_S = 8.0`; simulator tick 50 ms; time speeds `[1, 2, 4, 8, 16]`; search shows 20 results; route clip margin 25 % of the view's footprint size on each side.
- End of every task: `cargo test --workspace`, `cargo test -p brumie-ffi --features dev-key`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf`. Tasks touching `crates/ffi` or `android/` also: `free -g` (stop if under 4 GB available), `cd android && ./gradlew assembleDebug check`, `scripts/check-apk.sh android/app/build/outputs/apk/debug/app-debug.apk`, `cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings`. From Task 7 on also `cargo test -p brumie-ffi --features dev-key,sim-drive`.
- Reference images: regenerate with `BRUMIE_UPDATE_REFS=1 cargo test -p brumie-render-wgpu --test reference`, open every changed PNG (Read tool) and say in the task report what it shows; never regenerate without looking.
- Phone steps: the S23 is reached over wireless adb only (`~/Android/Sdk/platform-tools/adb devices`; the port changes on reconnect). If it is not listed, ask the owner to reconnect. Never send a power or sleep key. `connectedDebugAndroidTest` uninstalls the app: reload the pack from `/sdcard/Download/puy-de-dome.lifted.brumiepack` afterwards. Gestures and frame timing: memory note `brumie-test-phone` (uinput + SurfaceFlinger `--latency`). The owner drives only to work: no step waits for a real drive.

## Review Focus

1. **The pack is closed or changed while a trip or a plan runs** (user picks another pack mid-drive; `Navigator` closed from Kotlin while a routing thread is inside `notify`): no deadlock, no panic, no thread joining itself; the plan call returns an error. → Task 5 `drop_from_notify_does_not_join_itself`; Task 6 `close_during_plan_returns_error`.
2. **No fix, a stale fix or a fix without speed/bearing/accuracy** (GPS just turned on, indoors, permission denied): Go says why instead of starting; a fix with missing fields is used with NaN speed/bearing and 50 m accuracy, never crashes. → Task 6 `plan_without_position_is_no_position`, `fix_without_optional_fields_is_accepted`.
3. **Destination off the road network or outside the pack** (a hit in a forest, a pack without routing): Go shows a reason, the map keeps working. → Task 6 `plan_far_from_roads_is_an_error`, `pack_without_routing_has_no_navigation`.
4. **The car stands still** (red light, arrived, GPS lost in a tunnel): the map stops drawing once the puck and follow camera have settled (no 120 Hz while nothing moves) and starts again on the next fix. → Task 8 `still_car_stops_frames`.
5. **A long route** (the longest Puy-de-Dôme route, ~5 000 shape points) at follow zoom: the per-frame overlay holds only the points near the view, and a line crossing the view with no vertex inside it still shows. → Task 4 `clip_keeps_only_points_near_the_view`, `clip_keeps_a_segment_crossing_the_view`.

---

### Task 1: Violet navigation

**Files:**
- Modify: `crates/core/src/style.rs` (`NAV_BLUE` → `NAV_VIOLET`, `NAV_VIOLET_NIGHT`; `OverlayColors` gains `route`; reserved-color tests), `crates/render-wgpu/src/overlay.rs` (puck and pin color from `MapOverlay::nav_color`), `crates/render-wgpu/tests/reference.rs` and changed `crates/render-wgpu/tests/reference/*.png`, `crates/viewer/src/drive_ui.rs`, `crates/viewer/src/overlay.rs` (its own `NAV_BLUE` panel color)

**Interfaces:**
- Produces (`core::style`):
  ```rust
  pub const NAV_VIOLET: Rgba;        // #7C3AED
  pub const NAV_VIOLET_NIGHT: Rgba;  // #9B6BFF
  pub struct OverlayColors { pub route: Rgba, pub route_casing: Rgba, pub trail: Rgba }
  // DAY: route #7C3AED, casing #4C1D95, trail #A9B0BB; NIGHT: route #9B6BFF, casing #2E1065, trail #4B515B
  ```
- Produces (`render-wgpu`): `MapOverlay { lines, puck, pin, nav_color: Rgba }`, `Default` with `nav_color = NAV_VIOLET`; puck fill and pin use `nav_color` (white border unchanged).

- [ ] **Step 1: Write the failing tests** (`style.rs`; update the existing overlay color asserts):
  ```rust
  #[test] fn overlay_colors_are_violet()   // DAY.route == #7C3AED, DAY.route_casing == #4C1D95, NIGHT.route == #9B6BFF, NIGHT.route_casing == #2E1065
  #[test] fn navigation_violets_are_reserved() // neither violet appears in day/night base-map rules nor the label palette (extend reserved_colors_not_in_base_map)
  ```
  and in `overlay.rs`: `puck_uses_nav_color` (a `MapOverlay` with `nav_color = NAV_VIOLET_NIGHT`: the puck mesh's fill vertices carry `#9B6BFF`).
- [ ] **Step 2: Run** `cargo test -p brumie-core style && cargo test -p brumie-render-wgpu overlay` — Expected: FAIL.
- [ ] **Step 3: Implement.** Remove `NAV_BLUE` (no alias). The viewer's drive overlay uses `colors.route` for the route ahead and sets `nav_color = colors.route`.
- [ ] **Step 4: Regenerate the reference images** that show a route, puck or pin; look at each.
- [ ] **Step 5: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 6: Commit** — `feat(style): navigation is violet`.

### Task 2: Roundabout `toward` (carry-over)

**Files:**
- Modify: `crates/core/src/routing/route.rs` (the `toward` loop), `docs/superpowers/followups/plan-4-deferred.md` (mark the Plan 4.2 item fixed)

**Interfaces:**
- Produces: for every maneuver, `toward` searches the route edges **after the edge its `street` comes from** (`NodeStep::street_edge`; for a `Roundabout` the exit road, so ring edges are never searched), up to the next maneuver's edge, as now. Kept per maneuver in a local `Vec<usize>` during assembly; `Maneuver` gains no field.

- [ ] **Step 1: Write the failing tests** (`route.rs`, test graph from `testgraph.rs`):
  ```rust
  #[test] fn roundabout_toward_skips_the_ring()   // ring named "Place X" (3 edges), unnamed exit link, then "Avenue Y": the Roundabout maneuver's toward == "Avenue Y"
  #[test] fn roundabout_toward_uses_ref_after_exit() // unnamed ring, unnamed exit, then a road with ref "D 2089" only: toward == "D 2089"
  ```
  If both pass on master, first find the failing case the Plan 4.2 review meant (named exit edge skipped) with one more test, and write it down in the report.
- [ ] **Step 2: Run** `cargo test -p brumie-core toward` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS (existing `toward` tests unchanged).
- [ ] **Step 5: Commit** — `fix(routing): roundabout toward looks past the exit road`.

### Task 3: Simulated drive moves to host

**Files:**
- Create: `crates/host/src/sim.rs` (moved from `crates/viewer/src/sim.rs`, with its tests), `SimCar` in it
- Modify: `crates/host/Cargo.toml` (feature `sim = []`), `crates/host/src/lib.rs` (`#[cfg(feature = "sim")] pub mod sim`), `crates/viewer/Cargo.toml` (host with `features = ["sim"]`), `crates/viewer/src/drive_ui.rs`, `crates/viewer/src/measure.rs`, `crates/viewer/src/main.rs`
- Delete: `crates/viewer/src/sim.rs`

The simulator sits behind host's `sim` feature so the phone's release library never contains it (Task 7 turns it on through ffi's `sim-drive`).

**Interfaces:**
- Produces (`brumie_host::sim`): everything public in today's viewer `sim.rs` (`SimPath`, `SimDrive`, `GpsQuality`, `TIME_SPEEDS`, `TUNNEL_S`, `side_exit`), plus `miss_target` moved from `drive_ui.rs`, plus:
  ```rust
  pub enum SimTurn { MissNext, SideExit }
  /// The simulated car: a SimDrive and which route generation it drives.
  pub struct SimCar { /* sim: SimDrive, driven_generation: u32, on_route_path: bool */ }
  impl SimCar {
      pub fn start(g: &mut Graph, route: &Route, generation: u32, seed: u64) -> SimCar;
      pub fn sim(&mut self) -> &mut SimDrive;            // advance, quality, now_ms
      pub fn follow_if_needed(&mut self, g: &mut Graph, route: &Route, state: &NavState); // after a route switch: drive the new route from the match
      pub fn turn(&mut self, g: &mut Graph, route: &Route, state: &NavState, kind: SimTurn) -> bool; // false without a target or off the route path
  }
  ```
  `SimCar::follow_if_needed` and `turn` are today's `Drive::follow` / `Drive::key(MissTurn | TurnOff)` bodies; the viewer's `Drive` and `measure.rs` both call them (this closes the "measure.rs copies Drive::key / follow" drift finding).

- [ ] **Step 1: Move** `sim.rs` and its tests to host unchanged; fix imports. Run `cargo test -p brumie-host sim` — Expected: PASS (same tests, new crate).
- [ ] **Step 2: Write the failing tests** (`host/src/sim.rs`, fixture `testdata/clermont.brumiepack`, a route between two Clermont points used by the existing viewer drive tests):
  ```rust
  #[test] fn car_follows_a_new_route_from_the_match()   // after a generation change, follow_if_needed moves the car onto the new path within 30 m of where it was
  #[test] fn miss_turn_leaves_the_route()                // turn(MissNext) → true; within 60 simulated s a fix lies > 40 m from the route
  #[test] fn turn_off_route_path_is_refused()            // a second turn before follow_if_needed → false
  ```
- [ ] **Step 3: Run** `cargo test -p brumie-host sim` — Expected: FAIL (`SimCar` missing).
- [ ] **Step 4: Implement** `SimCar`; switch `drive_ui.rs` and `measure.rs` to it (delete their copies).
- [ ] **Step 5: Run** all end-of-task checks, plus `cargo test -p brumie-viewer --release -- --ignored measure_simulated_drives --nocapture` — Expected: PASS, numbers within noise of `plan-4-deferred.md` "Measurements (Plan 4.2, simulated GPS)".
- [ ] **Step 6: Commit** — `refactor(host): simulated drive shared by viewer and phone`.

### Task 4: Shared drive view, route clipped to the view (carry-over)

**Files:**
- Create: `crates/host/src/drive.rs`
- Modify: `crates/host/src/lib.rs`, `crates/viewer/src/drive_ui.rs` (`Drive` wraps `DriveView` + `SimCar`), `docs/superpowers/followups/plan-4-deferred.md` (mark the 4.3b `set_overlay` / `mark_route` carry-over fixed)

**Interfaces:**
- Consumes: `OverlayColors` (Task 1), `Glide`, `split_route`, `NavDriver`, `FollowInput`.
- Produces (`brumie_host::drive`):
  ```rust
  pub const ROUTE_WIDTH_PX: f32 = 12.0; pub const ROUTE_CASING_PX: f32 = 17.0; pub const TRAIL_WIDTH_PX: f32 = 14.0; // moved from the viewer
  /// Driver, puck smoothing and overlay of one trip (one per trip, any clock in ms).
  pub struct DriveView { /* driver, glide, state, last_fix, shown, glide_generation, projected: Arc<[WorldPoint]> per generation */ }
  impl DriveView {
      pub fn start(route: Route, trip: Trip, workers: &RoutingWorkers) -> DriveView;
      pub fn on_fix(&mut self, fix: &Fix, workers: &RoutingWorkers) -> NavState;
      pub fn accept(&mut self, result: JobResult, workers: &RoutingWorkers) -> Option<JobResult>; // non-nav results handed back
      pub fn toggle_tolls(&mut self, workers: &RoutingWorkers) -> bool;
      pub fn state(&self) -> NavState;
      pub fn route(&self) -> &Route;
      pub fn trip(&self) -> Trip;                       // current options included
      pub fn last_reroute(&self) -> Option<RerouteTiming>;
      pub fn last_speed_mps(&self) -> Option<f32>;
      pub fn frame(&mut self, now_ms: u64, camera: &Camera, night: bool, moving: bool) -> (MapOverlay, Option<FollowInput>);
      pub fn settling(&self, now_ms: u64) -> bool;      // the glide still moves the puck (its offset decays or it extrapolates)
      pub fn stop(self, workers: &RoutingWorkers);
  }
  /// Index ranges of `points` whose segments touch the box (min, max) grown by `margin` on each side.
  pub fn clip_runs(points: &[WorldPoint], min: WorldPoint, max: WorldPoint, margin: f64) -> Vec<Range<usize>>;
  ```
  `frame` builds the driven trail (trail color, no casing, `avoid_labels: false`) and the route ahead (`colors.route`, casing, `avoid_labels: true`) as today's viewer overlay does, but from `projected` (projected once per route generation) and **only for the runs `clip_runs` keeps** around `camera.footprint()`'s bounding box with a margin of 25 % of its larger side; each run is one `OverlayLine` (the puck's split point joins the runs it falls in). Pin at the route's last point; `nav_color = colors.route`. `FollowInput` as the viewer's `Drive::frame` builds it today (`speed 0` when `moving` is false).

- [ ] **Step 1: Write the failing tests** (`drive.rs`):
  ```rust
  #[test] fn clip_keeps_only_points_near_the_view()   // 20 000-point straight line 200 km long, box 1 km wide around its middle: the runs hold < 300 points, all within the grown box or one step outside it
  #[test] fn clip_keeps_a_segment_crossing_the_view()  // a 2-point line passing through the box with both ends far outside: one run 0..2
  #[test] fn clip_splits_runs_that_leave_and_return()  // a U-shaped line leaving and re-entering the box: two runs
  #[test] fn frame_matches_the_unclipped_overlay_on_screen() // Clermont fixture route, follow camera at z16: every overlay point is one of the projected route points or the puck; the union of runs covers every route segment touching the box
  #[test] fn frame_debug_hides_positions()             // format!("{:?}", overlay) has no digits of any route coordinate
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-host drive` — Expected: FAIL.
- [ ] **Step 3: Implement** `DriveView` from the viewer's `Drive` (driver, glide, `sync_glide`, overlay, follow input), then make the viewer's `Drive` hold a `DriveView` and a `SimCar` and pass the viewer camera to `frame`.
- [ ] **Step 4: Run** all end-of-task checks and the measuring harness (as Task 3) — Expected: PASS; viewer drive tests unchanged except moved ones.
- [ ] **Step 5: Commit** — `feat(host): shared drive view, route overlay clipped to the view`.

### Task 5: Single-route job and worker hand-off rules

**Files:**
- Modify: `crates/host/src/routing.rs`, `crates/host/src/nav.rs` (`accept` hands `Route` results back like `Choices`)

**Interfaces:**
- Produces (`brumie_host`):
  ```rust
  Job::Route { id: u64, from: LonLat, to: LonLat, route_type: RouteType, options: RouteOptions }   // urgent thread; shares the Choices slot: a newer Route or Choices replaces a queued one
  JobResult::Route { id: u64, result: Result<Route, RouteError>, search_ms: u32 }
  JobResult::Superseded { id: u64 }   // sent for a queued Route or Choices replaced before it started, so a waiter never hangs
  ```
  Runs `core::routing::route` with the urgent label cap. `Debug` hides `from`, `to` and the route. Rules made explicit and tested: `notify` is never called with the state lock held (a `notify` that calls `try_recv` must not deadlock); `Drop for RoutingWorkers` does not join the current thread (it only sets shutdown for it), so the last `Arc` dropped inside `notify` cannot deadlock.

- [ ] **Step 1: Write the failing tests** (`routing.rs` tests module, Clermont fixture):
  ```rust
  #[test] fn route_job_gives_one_route()                // Job::Route Fastest between two Clermont points → JobResult::Route Ok with route_type Fastest
  #[test] fn newer_plan_supersedes_queued_plan()        // urgent gate closed; Route id 1 then Route id 2; open → Superseded{1} and Route{2}
  #[test] fn notify_may_take_results()                  // notify closure calls try_recv through a OnceLock<Weak<..>>: a Route job completes within 10 s (no deadlock)
  #[test] fn drop_from_notify_does_not_join_itself()    // the only strong ref is taken and dropped inside notify: the test returns within 10 s, no panic
  #[test] fn route_debug_hides_positions()
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-host routing` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(host): single-route job, safe notify and drop`.

### Task 6: ffi `Navigator`: position, search, plan, trip

**Files:**
- Create: `crates/ffi/src/nav.rs` (Navigator, records), `crates/ffi/src/search.rs`
- Modify: `crates/ffi/src/lib.rs`, `crates/ffi/src/pack.rs` (`PackHandle` holds `Arc<LoadedPack>`)

**Interfaces:**
- Consumes: `DriveView` (Task 4), `Job::Route` / `Superseded` (Task 5), `core::search::search`.
- Produces (UniFFI):
  ```rust
  #[derive(uniffi::Record)] pub struct GeoPoint { pub lon: f64, pub lat: f64 }
  #[derive(uniffi::Record)] pub struct GpsFix { pub lon: f64, pub lat: f64, pub speed_mps: Option<f32>, pub bearing_deg: Option<f32>, pub accuracy_m: Option<f32> }
  #[derive(uniffi::Record)] pub struct SearchHit { pub name: String, pub context: String, pub place: GeoPoint, pub distance_m: f64 }
  #[derive(uniffi::Enum)] pub enum TurnKind { /* mirrors core ManeuverKind, same order */ }
  #[derive(uniffi::Record)] pub struct LaneInfo { pub directions: u16, pub active: bool }   // core LaneDir bits
  #[derive(uniffi::Record)] pub struct TurnInfo { pub kind: TurnKind, pub street: String, pub road_ref: String, pub toward: String, pub roundabout_exit: u8, pub lanes: Vec<LaneInfo> }
  #[derive(uniffi::Enum)] pub enum TripStatus { WaitingForFix, OnRoute, OffRoute, Rerouting, Arrived }
  #[derive(uniffi::Enum)] pub enum SimGps { Clean, Normal, Poor, Tunnel }
  #[derive(uniffi::Record)] pub struct SimInfo { pub time_speed: u32, pub gps: SimGps }
  #[derive(uniffi::Record)] pub struct TripSnapshot {
      pub status: TripStatus,
      pub turn: Option<TurnInfo>, pub distance_to_turn_m: f64,
      pub then_turn: Option<TurnInfo>, pub then_distance_m: f64,   // the maneuver after `turn`, and the distance between them
      pub speed_kmh: Option<u16>, pub speed_limit_kmh: Option<u16>,  // None: unknown
      pub remaining_m: f64, pub remaining_s: f64,
      pub tolls_allowed: bool,
      pub generation: u32,
      pub last_reroute_ms: Option<u32>,                              // Some(0) for a ready (pre-computed) switch
      pub sim: Option<SimInfo>,                                      // simulated trips only
  }
  #[derive(uniffi::Error)] pub enum NavError { NoRouting, NoPosition, NoRoadNearOrigin, NoRoadNearDestination, NoRoute, Superseded, Closed, NotAvailable }
  #[derive(uniffi::Object)] pub struct PlannedRoute;   // length_m() -> f64, duration_s() -> f64, uses_tolls() -> bool
  #[derive(uniffi::Object)] pub struct Navigator;
  impl Navigator {
      #[uniffi::constructor] pub fn new(pack: Arc<PackHandle>) -> Arc<Navigator>;  // spawns the workers only if the pack has routing
      pub fn has_routing(&self) -> bool;
      pub fn on_fix(&self, fix: GpsFix);              // keeps only the latest fix; feeds a running real trip
      pub fn has_position(&self) -> bool;
      pub fn search(&self, query: String, near: GeoPoint, max: u32) -> Vec<SearchHit>;   // blocking; max clamped to 20
      pub fn plan_fastest(&self, from: Option<GeoPoint>, to: GeoPoint) -> Result<Arc<PlannedRoute>, NavError>; // blocking; None = latest fix; tolls per the last toll choice (default allowed)
      pub fn start_trip(&self, route: Arc<PlannedRoute>, simulated: bool) -> Result<(), NavError>; // ends a running trip first; simulated → NotAvailable without `sim-drive`
      pub fn end_trip(&self);
      pub fn snapshot(&self) -> Option<TripSnapshot>;  // None without a trip
      pub fn toggle_tolls(&self) -> bool;              // true when switched at once
      pub fn close(&self);                             // ends the trip, stops the workers; later calls give Closed / no-ops
  }
  // crate-internal, for MapView (Task 8):
  pub(crate) struct DriveFrame { pub overlay: MapOverlay, pub follow: Option<FollowInput>, pub active: bool }
  impl Navigator { pub(crate) fn drive_frame(&self, camera: &Camera, night: bool) -> Option<DriveFrame>; }
  ```
  Clock: a real trip's fix time is the ffi's monotonic clock (`Instant` at `Navigator::new`) when `on_fix` is called; `drive_frame` reads the same clock. A missing speed or bearing becomes NaN, a missing accuracy 50 m. `notify` holds a `Weak` to the navigator's state and drains every result (4.2 contract): nav results go to the trip, `Route`/`Superseded` to the waiting `plan_fastest` (condvar by id). Search reuses one `SearchScratch` behind its own mutex (not the navigator lock). `distance_m` is the great-circle distance from `near`. `Debug` of `GeoPoint`, `GpsFix`, `SearchHit`, `PlannedRoute` prints `<hidden>` for positions.

- [ ] **Step 1: Write the failing tests** (`nav.rs`, `search.rs`; Clermont fixture via `PackHandle::test_fixture()`):
  ```rust
  #[test] fn search_finds_a_clermont_place()            // "jaude" near Place de Jaude → first hit's name contains "Jaude", distance_m < 2 000
  #[test] fn plan_from_a_point_gives_a_fastest_route()  // plan_fastest(Some(a), b) Ok, length_m > 0
  #[test] fn plan_without_position_is_no_position()     // plan_fastest(None, b) before any fix → Err(NoPosition)
  #[test] fn plan_uses_the_latest_fix()                 // on_fix(a) then plan_fastest(None, b) Ok
  #[test] fn plan_far_from_roads_is_an_error()          // `to` 5 km outside the fixture's bounds → Err(NoRoadNearDestination)
  #[test] fn pack_without_routing_has_no_navigation()   // a pack with only MapTiles: has_routing false, plan → Err(NoRouting), search → empty
  #[test] fn real_trip_follows_fixes()                  // start_trip(real); fixes every 1 s along the route shape: status OnRoute, remaining_m decreases, turn is Some
  #[test] fn fix_without_optional_fields_is_accepted()  // GpsFix with None speed/bearing/accuracy: no panic, snapshot Some
  #[test] fn close_during_plan_returns_error()          // urgent gate closed, plan on a thread, close(): plan returns Err(Closed | Superseded) within 10 s
  #[test] fn simulated_trip_needs_the_feature()         // #[cfg(not(feature = "sim-drive"))]: start_trip(simulated) → Err(NotAvailable)
  #[test] fn debug_hides_positions()                    // GeoPoint, GpsFix, SearchHit
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-ffi nav search` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS; Kotlin bindings regenerate (`assembleDebug`).
- [ ] **Step 5: Commit** — `feat(ffi): navigator with search, planning and trips`.

### Task 7: Simulated drive on the phone (debug builds)

**Files:**
- Create: `crates/ffi/src/sim.rs` (`#[cfg(feature = "sim-drive")]`)
- Modify: `crates/ffi/Cargo.toml` (feature `sim-drive = ["brumie-host/sim"]`), `crates/ffi/src/nav.rs`, `android/app/build.gradle.kts` (debug features `dev-key`, `sim-drive`), `CLAUDE.md` Commands (the `--features dev-key,sim-drive` test line)

**Interfaces:**
- Consumes: `SimCar`, `TIME_SPEEDS`, `GpsQuality` (Task 3).
- Produces (UniFFI, on `Navigator`; stubs return `Err(NotAvailable)` without the feature):
  ```rust
  pub fn sim_set_time_speed(&self, speed: u32) -> Result<(), NavError>;   // one of TIME_SPEEDS, else the nearest
  pub fn sim_cycle_gps(&self) -> Result<SimGps, NavError>;                // Clean → Normal → Poor → Tunnel → Clean
  pub fn sim_wrong_turn(&self) -> Result<bool, NavError>;                 // SimTurn::MissNext; false without a target
  ```
  A simulated trip starts the car at the route's start (time speed 1, Normal GPS) and runs a `brumie-sim` thread that every 50 ms advances the `SimCar` to the trip clock and feeds its fixes to the trip (and `follow_if_needed` after a route switch); `on_fix` from real GPS is ignored by a simulated trip. The simulated clock is `sim_ms = base_sim + wall_elapsed × time_speed`, rebased when the speed changes; `drive_frame` uses it, so the puck glides at the simulated speed. The thread stops (joined, never from itself) on `end_trip`, `start_trip` and `close`. `snapshot().sim` is `Some` for simulated trips.

- [ ] **Step 1: Write the failing tests** (`sim.rs`, `#[cfg(feature = "sim-drive")]`; a test-only `Navigator::sim_advance_ms(ms)` that steps the simulated clock and sim without the thread):
  ```rust
  #[test] fn simulated_trip_arrives()             // Clermont route ~2 km, time speed 16, advance in 50 ms steps: Arrived within 10 simulated min
  #[test] fn wrong_turn_reroutes()                // sim_wrong_turn true; generation increases within 90 simulated s; last_reroute_ms is Some
  #[test] fn real_fixes_are_ignored_in_simulation() // on_fix far away during a simulated trip: status stays OnRoute
  #[test] fn end_trip_stops_the_thread()          // start (with thread), end_trip: returns within 1 s, no further snapshot
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-ffi --features dev-key,sim-drive sim` — Expected: FAIL.
- [ ] **Step 3: Implement**; Gradle passes `sim-drive` with `dev-key` for debug only.
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS. Check the release library has no simulator: `cargo build -p brumie-ffi --release` then `nm -C target/release/libbrumie_ffi.so | grep -c 'host::sim'` → 0, and the same grep on a `--features sim-drive` build → more than 0 (the check can see it).
- [ ] **Step 5: Commit** — `feat(ffi): simulated drive for debug builds`.

### Task 8: Map drive mode

**Files:**
- Modify: `crates/ffi/src/map.rs`

**Interfaces:**
- Consumes: `Navigator::drive_frame` (Task 6), `FollowCamera`, `Motion::ease_to`, `Detail::Driving`.
- Produces (UniFFI, on `MapView`):
  ```rust
  pub fn set_navigator(&self, nav: Option<Arc<Navigator>>);
  pub fn recenter(&self);              // follow mode on (glides in)
  pub fn is_following(&self) -> bool;  // Kotlin shows the recenter button when a trip runs and this is false
  pub fn center(&self) -> GeoPoint;    // the camera center: search reference without a fix, simulated trips' origin
  ```
  Each `render_frame`: when `drive_frame` gives a frame, the renderer gets its overlay and `Detail::Driving`; while following, `FollowCamera::step` moves the camera (enter with `reset()`). A queued pan, pinch, rotation or tilt turns follow off and stamps the gesture time; `FOLLOW_RETURN_S = 8.0` s after the last gesture follow comes back on its own. A trip starting turns follow on; when `drive_frame` gives none (trip ended or no navigator) the overlay is cleared, labels go back to `Detail::Browsing`, follow goes off and the camera eases to bearing 0, pitch 0 over 0.6 s. `render_frame` asks for another frame while the frame is `active` (the car moves or the puck settles) or the follow camera is not `settled`; otherwise it stops, and Kotlin's next request draws the next fix.

- [ ] **Step 1: Write the failing tests** (`map.rs` tests; no surface needed: a test helper `MapView::step_for_test(frame_time_nanos) -> bool` runs `render_frame` without a surface, already the R-A behaviour, plus reading the camera):
  ```rust
  #[test] fn trip_turns_follow_on()             // simulated or real trip started + set_navigator: after 2 s of frames pitch ≈ FOLLOW_PITCH_DEG, is_following
  #[test] fn gesture_pauses_follow_then_it_returns() // pan → is_following false; frames over 8.1 s with no gesture → true
  #[test] fn recenter_resumes_follow()
  #[test] fn still_car_stops_frames()           // real trip, one fix with speed 0, frames until false: returns false within 3 s of frame time, and true again after a new fix
  #[test] fn trip_end_restores_browsing()        // end_trip: within 1 s of frames bearing 0, pitch 0, is_following false
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-ffi map` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(ffi): map follows the trip`.

### Task 9: GPS, turn text and units in Kotlin

**Files:**
- Create: `android/app/src/main/kotlin/org/brumie/app/nav/GpsSource.kt`, `nav/TurnText.kt`, `nav/Units.kt`, `android/app/src/test/kotlin/org/brumie/app/nav/TurnTextTest.kt`, `nav/UnitsTest.kt`
- Modify: `android/app/src/main/AndroidManifest.xml` (`ACCESS_FINE_LOCATION`, `ACCESS_COARSE_LOCATION`), `res/values/strings.xml`, `res/values-fr/strings.xml`, `scripts/check-apk.sh` (allow exactly these two new permissions; `INTERNET` still refused)

**Interfaces:**
- Consumes: `Navigator.onFix`, `TurnInfo`, `TurnKind` (Task 6).
- Produces (Kotlin):
  ```kotlin
  /** GPS_PROVIDER updates on its own HandlerThread "brumie-gps", handed to [onFix]; never logged, never kept here. */
  class GpsSource(context: Context, onFix: (GpsFix) -> Unit) { fun start(intervalMs: Long); fun stop(); val permitted: Boolean }
  data class TextLine(@StringRes val id: Int, val args: List<Any> = emptyList())
  fun turnAction(turn: TurnInfo): TextLine   // "Turn right", "Take the 2nd exit", "Keep left", "You have arrived"…
  fun turnRoad(turn: TurnInfo): TextLine?    // street, else road_ref, else "toward %s" with toward, else null
  fun formatDistance(m: Double, locale: Locale): String   // < 100 m: nearest 5 m; < 1 km: nearest 10 m; < 10 km: one decimal ("1,2 km" / "1.2 km"); else whole km
  fun formatDuration(s: Double, locale: Locale): String   // "< 1 min", "23 min", "1 h 05"
  fun formatArrival(nowMillis: Long, remainingS: Double, is24h: Boolean, locale: Locale): String
  ```
  Ordinals for roundabout exits come from string resources (`exit_1` … `exit_9`, `exit_n`), FR and EN. `GpsSource` uses `LocationManager.requestLocationUpdates(GPS_PROVIDER, intervalMs, 0f, listener, looper)`; missing speed/bearing/accuracy map to null.

- [ ] **Step 1: Write the failing JVM tests:**
  ```kotlin
  @Test fun everyTurnKindHasAnAction()        // each TurnKind → a non-zero id; Roundabout with exit 2 → the "2nd exit" id with its arg
  @Test fun roadFallsBackToRefThenToward()    // street "" ref "A 71" → ref; both "" toward "Riom" → toward line; all "" → null
  @Test fun distancesRoundLikeTheMockup()     // 300.0 → "300 m", 1234.0 FR → "1,2 km", EN → "1.2 km", 31 400.0 → "31 km", 47.0 → "45 m"
  @Test fun durations()                       // 30 → "< 1 min", 1380 → "23 min", 3900 → "1 h 05"
  @Test fun arrivalClock24hAnd12h()
  @Test fun noMiddleDotInAnyString()          // values and values-fr strings.xml contain no "·" (reads the files from src/main/res)
  ```
- [ ] **Step 2: Run** `cd android && ./gradlew testDebugUnitTest` — Expected: FAIL.
- [ ] **Step 3: Implement**, with the strings in both languages.
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(android): GPS source, turn text and units`.

### Task 10: Driving screen and a bare way to Go

**Files:**
- Create: `android/app/src/main/kotlin/org/brumie/app/drive/DrivingScreen.kt`, `drive/ManeuverIcon.kt`, `drive/TollSwitch.kt`, `drive/SimPanel.kt` (shown only when `BuildConfig.DEBUG` and the trip is simulated), `search/BareSearch.kt` (search field, result rows, bare place sheet)
- Modify: `android/app/src/main/kotlin/org/brumie/app/ui/BrumieApp.kt` (screen state: Browsing, Searching, Place, Driving), `map/MapScreen.kt` (passes the `MapView` up so the app can call `setNavigator`, `recenter`, `isFollowing`, `center`), strings FR/EN

**Interfaces:**
- Consumes: Tasks 6–9.
- Produces (behaviour):
  - One `Navigator` per pack (`remember(handle)`, closed with the pack), set on the `MapView`. `GpsSource` runs while the activity is started and location is permitted: 1000 ms during a trip, 5000 ms otherwise.
  - Browsing: a one-line "Search" pill at the bottom (violet search icon, never wraps) opens the bare search: text field, results on every keystroke (`collectLatest`, `Dispatchers.Default`), reference = latest fix if `hasPosition()` else `MapView.center()`. Row: name (ellipsis), context with " · " shown as ", " (until 4.4b's structured fields), distance at the right (never wraps). Tap → bare place sheet: name, context, distance, a violet **Go**.
  - Go: if location is not permitted, ask (`RequestMultiplePermissions`, fine + coarse); denied → a short message, no trip. Without a fix → "Waiting for GPS position" message. Else `planFastest(null, place)` on `Dispatchers.Default`, then `startTrip(route, false)`. Debug builds: a "Simulated drive" switch next to "Change map pack"; when on, Go plans from `MapView.center()` and starts a simulated trip (no permission needed). Plan errors show their reason (string per `NavError`).
  - Driving (layout and colors: Global Constraints): turn card (`ManeuverIcon` + distance, road line, lanes), "then" chip, toll switch top right under the card (placeholder "€" glyph, violet fill when tolls are allowed, panel color with a diagonal stroke when avoided; content descriptions "Tolls allowed" / "Avoiding tolls"; tap → `toggleTolls()`), speed and limit bottom left, bottom panel (arrival time, "23 min, 31 km", End, "Offline map" and "Trip not recorded" badges), recenter button (round, panel color, violet icon) only while `!isFollowing()`. `TripStatus.WaitingForFix` → the card says "Waiting for GPS position"; `Rerouting` → "Finding a new route"; `Arrived` → the card says "You have arrived" and the panel keeps End (the arrival card comes in 4.4c). End → `endTrip()`, back to browsing.
  - While driving: the snapshot is read every 250 ms on the main thread, and each read requests a render frame; the screen stays on (`view.keepScreenOn` while Driving); every drawn element marks itself with `coversMap`.
  - `ManeuverIcon`: Canvas paths, white strokes 3 dp: straight, slight / normal / sharp turn, U-turn, roundabout (ring + exit), keep / exit (fork), merge, arrive (pin); left kinds mirror right ones.
  - `SimPanel` (debug, simulated trips): time speed (cycles ×1 → ×16), GPS quality (cycles), "Wrong turn", and the last reroute time; content descriptions `sim_speed`, `sim_gps`, `sim_wrong_turn` so uiautomator can tap them.

- [ ] **Step 1: Write the failing instrumented test** `android/app/src/androidTest/kotlin/org/brumie/app/DriveFlowTest.kt` (Clermont fixture installed as in `FfiPackTest`, simulated drive): search "jaude", tap the first row, Go → the turn card is displayed within 10 s; End → the Search pill is displayed again.
- [ ] **Step 2: Run** `cd android && ./gradlew connectedDebugAndroidTest` — Expected: FAIL. (Uninstalls the app: reload the Puy-de-Dôme pack after.)
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks and the instrumented test — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(android): driving screen and search to Go`.

### Task 11: Phone check and measurements

**Files:**
- Modify: `docs/superpowers/followups/plan-4-deferred.md` (new section "Plan 4.4a"), `.superpowers/RESUME.md`

- [ ] **Step 1: Install** the debug APK (`./gradlew installDebug`), load `/sdcard/Download/puy-de-dome.lifted.brumiepack` if needed.
- [ ] **Step 2: Simulated drive over adb** (Simulated drive on, map centred on Clermont): search "pharmacie", Go; check and screenshot: violet route, puck and pin by day and night (`cmd uimode night yes/no`, restored after); turn card, then chip, lanes where present, speed and limit, ETA panel, badges; time speed ×8; Wrong turn → new route (note the reroute ms shown); toll switch both ways; pan away → recenter shows, follow returns after about 8 s; screen stays on for 2 min with no touch; arrival line; End → browsing, north-up and flat.
- [ ] **Step 3: Measure** in follow mode at ×1 and ×8 with labels: SurfaceFlinger present intervals of the map layer (p95, late frames), as in "Plan 4.3b"; idle check with the car stopped (newest frame unchanged over 3 s); `dumpsys meminfo org.brumie.app` PSS while driving: write it as the 4.4 memory budget figure (spec §8).
- [ ] **Step 4: Real GPS, standing still:** permission prompt shown on first Go; after granting, a fix arrives (Go plans from it; no coordinate on screen or in `logcat`). Check `adb logcat -d | grep -iE 'brumie|org.brumie'` shows no coordinate, query or place name.
- [ ] **Step 5: Write** the results, rulings made during execution and carry-overs into `plan-4-deferred.md` "Plan 4.4a"; update `.superpowers/RESUME.md`.
- [ ] **Step 6: Commit** — `docs: Plan 4.4a phone check`.
