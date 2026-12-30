# Plan 4.4b: Browsing and planning — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On the S23, look things up on the map (search with streets, categories shown on the map, taps on icons and names, long-press anywhere) and plan a trip between any two points in a route selector, then drive it.

**Architecture:** The packer stores each place's street, house number and OSM feature id as separate fields in a new Search format (version 2), so the app builds its text in French or English and a tapped map label leads to its search entry. Core gains category queries, a label hit test, a camera fit and four route types whose near-identical results merge; the host streams route choices one by one. `crates/ffi` exposes them: a `RoutePlan` object fills up as cards arrive, and `MapView` draws what browsing needs (position, pins, route lines with time tags) from requests the UI thread queues without waiting for a frame. Kotlin replaces the bare search with the bottom sheet, menu, search screen, place sheet and route selector.

**Tech Stack:** Rust 2024 workspace, UniFFI 0.33, wgpu 31; Kotlin + Jetpack Compose (Material 3). No new crate anywhere, no new Gradle dependency.

**Spec:** `docs/superpowers/specs/2026-12-28-plan-4-4-full-app-design.md` (sections "Colors", "Browsing (map) screen" to "Route selector", "4.4b: browsing and planning"), which completes §7.4 of `docs/superpowers/specs/2026-12-25-plan-4-android-design.md` (§4 anti-goals, §5 constraints and §8 targets apply), and `CLAUDE.md`. Mockups: `docs/design/plan-4-4/3-browsing.html` (option B), `4-search.html`, `5-place-and-routes.html`, `6-driving-arrival-options.html` (⚙ Route options). Carry-overs: `docs/superpowers/followups/plan-4-deferred.md` "For 4.4b".

**Branch:** `plan-4-4b-browsing-planning` off master. Commit per task; never push or merge without the owner saying so. The branch `fix-roundabout-icon` (dfb4da9) stays apart and unmerged until the owner says so: do not merge, rebase or cherry-pick it. Installing this plan's build on the phone puts the old roundabout icon back: tell the owner before Task 13.

## Global Constraints

- Every Rust and Kotlin source file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`.
- `brumie-core` stays `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, single-threaded, builds for `riscv32imafc-unknown-none-elf`. No new crate in any Rust crate, no new Gradle dependency.
- **Privacy:** never log, print, `toString`, persist or put in a `Bundle`/`rememberSaveable` a coordinate, GPS fix, search query, search hit, tapped place, route, From or To. Rust `Debug` of every new type holding a position, name or address prints `<hidden>`. Rust errors crossing the FFI carry no strings. Packer output is counts only.
- **Untrusted packs:** the Search section is untrusted input: `open` stays O(1), every field is checked when read, a bad one gives `None`, nothing panics or allocates in the reader. Fuzz targets cover every new read path.
- **Threads:** search, routing, `hit_test` and category queries never run on the UI or render thread. The UI thread never waits for the render lock: new `MapView` setters queue a request, `center` and `point_at` read a copy of the last frame's camera. Lock order stays `inner` then navigator. No allocation per frame that grows with the pack.
- **Text:** every UI string in `values/strings.xml` and `values-fr/strings.xml`. **No "·" separators anywhere**, the attribution included. The Search label stays on one line; distances never wrap (`maxLines = 1`, `softWrap = false`); long names end with "…".
- **Colors:** brand and navigation violet `#7C3AED` / `#9B6BFF`. Route types: Fastest `#E3B505`, Eco `#1FA463`, Shortest `#0FB5C9`, Simplest `#8C97A6`, always with icon and name; text on gold is `#2B2F36`, on the others white. Category discs: pharmacy `#2E8B57`, parking `#3D63C9`, fuel `#5B6472`, grocery `#7A6A9E`, bakery and restaurant `#9A7B4F`, other `#7D8590`. No orange, red or police blue in anything new.
- **Sizes** (mockup px × 1.5 = dp): panels as `DriveColors` today; sheet radius 30 dp top corners, padding 18 dp, grab handle 54 × 6 dp; Search bar radius 21 dp, `#F3F0FA` by day and `#262B33` by night; ↱ button 60 dp, radius 21 dp, violet; menu and recenter buttons 57 and 63 dp round; row disc 39 dp; place sheet buttons equal width, radius 18 dp, Directions `#F3F0FA` with violet text (night `#262B33` with `#9B6BFF`), Go violet with white text.
- Constants (builder's calls): BAN street for a place within `PLACE_STREET_NEAR_M = 50`, house number within `PLACE_HOUSE_NEAR_M = 15`; near-identical routes share `SAME_ROUTE_SHARE = 0.95`; at most `MAX_PINS = 100` category pins; tap slop 8 logical px; point zoom 16; fit zoom at most 17, padding 24 logical px.
- End of every task: `cargo test --workspace`, `cargo test -p brumie-ffi --features dev-key`, `cargo test -p brumie-ffi --features dev-key,sim-drive`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf`. Tasks touching `crates/ffi` or `android/` also: `free -g` (stop if under 4 GB available), `cd android && ./gradlew assembleDebug check`, `scripts/check-apk.sh android/app/build/outputs/apk/debug/app-debug.apk`, `cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings`.
- Reference images: regenerate with `BRUMIE_UPDATE_REFS=1 cargo test -p brumie-render-wgpu --test reference`, open every changed PNG (Read tool) and say in the task report what it shows; never regenerate without looking.
- Phone steps: wireless adb only (memory note `brumie-test-phone`): check that `org.brumie.app` has focus before every input, never send a power or sleep key. **From Task 8 on the browsing map shows the phone's real position:** switch location off, or revoke the permission, before any screenshot or screen recording.

## Review Focus

1. **An older pack (Search version 1) is still on the phone after the update:** the map, taps and routing work; the search screen says this pack's search can't be read, instead of showing no results. → Task 3 `version_1_is_unsupported`, Task 7 `old_search_section_is_reported`, Task 9 `noSearchShowsWhy`.
2. **From, To, tolls or options change while routes are still being computed, or the pack closes:** cards of the old request never appear among the new ones, nothing hangs. → Task 6 `newer_choices_stop_a_running_one`, Task 7 `close_ends_a_waiting_plan`, Task 11 `lateCardsOfAnOldPlanAreDropped`.
3. **A place with missing data:** unnamed, no street, no town, not in the search index, or an 80-character name: the row and the sheet read naturally, with no dangling comma and no empty line. → Task 9 `rowNeverHasADanglingComma`, `unnamedPlaceShowsItsCategory`; Task 7 `label_without_an_entry_still_gives_a_hit`.
4. **A tap or long-press on something that is not there:** above the horizon of a tilted map, on a label that is fading out, during a drive: nothing happens. → Task 4 `fading_label_is_not_hit`, Task 8 `point_above_the_horizon_is_none`, Task 10 `drivingIgnoresTapsAndLongPresses`.
5. **From and To at the same spot, or To on an island of roads:** a card of about 0 min whose trip arrives, or a reason in place of the cards; never an endless spinner. → Task 7 `plan_to_the_same_spot_arrives`, `plan_without_any_route_is_an_error`.

---

### Task 1: Four route types, near-identical routes merge

**Files:**
- Modify: `crates/core/src/routing/costing.rs`, `crates/core/src/routing/route.rs`, `crates/core/src/routing/search.rs` (tests), `crates/core/src/routing/mod.rs`, `crates/core/src/style.rs` (`route_color`), `crates/core/tests/routing_timing.rs`, `crates/viewer/src/routing_ui.rs`

**Interfaces:**
- Produces (`core::routing`):
  ```rust
  pub enum RouteType { Fastest, Eco, Shortest, Simplest }        // ALL: [RouteType; 4], this order
  pub const SAME_ROUTE_SHARE: f64 = 0.95;
  /// Adds `route` as a card of its own, or `t` to the first card it nearly repeats.
  pub fn add_choice(cards: &mut Vec<RouteCard>, t: RouteType, route: Route);
  /// Routes type by type in `RouteType::ALL` order, each handed to `on` as it is found; stops when `on`
  /// returns false. `Err` only when an end has no road near it.
  pub fn route_choices_with(src: &dyn RoutingSource, origin: LonLat, destination: LonLat, options: RouteOptions,
      scratch: &mut SearchScratch, on: &mut dyn FnMut(RouteType, Result<Route, RouteError>) -> bool) -> Result<(), RouteError>;
  ```
  `route_choices` keeps its signature, built on the two. Near-identical: the edges both routes drive cover at least `SAME_ROUTE_SHARE` of the longer route's length (edge lengths from `edge_shape_index` and `shape`) **and** `uses_tolls` is equal. The card keeps its first route.
- `Costing::new` takes tolls and highways from `RouteOptions` only. Tests that used `NoTolls` / `NoHighways` as a type use Fastest with the matching option instead; none is deleted unless it then repeats another.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn there_are_four_route_types()               // ALL == [Fastest, Eco, Shortest, Simplest]
  #[test] fn fastest_is_gold()                          // route_color(Fastest) == #E3B505; the four colors differ
  #[test] fn routes_sharing_95_percent_merge()          // two 20-edge routes differing in one 1/40-length detour: one card, types [Fastest, Eco], the Fastest route kept
  #[test] fn routes_sharing_90_percent_stay_apart()     // two cards
  #[test] fn a_toll_route_never_merges_with_a_free_one() // same but for a short toll link: two cards
  #[test] fn choices_stop_when_told()                   // `on` returns false at the first call: called once
  #[test] fn choices_with_gives_what_choices_gives()    // fixture graph: folding with add_choice equals route_choices
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core routing style` — Expected: FAIL.
- [ ] **Step 3: Implement**, and drop the two names and their text from the viewer (its `T` and `H` keys keep the two options).
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(routing): four route types, near-identical routes share a card`.

### Task 2: The packer finds each place's street and feature id

**Files:**
- Modify: `crates/packer/src/osm/places.rs`, `crates/packer/src/search.rs`
- Test: both files' test modules, `crates/packer/tests/search.rs`

**Interfaces:**
- Produces:
  ```rust
  /// The map tiles' id of an OSM object: `id * 10 + 1` for a node, `+ 2` for a way. None for a negative id.
  pub fn feature_id(kind: OsmKind, id: i64) -> Option<u64>;      // enum OsmKind { Node, Way }
  pub struct OsmPoi { pub name: Option<String>, pub category: u16, pub pos: LonLat, pub feature_id: Option<u64>, pub street: Option<String>, pub housenumber: Option<String> }
  pub struct OsmPlace { pub name: String, pub place: String, pub pos: LonLat, pub feature_id: Option<u64> }
  /// (search.rs, private) Street and number of a place.
  struct PlaceAddress { street: String, house: Option<(u16, u8)> }   // street "" when unknown
  fn place_address(poi: &OsmPoi, rows: &Locator, ban: &[BanRow]) -> PlaceAddress;
  ```
  The id rule was checked on the Puy-de-Dôme pack on 2026-12-30 (12 495 names equal, 55 different, around Clermont). Rule of `place_address`: `addr:street` when the object has one, with `addr:housenumber` when `parse_house` reads it; else the nearest **numbered** BAN row within 50 m gives the street (first letter capitalized as street entries are), and its number too within 15 m; else nothing. On the same data 83 % of places have such a row within 50 m, and 7 % of category objects carry `addr:street`.
- `Locator`'s grid keeps the BAN row's index, so one grid serves the commune and the address.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn feature_ids_follow_the_tiles()             // (Node, 12) → 121, (Way, 12) → 122, (Node, -1) → None
  #[test] fn poi_keeps_its_own_address()                // tags amenity=pharmacy, addr:street, addr:housenumber "18 bis" → street and "18 bis" kept
  #[test] fn osm_address_wins_over_ban()                // OSM "Rue Blatin" 18, a BAN row 5 m away on another street → "Rue Blatin", (18, 0)
  #[test] fn ban_street_within_50_m_without_number()    // row at 30 m → street, house None; at 60 m → ""
  #[test] fn ban_number_within_15_m()                   // row "18" "bis" at 10 m → (18, 1)
  #[test] fn lieu_dit_rows_give_no_street()             // numero 99999 at 5 m is skipped
  #[test] fn house_range_keeps_the_street_only()        // addr:housenumber "10-12" → street, house None
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-packer` — Expected: FAIL.
- [ ] **Step 3: Implement.** The section does not store the new data yet (Task 3).
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(packer): street, house number and feature id of places`.

### Task 3: Search format version 2

**Files:**
- Modify: `crates/core/src/search/format.rs`, `write.rs`, `query.rs` (tests), `mod.rs`; `crates/packer/src/search.rs`, `crates/packer/src/main.rs` and `crates/host/src/lib.rs` (attribution text); `crates/viewer/src/search_ui.rs`; `crates/ffi/src/search.rs` (compiles against the new fields; the new API is Task 7); `crates/core/fuzz/fuzz_targets/search.rs`, `crates/core/fuzz/seeds/search/`; `testdata/clermont.brumiepack`, `testdata/README.md`; tests in `crates/core/tests/search_clermont.rs`, `crates/packer/tests/`

**Interfaces:**
- Consumes: Task 2's `PlaceAddress`, `feature_id`.
- Produces: `VERSION = 2`, `ENTRY_SIZE = 36`. The record keeps its layout up to byte 28 except: byte 1 = house suffix code, bytes 20..24 = **detail** offset (was context); then `28 u32` street offset, `32 u16` house number (0 none), `34 u16` reserved. A detail or street offset of `u32::MAX` is an empty string. Header bytes 56..64 (reserved until now): `u32` features offset, `u32` feature count (at most `1 << 24`). Features table: `count × 12` bytes, `u64` feature id then `u32` entry id, ids strictly ascending; written last.
  ```rust
  pub struct Entry<'a> { pub kind: EntryKind, pub category: u16, pub commune: Option<u32>, pub pos: LonLat, pub name: &'a str, pub detail: &'a str, pub street: &'a str, pub house: Option<(u16, u8)> }
  impl<'a> SearchIndex<'a> { pub fn entry_of_feature(&self, feature_id: u64) -> Option<u32>; }  // binary search, O(log n)
  pub struct BuildEntry { /* context → */ pub detail: String, pub street: String, pub house: Option<(u16, u8)>, pub features: Vec<u64>, /* the rest unchanged */ }
  ```
  What the packer writes:

  | Entry | name | detail | street, house | features |
  |---|---|---|---|---|
  | commune | as today | département | none | its OSM town's id |
  | street | as today | first postcode | none | none |
  | locality | as today | empty | none | its own id |
  | place | name, **empty when unnamed** | empty | Task 2 | its own id and those of places merged into it |

  Two entries claiming one id: the first keeps it. Tokens are unchanged (no street token on places). `Entry`'s `Debug` stays usable in tests of public data. The attribution strings use ", " in place of " · " (`© OpenStreetMap contributors, © OpenMapTiles, Base Adresse Nationale`) in packer and `FALLBACK_ATTRIBUTION`.
  The viewer's rows build their line from the fields (French labels, joined with ", ").

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn entry_round_trips_the_new_fields()         // detail, street, (18, 1) back as written; empty ones read ""
  #[test] fn version_1_is_unsupported()                 // open → Err(UnsupportedVersion(1))
  #[test] fn bad_street_offset_or_suffix_gives_none()   // street offset past the pool → None; suffix 7 with a number → None
  #[test] fn entry_of_feature_finds_every_id()          // 1 000 ids, first, last, between and missing
  #[test] fn hostile_feature_table_never_panics()       // unsorted ids, entry id ≥ count, table past the section: None or Err
  #[test] fn merged_places_keep_every_feature_id()      // packer: two same-named stops 100 m apart: both ids → one entry
  #[test] fn unnamed_place_has_no_name()                // packer: unnamed parking: name "", still found by "parking"
  #[test] fn commune_carries_its_town_feature()         // packer
  #[test] fn no_middle_dot_in_the_section_or_attribution() // packer: strings of a built section, and the manifest's attribution
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core search && cargo test -p brumie-packer` — Expected: FAIL.
- [ ] **Step 3: Implement.** The fuzz target also calls `entry_of_feature` with ids from the input and asserts that a returned id is below `entry_count`.
- [ ] **Step 4: Rebuild the fixture** with the two commands of `testdata/README.md` "Search section" (BAN date 20261225); replace the seed in `fuzz/seeds/search/`; note date and sizes in the README.
- [ ] **Step 5: Fuzz** the `search` target for 60 s (command in `CLAUDE.md`) — Expected: no crash.
- [ ] **Step 6: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 7: Commit** — `feat(search): format 2 with street, number and feature ids`.

### Task 4: Label hit test and camera fit (core, renderer)

**Files:**
- Modify: `crates/core/src/labels/extract.rs` (place labels keep their feature id), `labels/place.rs`, `labels/place/tests.rs`, `labels/mod.rs`, `crates/core/src/view/mod.rs`, `crates/render-wgpu/src/lib.rs`, `crates/render-wgpu/src/label_tests.rs`

**Interfaces:**
- Produces:
  ```rust
  // core::labels
  pub struct LabelHit { pub key: u64, pub kind: LabelKind, pub world: WorldPoint }            // Debug hides world
  impl Placer { pub fn hit(&self, at: [f32; 2], slop_px: f32) -> Option<LabelHit>; }           // screen px, last placed frame
  // core::view
  impl Camera { pub fn pose_to_fit(&self, min: WorldPoint, max: WorldPoint, free: [f32; 4], padding_px: f64, max_zoom: f64) -> CameraPose; }
  // render-wgpu
  pub struct TappedLabel { pub kind: LabelKind, pub text: String, pub pos: WorldPoint, pub feature_id: Option<u64> }  // Debug hides text and pos
  impl MapRenderer { pub fn label_at(&self, at: [f32; 2], slop_px: f32) -> Option<TappedLabel>; }
  ```
  `hit` considers placed labels (not fading ones) of kinds City, Town, Village, Neighbourhood and Poi, by their box grown by the slop: place names first (drawn on top), then the nearest box center. Streets, road numbers and house numbers are never hit. No text is copied per frame: `Label` gains `kind` and `world` only, and `label_at` finds the text among the shown tiles' candidates by key, nearest to `world`. Label keys do not change (`label_key` uses the id for POIs only).
  `pose_to_fit`: north up, flat; the box fits in `free` (screen px) less `padding_px` logical px on each side, its center at the center of `free`; zoom at most `max_zoom`; a single point gives `max_zoom`; an empty or non-finite `free` counts as the whole screen.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn hit_finds_the_icon_and_its_name()          // on the disc, on the name's last letter, 6 px outside → hit; 20 px outside → None
  #[test] fn place_name_wins_over_an_icon_under_it()
  #[test] fn fading_label_is_not_hit()
  #[test] fn streets_and_house_numbers_are_not_hit()
  #[test] fn place_labels_carry_their_feature_id()      // extract: a town with id 71 → feature_id Some(71), same key as without
  #[test] fn fit_puts_both_corners_inside_the_free_part() // 1080 × 2340 at ratio 2.75, free [0, 600, 1080, 1500]: both corners inside less padding, box center at the free center ± 1 px
  #[test] fn fit_of_a_point_uses_the_zoom_cap()
  #[test] fn label_at_gives_text_and_id()               // render-wgpu label scene: at the fuel station → its feature id and text
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core labels view && cargo test -p brumie-render-wgpu label` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS, reference images unchanged.
- [ ] **Step 5: Commit** — `feat(labels): find the label under a tap, fit the camera to a box`.

### Task 5: Position, place pins and route tags in the overlay

**Files:**
- Modify: `crates/core/src/labels/layout.rs`, `crates/render-wgpu/src/overlay.rs`, `crates/render-wgpu/src/lib.rs`, `crates/render-wgpu/tests/reference.rs` and new PNGs, `crates/viewer/src/routing_ui.rs`

**Interfaces:**
- Produces (`render-wgpu`), all with `Debug` hiding positions:
  ```rust
  pub struct PositionDot { pub pos: WorldPoint, pub accuracy_m: f32, pub fresh: bool }
  pub struct PlacePin { pub pos: WorldPoint, pub color: Rgba }
  pub struct RouteTag { pub pos: WorldPoint, pub text: String, pub fill: Rgba, pub ink: Rgba }
  pub struct MapOverlay { /* lines, puck, pin, nav_color */ pub position: Option<PositionDot>, pub pins: Vec<PlacePin>, pub tags: Vec<RouteTag> }
  // core::labels
  pub fn layout_tag(atlas: &GlyphAtlas, paint: &TextPaint, text: &str, center: [f32; 2], scale: f32, fill: Rgba, ink: Rgba, out: &mut Vec<Sprite>) -> [f32; 4];
  ```
  Order from below: ground lines, labels, position, `pins` (first one on top), `pin`, `tags` (last one on top). Position (mockup): disc 24 px in `nav_color` (`#A9B0BB` when not `fresh`) with a 4.5 px white border, over a ground disc of the accuracy radius at 18 % opacity (at least 9 px beyond the border; none when the accuracy is not finite). `PlacePin`: the destination pin's shape at 0.75 of its size. Tag: the price pill's construction with the given fill, no border, 15 px ExtraBold-looking text (the atlas's Bold). Tags need an atlas; without one they are left out.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn position_is_grey_when_old()                // fill vertices carry #A9B0BB with fresh false, nav_color with fresh true
  #[test] fn accuracy_disc_has_its_radius_on_the_ground() // 50 m at zoom 16: radius in px within 2 % of 50 m projected
  #[test] fn position_with_nan_accuracy_has_no_disc()
  #[test] fn tag_is_a_pill_around_its_text()            // layout_tag "8 min": the returned box is centered on `center` and holds every glyph sprite
  #[test] fn overlay_debug_hides_everything_new()
  ```
  and reference images `browsing_position_day`, `browsing_position_night`, `category_pins`, `route_choices_day`, `route_choices_night` (three routes with tags, the gold one selected).
- [ ] **Step 2: Run** `cargo test -p brumie-render-wgpu` — Expected: FAIL.
- [ ] **Step 3: Implement**; the viewer's route choices get tags ("8 min").
- [ ] **Step 4: Generate the reference images** and look at each; existing ones must not change.
- [ ] **Step 5: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 6: Commit** — `feat(render): position, place pins and route time tags`.

### Task 6: Route choices arrive one by one (host)

**Files:**
- Create: `crates/host/src/plan.rs`
- Modify: `crates/host/src/routing.rs`, `crates/host/src/nav.rs`, `crates/host/src/lib.rs`, `crates/viewer/src/app.rs`, `crates/viewer/src/routing_ui.rs`

**Interfaces:**
- Consumes: `route_choices_with`, `add_choice` (Task 1), `RouteTag`, `OverlayLine`.
- Produces:
  ```rust
  // replaces JobResult::Choices
  JobResult::Choice { id: u64, route_type: RouteType, route: Route, search_ms: u32 }   // sent as soon as found
  JobResult::ChoicesDone { id: u64, error: Option<RouteError> }                          // the last one; error only when no type found a route
  impl RoutingWorkers { pub fn cancel_choices(&self, id: u64); }
  // plan.rs
  /// Lines and tags of route cards, ready to draw at any zoom.
  pub struct PlanView { /* per card: projected points, bounds, tag point, colors */ }
  impl PlanView {
      pub fn new(cards: &[RouteCard]) -> PlanView;
      pub fn bounds(&self) -> Option<(WorldPoint, WorldPoint)>;
      pub fn overlay(&self, selected: usize, tags: &[String], camera: &Camera) -> (Vec<OverlayLine>, Vec<RouteTag>);
  }
  ```
  A running `Choices` job looks after every type whether it was cancelled or a newer `Choices`/`Route` waits; it then stops and answers `Superseded`. A cancelled queued job answers `Superseded` too. The scratch still shrinks after the job (this closes the spec's "search scratch shrink" item, done for routing threads in 4.2; the test below pins it for choices).
  `overlay`: selected card last, 10 px with a 15 px casing (its color × 0.4); the others 7 px, no casing; all keep labels clear. Points closer than 1.5 screen px to the last kept one are left out and lines are clipped to the view as in `DriveView`, so panning over long routes stays cheap. A tag sits in the middle of the longest stretch its route shares with no other card, else in the middle of the route.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn choices_come_one_by_one()                  // fixture: a Choice is received while the job still runs (gate in the test's notify), ChoicesDone last with error None
  #[test] fn newer_choices_stop_a_running_one()         // id 1 held after its first Choice, id 2 submitted: Superseded{1}, no further Choice of id 1, id 2 complete
  #[test] fn cancelled_choices_answer_superseded()      // queued, and running
  #[test] fn choices_without_a_road_say_why()           // destination 5 km off the fixture: ChoicesDone{error: NoRoadNearDestination}
  #[test] fn scratch_shrinks_after_choices()            // scratch_label_capacities().0 <= SCRATCH_KEEP_LABELS
  #[test] fn tag_sits_where_the_route_is_alone()        // two routes sharing both ends: each tag lies on its own middle stretch
  #[test] fn plan_overlay_is_thinned_when_zoomed_out()  // 20 000 points over 200 px: under 400 points
  #[test] fn plan_debug_hides_positions()
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-host` — Expected: FAIL.
- [ ] **Step 3: Implement**; the viewer folds `Choice` results with `add_choice` and shows cards as they come.
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(host): route choices arrive one by one and can be cancelled`.

### Task 7: Category queries, places and route plans (core, ffi `Navigator`)

**Files:**
- Create: `crates/core/src/search/nearby.rs`, `crates/ffi/src/plan.rs`
- Modify: `crates/core/src/search/category.rs`, `mod.rs`, `crates/core/fuzz/fuzz_targets/search.rs`, `crates/ffi/src/search.rs`, `crates/ffi/src/nav.rs`, `crates/ffi/src/lib.rs`, and the Kotlin callers of `search` (compile only: `NavSession.kt`, `BareSearch.kt`, `NavSessionTest.kt`)

**Interfaces:**
- Produces (`core::search`):
  ```rust
  pub fn category_of_query(query: &str) -> Option<u16>;
  pub fn category_class(id: u16) -> PoiClass;      // pharmacy 8; grocery 14, 15; bakery 1; restaurant 2, 3; fuel 6; parking 29; else Other
  /// The nearest `max` (at most MAX_NEARBY = 100) places of a category, nearest first.
  pub fn nearest_in_category(index: &SearchIndex, category: u16, reference: LonLat, max: usize) -> Vec<u32>;
  ```
  `Category` gains `words_en: &'static [&'static str]`, used by `category_of_query` only: the index and the ranking do not change *(plan writer's call, so that an English phone finds "All pharmacies nearby" by typing "pharmacy")*. Rule: every query word but stop words must be a French or English word of the category, the last one as a prefix of at least 3 letters; an exact match beats prefix matches; more than one category left gives `None`. `nearest_in_category` walks the postings of the category's first French word, keeps only entries of that category (names share the words), decodes at most `MAX_POSTINGS_SCANNED`, and keeps a heap of `max`.
- Produces (UniFFI):
  ```rust
  #[derive(uniffi::Enum)] pub enum HitKind { Town, Street, Address, Area, Place, Point }
  #[derive(uniffi::Enum)] pub enum PlaceIcon { Pharmacy, Grocery, Bakery, Restaurant, Fuel, Parking, Other }
  #[derive(uniffi::Record)] pub struct SearchHit { pub kind: HitKind, pub category: u16 /* 0 none */, pub icon: PlaceIcon, pub name: String, pub house: String, pub street: String, pub town: String, pub detail: String, pub place: GeoPoint, pub distance_m: f64 }
  #[derive(uniffi::Record)] pub struct SearchAnswer { pub hits: Vec<SearchHit>, pub category: Option<u16> }
  #[derive(uniffi::Record)] pub struct MapLabel { pub town: bool, pub area: bool, pub icon: PlaceIcon, pub text: String, pub place: GeoPoint, pub feature_id: Option<u64> }
  #[derive(uniffi::Enum)] pub enum RouteKind { Fastest, Eco, Shortest, Simplest }
  #[derive(uniffi::Record)] pub struct TripOptions { pub tolls_allowed: bool, pub highways_allowed: bool }
  #[derive(uniffi::Record)] pub struct RouteCardInfo { pub kinds: Vec<RouteKind>, pub length_m: f64, pub duration_s: f64, pub uses_tolls: bool, pub fuel_saved_l: f64 /* against the Fastest card, 0 if none */ }
  #[derive(uniffi::Record)] pub struct PlanState { pub version: u32, pub done: bool, pub cards: Vec<RouteCardInfo> }
  #[derive(uniffi::Object)] pub struct RoutePlan;
  impl RoutePlan {
      pub fn wait_change(&self, seen: u32) -> Result<PlanState, NavError>;  // blocks until version != seen; Err: no route at all, Superseded, Closed
      pub fn route(&self, card: u32) -> Option<Arc<PlannedRoute>>;           // the card's first type and the plan's options
      pub fn cancel(&self);                                                 // also on drop; ends a waiting wait_change with Superseded
  }
  impl Navigator {
      pub fn has_search(&self) -> bool;                                     // false: no Search section, or one this version can't read
      pub fn search(&self, query: String, near: GeoPoint, max: u32) -> SearchAnswer;
      pub fn places_in_category(&self, category: u16, near: GeoPoint, max: u32) -> Vec<SearchHit>;
      pub fn describe(&self, label: MapLabel, near: GeoPoint) -> SearchHit;  // the search entry with this feature id, else a hit made from the label
      pub fn point(&self, at: GeoPoint, near: GeoPoint) -> SearchHit;        // kind Point, no name
      pub fn options(&self) -> TripOptions;  pub fn set_options(&self, o: TripOptions);   // for the next plans; a running trip is untouched
      pub fn plan_routes(&self, from: Option<GeoPoint>, to: GeoPoint) -> Result<Arc<RoutePlan>, NavError>;   // returns at once; a newer plan supersedes the last
  }
  pub(crate) struct Position { pub pos: LonLat, pub accuracy_m: f32, pub fresh: bool }
  impl Navigator { pub(crate) fn position(&self) -> Option<Position>; }      // the latest fix; fresh as `STALE_FIX_S`
  ```
  `plan_fastest` uses both options *(plan writer's call: "Avoid highways" would surprise if Go ignored it)*. A house number the street does not have gives the street itself (kind `Street`, no number), not a made-up address. `TripSnapshot` gains `toll_failures: u32` (+1 when a toll switch found no route and went back). `start_trip` with a route of another pack answers `Closed` (its text already says the pack was closed). `Navigator` keeps a `Weak<RoutePlan>`; a plan holds no lock while waiting; order: navigator lock, then the plan's.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  // core
  #[test] fn category_of_query_cases()                  // "pharm", "pharmacie", "pharmacy" → 8; "station service" → 6; "parc" → 42 (exact beats "parking"); "ph" → None; "pharmacie de la gare" → None; "rue" → None
  #[test] fn every_category_has_english_words()         // normal form, one token each, no word shared by two categories
  #[test] fn nearest_in_category_is_sorted_and_capped() // 300 pharmacies: 100, ascending distance, all category 8
  // ffi (Clermont fixture)
  #[test] fn hit_has_its_fields()                       // "12 rue blatin" → Address, house "12", street and town set; a pharmacy → Place, icon Pharmacy, town "Clermont-Ferrand"
  #[test] fn missing_house_number_gives_the_street()    // "9999 rue blatin" → kind Street, house ""
  #[test] fn describe_finds_the_entry_by_feature()      // a place's own feature id → same name, category and street as its search hit
  #[test] fn label_without_an_entry_still_gives_a_hit() // unknown id → Place, category 0, the label's text and icon
  #[test] fn old_search_section_is_reported()           // pack with a version 1 section: has_search false, search empty, map and routing fine
  #[test] fn plan_fills_up()                            // wait_change from 0: versions rise, done, 1 to 4 cards, first kind Fastest
  #[test] fn plan_respects_options()                    // highways off: no card's route uses a motorway; tolls off: none uses tolls
  #[test] fn plan_to_the_same_spot_arrives()            // from == to: a card under 1 min; start_trip and one fix there → Arrived
  #[test] fn plan_without_any_route_is_an_error()       // wait_change → Err(NoRoadNearDestination) for a point off the roads
  #[test] fn newer_plan_supersedes_the_last()           // the old wait_change → Err(Superseded)
  #[test] fn close_ends_a_waiting_plan()                // urgent gate closed: Err(Closed) within 10 s
  #[test] fn start_after_moving_reroutes()              // planned from A, first fixes 300 m away: generation rises
  #[test] fn failed_toll_switch_is_counted()
  #[test] fn new_records_hide_their_debug()             // SearchHit, SearchAnswer, MapLabel, RoutePlan
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core search && cargo test -p brumie-ffi --features dev-key` — Expected: FAIL.
- [ ] **Step 3: Implement**; the fuzz target also calls `nearest_in_category` for ids 0, 1, 45 and `u16::MAX`.
- [ ] **Step 4: Fuzz** the `search` target for 60 s — Expected: no crash.
- [ ] **Step 5: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 6: Commit** — `feat(ffi): structured search hits, categories and route plans`.

### Task 8: The map while browsing (ffi `MapView`)

**Files:**
- Create: `crates/ffi/src/browse.rs`
- Modify: `crates/ffi/src/map.rs`, `crates/ffi/src/lib.rs`

**Interfaces:**
- Consumes: `PlanView` (Task 6), `Navigator::position`, `RoutePlan`, `MapLabel` (Task 7), `label_at`, `pose_to_fit` (Task 4), the overlay types (Task 5).
- Produces (UniFFI):
  ```rust
  #[derive(uniffi::Record)] pub struct MapPin { pub place: GeoPoint, pub icon: PlaceIcon }
  #[derive(uniffi::Enum)] pub enum MapHit { Pin { index: u32 }, Label { label: MapLabel } }
  impl MapView {
      pub fn show_point(&self, at: Option<GeoPoint>);                    // the violet pin
      pub fn show_pins(&self, pins: Vec<MapPin>);                        // the first MAX_PINS, first on top; empty clears
      pub fn show_plan(&self, plan: Option<Arc<RoutePlan>>, selected: u32, tags: Vec<String>);  // one tag per card
      pub fn go_to(&self, at: GeoPoint, free: ScreenRect);               // at least zoom 16, centered in `free`
      pub fn fit(&self, points: Vec<GeoPoint>, free: ScreenRect);
      pub fn fit_plan(&self, free: ScreenRect);                          // all routes of the shown plan
      pub fn point_at(&self, x: f32, y: f32) -> Option<GeoPoint>;        // None above the horizon or before the first frame
      pub fn hit_test(&self, x: f32, y: f32) -> Option<MapHit>;          // takes the render lock: never on the UI thread
  }
  ```
  All but `hit_test` queue into one `Mutex<BrowseRequest>` (last call of a kind wins) or read the last frame's camera, and never take the render lock; `center` now does the same (carry-over). Camera moves ease over 0.6 s, or jump when the target is more than 3 screen widths away; a gesture stops them. `recenter` without a trip eases to the latest position (zoom at least 15, north up, flat) and does nothing without one. The browsing overlay (position, pins, pin, plan) is drawn only without a trip, day or night colors; a trip hides it and its end brings it back. A frame is drawn when the overlay differs from the last one, or not at all: a fix that moves the position by under 1 logical px draws nothing. Hit order: pins (first one first), then labels.

- [ ] **Step 1: Write the failing tests** (`step_for_test`, no surface):
  ```rust
  #[test] fn setters_never_wait_for_a_frame()           // each setter, center, point_at return while another thread holds `inner`
  #[test] fn go_to_centers_the_point_in_the_free_part() // after 1 s of frames the point is at the free rect's center ± 2 px, zoom ≥ 16
  #[test] fn far_go_to_jumps()                          // 100 km away: there after one frame
  #[test] fn recenter_without_a_trip_goes_to_the_position()
  #[test] fn gesture_stops_a_camera_move()
  #[test] fn trip_hides_the_browsing_overlay_and_gives_it_back()
  #[test] fn still_position_draws_no_frame()            // same fix again: no change; 20 m further: a change
  #[test] fn hit_test_finds_the_top_pin()               // two pins 5 px apart: index 0
  #[test] fn point_above_the_horizon_is_none()          // pitch 60, y = 0
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-ffi --features dev-key map browse` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(ffi): position, pins, routes and taps on the browsing map`.

### Task 9: Texts, icons and session calls in Kotlin

**Files:**
- Create (under `android/app/src/main/kotlin/org/brumie/app/`): `place/PlaceText.kt`, `place/CategoryNames.kt`, `place/PlaceIcons.kt`, `route/RouteText.kt`; drawables `ic_poi_*.xml` (from `crates/packer/icons/*.svg`, CC0) and `ic_route_*.xml` (lightning, leaf, double arrow, straight arrow); tests `place/PlaceTextTest.kt`, `route/RouteTextTest.kt`
- Modify: `nav/NavSession.kt` and its test, `strings.xml` FR and EN, `nav/TurnTextTest.kt` (`noMiddleDot`)

**Interfaces:**
- Produces:
  ```kotlin
  fun hitTitle(hit: SearchHit): TextLine      // name; "12 Rue Blatin"; unnamed → category; Point → "Point on the map" / "Point sur la carte"
  fun hitRowLine(hit: SearchHit): TextLine?   // "Pharmacy, Rue Blatin"; without street "Pharmacy, Riom"; "Address, Riom"; "Street, Riom"; "Town, Puy-de-Dôme"; "Area, Riom"
  fun hitAddress(hit: SearchHit): String?     // sheet: "18 Rue Blatin, Clermont-Ferrand"; address and street: "63200 Riom"
  @StringRes fun categoryName(id: UShort): Int?;  @StringRes fun categoryAll(id: UShort): Int?   // "Pharmacy" / "All pharmacies nearby"
  data class IconStyle(@DrawableRes val icon: Int?, val color: Color);  fun PlaceIcon.style(): IconStyle
  data class RouteStyle(@StringRes val name: Int, @DrawableRes val icon: Int, val color: Color, val ink: Color);  fun RouteKind.style(): RouteStyle
  fun cardNote(card: RouteCardInfo): List<TextLine>   // kinds, "tolls" if any, "0.2 L saved" from 0.1 L up; joined with ", "
  // NavSession, all suspending on `background`:
  suspend fun search(query: String, center: GeoPoint): SearchAnswer;  suspend fun category(id: UShort, center: GeoPoint): List<SearchHit>
  suspend fun describe(label: MapLabel, center: GeoPoint): SearchHit?;  suspend fun point(at: GeoPoint, center: GeoPoint): SearchHit?
  fun options(): TripOptions;  fun setOptions(o: TripOptions);  val hasSearch: Boolean
  suspend fun plan(from: GeoPoint?, to: GeoPoint, onState: (PlanState, RoutePlan) -> Unit): Int?   // runs until done or cancelled; the reason's string, null when done
  suspend fun start(plan: RoutePlan, card: UInt, simulated: Boolean): Int?
  ```
  Strings: `category_1..45` and `category_all_1..45` in both languages (French singular = core's labels). `turn_sharp_*` in French becomes "Tournez franchement à gauche/droite" (carry-over). The English "21th" is left as it is: no roundabout has 21 exits; say so in the follow-ups.

- [ ] **Step 1: Write the failing JVM tests:**
  ```kotlin
  @Test fun rowLines()                         // each example above, EN and FR resource ids and args
  @Test fun rowNeverHasADanglingComma()        // every HitKind with street, town and detail each empty or set: no ", ," and no leading or trailing comma, null when nothing is known
  @Test fun unnamedPlaceShowsItsCategory()     // name "" category 29 → "Parking"; category 0 → "Place"
  @Test fun everyCategoryHasItsNames()         // 1..45 non-null, 46 and 0 null; both strings files hold all 90
  @Test fun cardNotes()                        // [Fastest, Eco] with tolls → "Fastest, Eco, tolls"; saved 0.04 → no fuel text
  @Test fun planCancelsWhenItsJobIsCancelled() // RoutePlan.cancel and close called once
  @Test fun noSearchShowsWhy()                 // hasSearch false → the message id search_no_index
  @Test fun noMiddleDotEscapedEither()         // also "\u00B7", "&#183;", "&#xB7;" in both strings files
  ```
- [ ] **Step 2: Run** `cd android && ./gradlew testDebugUnitTest` — Expected: FAIL.
- [ ] **Step 3: Implement.** A Rust test beside `CATEGORIES` pins the count at 45, with a comment naming `CategoryNames.kt`.
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(android): place, category and route texts in French and English`.

### Task 10: Browsing screen, search, place sheet, map taps

**Files:**
- Create: `ui/BrowsingScreen.kt`, `ui/MenuPanel.kt`, `search/SearchScreen.kt`, `place/PlaceSheet.kt`, `nav/GoAction.kt`, `map/TapPolicy.kt`, tests `map/TapPolicyTest.kt`
- Modify: `ui/BrumieApp.kt`, `ui/Screen.kt` and `ScreenTest.kt`, `map/MapScreen.kt`, `map/MapGestures.kt`, `map/RenderThread.kt` (fix the `IDLE_HOLD_MS` comment: after the last motion), `androidTest/.../DriveFlowTest.kt`
- Delete: `search/BareSearch.kt`, `SearchTextTest.kt`

**Interfaces:**
- Produces: `Screen` = `Browsing`, `Searching(search, target)`, `Place(hit, back)`, `Category(id, hits, back)`, `Driving` (Task 11 adds two); `rememberGoAction(session, gps, …)`: the permission, location-off and waiting-for-GPS flow of today's `PlaceSheet`, shared by Go and Start; `TapPolicy` (pure): turns downs, ups and time into `Tap`, `DoubleTap`, `LongPress`.
- Behaviour:
  - **Browsing:** bottom sheet with grab handle, Search bar and ↱ (opens the route selector, Task 11; until then not shown); dragging the sheet up or tapping the bar opens the search. Menu button top left: Map pack (status chip and "Change map pack") and, in debug builds, the simulated drive switch. Day/night and About come with 4.4c and are not shown yet. Recenter button bottom right above the sheet; without the permission it asks for it. Attribution above the sheet. The map redraws on each fix (`pollFrame`) and every 5 s, so an old position turns grey.
  - **Search:** results on every keystroke, top of the list again on a new query, cursor at the end after Back (both carry-overs). Row: icon disc, title, row line, distance. The category row stands fourth, as in the mockup (or last with fewer hits), with "Shows them on the map" under it. Without a readable index: `search_no_index`, "This map pack has no search this version can read. Load a newer pack."
  - **Category:** pins in the category's color, the camera fits the 10 nearest and the position (or the reference), a bar at the bottom with the category's name, the count and ✕; tapping a pin opens its place sheet, Back returns to the pins.
  - **Place sheet:** title, category in its color, address, distance; **Directions** left (disabled until Task 11 gives it the route selector), **Go** right, equal width. The map shows the pin and brings the place into the free part. A tap elsewhere on the map, or Back, closes it.
  - **Map taps** (Browsing, Category, Place; never while driving): a single tap acts once the double-tap time is over (`hitTest` on `Dispatchers.Default`, then `describe`); nothing there: nothing happens. Long-press (no move past the slop, one finger): haptic tick, pin, "Point on the map" with distance, Directions and Go.
  - Everything over the map uses `coversMap`; at most 14 areas.

- [ ] **Step 1: Write the failing tests:**
  ```kotlin
  @Test fun singleTapWaitsForTheDoubleTapTime()     // TapPolicy: Tap only after the timeout; a second tap in time → DoubleTap and no Tap
  @Test fun longPressNeedsAStillFinger()            // a move past the slop or a second finger → none; fires once
  @Test fun drivingIgnoresTapsAndLongPresses()
  @Test fun backLeadsWhereItCameFrom()              // Place from search → Searching; from the map → Browsing; from Category → Category
  ```
  and instrumented `BrowseFlowTest`: "pharmacie" → the category row → pins bar with a count → Back; first row → sheet with `directions` and `go` of equal width (± 1 px); Back twice → the Search bar. `DriveFlowTest` opens `menu` before `sim_switch`.
- [ ] **Step 2: Run** `./gradlew testDebugUnitTest` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks, then `./gradlew connectedDebugAndroidTest` (it uninstalls the app; ask the owner for a time when the phone can be left alone) — Expected: PASS. If the phone is not reachable, say so in the report and run it in Task 13 at the latest.
- [ ] **Step 5: Commit** — `feat(android): browsing sheet, search, place sheet and map taps`.

### Task 11: Route selector

**Files:**
- Create: `route/RoutePlanner.kt` (state, no Compose UI), `route/RouteScreen.kt`, `route/RouteCards.kt`, `route/RouteOptionsPanel.kt`, `docs/design/plan-4-4/7-toll-icon.html`, tests `route/RoutePlannerTest.kt`, `androidTest/.../RouteFlowTest.kt`
- Modify: `ui/Screen.kt`, `ui/BrumieApp.kt`, `ui/BrowsingScreen.kt` (↱), `place/PlaceSheet.kt` (Directions), `drive/TollSwitch.kt`

**Interfaces:**
- Produces:
  ```kotlin
  sealed interface RouteEnd { data object MyLocation : RouteEnd; class Picked(val hit: SearchHit) : RouteEnd }
  class RoutePlanner(session, scope, position: () -> GeoPoint?, simulateFrom: () -> GeoPoint?) {
      var from: RouteEnd?; var to: RouteEnd?; val cards: List<RouteCardInfo>; val selected: Int; val computing: Boolean; @StringRes val message: Int?
      fun swap(); fun setEnd(field: Field, end: RouteEnd); fun setOptions(o: TripOptions); fun select(card: Int)
      @StringRes val startBlocker: Int?   // null: Start is enabled
  }
  ```
  `Screen` gains `Routes(planner)` and `PickPoint(planner, field)`.
- Behaviour:
  - From / To on top with ⇅. From starts as "My location" with the permission, else empty (hint "Choose a start"). ↱ opens with To empty, Directions with To set. Tapping a field opens the search for it, with two rows first: "My location" (when permitted) and "Choose on the map" (→ `PickPoint`: a line "Long-press the map to choose the point", Back cancels). A long-press in the selector itself fills the empty field, else To.
  - One row: ⚙, toll switch (icon), fixed "Car" chip. No highway switch. ⚙ panel: "Avoid highways" switch; "Avoid dirt roads" and "Top speed" greyed with "Coming later"; "Tolls stay on the main switch. Options apply to every route." A dot on ⚙ while an option is on.
  - A new end or option cancels the plan and starts another; cards show as they arrive, sorted as they come, the first selected until the user picks. The camera fits the routes at the first card and again when all are there, unless the user moved the map meanwhile. Tags: `formatDuration`.
  - Card: type icon disc, time (bold), distance, then the note; the selected one also "arrive 18:42". A failed plan shows its reason in place of the cards; with tolls or highways avoided and no route: "No route with these options."
  - Start is enabled when From is "My location" and a card is there. Else it is disabled, with one line: "Start needs your location as the departure." It uses `rememberGoAction`; with the simulated drive on, "My location" is the map's center when the selector was opened.
  - Toll switch icon: draw three candidates (toll gate with a coin, a barrier, a booth) in `7-toll-icon.html` at 60 dp, both states, day and night; use A; **ask the owner to pick** at the end of the task without blocking on it. The same icon goes on the driving screen.
  - The + for stops is not shown (Plan 4.5).

- [ ] **Step 1: Write the failing JVM tests** (fake session):
  ```kotlin
  @Test fun swapExchangesTheEnds()                       // and plans again
  @Test fun lateCardsOfAnOldPlanAreDropped()             // setOptions while computing; the old plan's state arrives → cards stay those of the new plan
  @Test fun startNeedsMyLocation()                       // From picked → startBlocker set although cards are there; null when swapped back
  @Test fun noPlanWithoutBothEnds()
  @Test fun selectionSurvivesNewCards()                  // select(1), a third card arrives → still 1
  @Test fun withoutPermissionFromIsEmpty()
  @Test fun failedPlanShowsItsReason()                   // and computing false
  ```
  and instrumented `RouteFlowTest` (simulated drive): search → Directions → a card within 5 s → toll switch → cards again → Start → a distance on the turn card; End → Search bar.
- [ ] **Step 2: Run** `./gradlew testDebugUnitTest` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks and the instrumented tests (as Task 10) — Expected: PASS.
- [ ] **Step 5: Commit** — `feat(android): route selector with options and time tags`.

### Task 12: Carry-overs of 4.4a

**Files:**
- Modify: `crates/host/src/drive.rs`, `crates/host/src/sim.rs`, `crates/ffi/src/sim.rs`, `crates/ffi/src/nav.rs`, `crates/ffi/src/map.rs`, `crates/viewer/src/drive_ui.rs`, `drive/DrivingScreen.kt`, `drive/DriveModel.kt`, strings, `docs/superpowers/followups/plan-4-deferred.md`

**Interfaces:**
- Produces: `DriveView` keeps the distance to the maneuver it last gave the follow camera while it holds the puck (a held standstill fix no longer moves the zoom); `SimCar::can_move(&self, state: &NavState) -> bool`, the one rule for "still moves", used by ffi and viewer; the driving screen shows "No route without tolls." or "No route with tolls." for 4 s when `tollFailures` rises.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn jitter_at_a_light_leaves_the_zoom_alone()   // 55 m before a turn, ±5 m jitter along the route, 60 fixes: follow input's distance constant, `settling` false within 1 s of each fix
  #[test] fn creeping_car_still_updates_the_distance()   // 12 m further at 0.4 m/s: the distance follows
  ```
  and the listed test gaps: ffi (roundabout with exit 0, ready switch `Some(0)`, the then turn, the overlay reaching the renderer, a second trip, dropping the `Navigator` without `shutdown()` while the simulator runs, a bound on the two simulator loops, `still_car` from the zoom of a real stop), host (`clip_by` with an empty route, one point, no margin; correct the doc of `segment_touches` on NaN), Kotlin `tollFailureShowsOnce`.
- [ ] **Step 2: Run** the three crates' tests — Expected: the two new behaviours FAIL; gap tests may pass at once (say which).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all end-of-task checks — Expected: PASS. Mark the fixed items in the follow-ups.
- [ ] **Step 5: Commit** — `fix: no zoom from GPS jitter at a stop, a failed toll switch says so`.

### Task 13: Packs, phone check and measurements

**Files:**
- Modify: `docs/superpowers/followups/plan-4-deferred.md` (new section "Plan 4.4b"), `docs/design/README.md` (toll icon, position dot, route line widths), `README.md` (features, screenshots), `.superpowers/RESUME.md`

- [ ] **Step 1: Rebuild the pack's search** (tiles stay lifted, no Planetiler run):
  ```sh
  cargo run -p brumie-packer --release -- search --pbf data/auvergne-latest.osm.pbf --bounds=2.38,45.28,3.99,46.26 --ban data/ban/adresses-*.csv.gz --out data/tmp/puy-de-dome.search
  cargo run -p brumie-packer --release -- add-search --pack data/puy-de-dome.lifted.brumiepack --search data/tmp/puy-de-dome.search --ban-date 20261225 --key keys/dev.secret --key-id 0 --out data/puy-de-dome.4-4b.brumiepack
  ```
  Keep the old pack. Note the section size and the share of places with a street (add the count to `SearchStats`), and check 10 places by hand in the viewer.
- [ ] **Step 2: Before touching the phone,** ask the owner for a time when it can be left alone, and tell them this build has the old roundabout icon. Install; first open the old pack still on the phone (Review Focus 1), then push and load the new one.
- [ ] **Step 3: Check over adb** (location off for every screenshot): browsing by day and night, menu, search in both languages (streets on the second line, no "·", a long name, distances on one line), category pins, taps on an icon, a town name and an empty spot, double-tap still zooms, long-press, place sheet, selector (swap, options, tolls, a From that is not "My location", fit, tags readable, night), Start with the simulated drive, wrong turn, End; landscape and large font for every new screen. With location on and no screenshot: the position dot, recenter, and Go.
- [ ] **Step 4: Measure:** frame times (SurfaceFlinger, as in "Plan 4.4a") while panning with 100 pins and with 4 long routes shown: p95 at most 8.3 ms; first card and all cards for a town trip (under 0.5 s) and for the longest Puy-de-Dôme route (first under 1 s, all within about 3 s); time per keystroke; idle with the selector open (no new frames over 3 s); PSS while planning and driving against 4.4a's 261 MB.
- [ ] **Step 5: Privacy:** `adb logcat -d` for the app's process after all of the above: no coordinate, query, place name or address.
- [ ] **Step 6: Write** results, rulings, open bugs and carry-overs into "Plan 4.4b"; update `.superpowers/RESUME.md`.
- [ ] **Step 7: Commit** — `docs: Plan 4.4b phone check`. Then the final whole-branch review and the merge decision with the owner.
