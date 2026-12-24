# Plan 2: Routing — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build routing tiles from OSM into the signed pack and compute the six v0.1 car route types offline, with turn instructions, lanes and speed limits, shown as coloured route cards in the desktop viewer with a working toll toggle.

**Architecture:** `brumie-core` gets a `routing` module: the routing tile format (writer behind `write`, zero-copy validating reader), a tile source over the pack's `Routing` section, snapping, costing per route type, an edge-based A* with Valhalla-style hierarchy limits, and route assembly (shape, totals, maneuvers). `brumie-packer` reads an OSM PBF, builds the three-level graph and writes the section. `brumie-render-wgpu` draws route lines on top of the map; `brumie-viewer` picks start and end with the mouse and lists the route cards.

**Tech Stack:** Rust 2024 workspace (as Plan 1). Core: no new crates. Packer: `osmpbf` (MIT OR Apache-2.0) for PBF reading. Renderer: `lyon` stroke for route lines (already a dependency).

**Spec:** `docs/superpowers/specs/2026-12-19-v0.1-build-design.md` (§5 routing tiles, §6, §11), route colours in `docs/design/README.md`, and `CLAUDE.md`. Plan 2 of 5 (map on screen → **routing** → search → Android app → hazards). Plan 1 deferred items live in `docs/superpowers/followups/plan-1-deferred.md`; do not fix them here unless a task names one.

**Out of scope (later plans):** official closures avoided by routing (Plan 5, with the hazard feed); navigation session, off-route detection and simulated drives (Plan 4); layering a base pack and région packs as one routing source (pack layout plan). The APIs here leave room for each: `RouteRequest` takes any origin, and `RoutingSource` can be implemented over several packs.

## Global Constraints

- Every source file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`; every new `Cargo.toml` has `license.workspace = true`.
- `brumie-core` stays `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, and builds for `riscv32imafc-unknown-none-elf`. Core dependencies stay `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2`; no new core crate.
- Every dependency licence is GPLv3-compatible (MIT, Apache-2.0, BSD, MPL-2.0, Zlib, LGPL-3.0, GPL-3.0).
- Never log or print coordinates (lon/lat, snapped points, route shapes), even in debug output or test failure messages built from real data. Packer and viewer may print counts and durations only.
- Routing tiles are untrusted input: no panics, hard limits on every count and length, every index bounds-checked; a fuzz target for the tile reader (spec §11).
- Memory bounded in the routing loop: search labels capped (`MAX_LABELS = 1 << 20`), tile view cache fixed at `ROUTING_TILE_CACHE = 64` entries.
- Route types and colours, exact (from `docs/design/README.md`): Fastest `#8B5CF6`, Eco `#1FA463`, Shortest `#0FB5C9`, No tolls `#E3B505`, No highways `#E84393`, Simplest `#8C97A6`. Truck-safe is not in v0.1. Navigation blue `#2F6BFF`, hazard orange `#FF7A2F`, police blue `#3346C9` and closure red `#E5332A` are never route-type colours.
- With tolls off, route cards that use tolls are hidden and a line says why (design README); "No tolls" never uses a toll edge.
- France drives on the right: left turns cost more than right turns.
- OSM attribution stays visible on every map screen, including while routes are shown.

## Review Focus

1. **Start or end mid-edge on a one-way street, or both on the same edge with the end behind the start**: expect a correct route around the block, never a zero-length or wrong-way route. → Task 4.
2. **A point far from any road, or on a fragment cut off from the main network** (private car park, bbox edge): expect a clear "no road near start/end" error; the packer drops small components so snapping doesn't land on them. → Tasks 2 and 6.
3. **Corrupt or truncated routing tiles** (index past the end, edge pointing to a tile missing from the pack, bad counts): expect an error or the edge skipped, never a panic. → Tasks 1 and 4.
4. **Turn restrictions and U-turns** (`no_left_turn`, `only_straight_on`, no U-turn in the middle of a street): expect routes to obey them. → Tasks 4 and 6.
5. **Hierarchy limits find nothing** (an end more than 5 km from any higher-level road): expect one retry without limits inside the label cap, then `SearchLimit`, never a hang. → Task 4.

---

### Task 1: Routing tile format

**Files:**
- Create: `crates/core/src/routing/mod.rs`, `crates/core/src/routing/tile.rs`, `crates/core/src/routing/write.rs` (feature `write`)
- Create: `crates/core/fuzz/fuzz_targets/routing_tile.rs`, seeds under `crates/core/fuzz/seeds/routing_tile/`
- Modify: `crates/core/src/lib.rs` (`pub mod routing;`), `crates/core/fuzz/Cargo.toml` (new bin)

**Interfaces:**
- Produces:
  - `pub struct GraphId { pub level: u8, pub tile: u32, pub index: u32 }` (`Copy, Eq, Ord, Hash, Debug`), with `to_u64`/`from_u64` (bits 0..3 level, 3..25 tile, 25..64 index).
  - `pub const LEVEL_TILE_DEG: [f64; 3] = [4.0, 1.0, 0.25];` (0 highway, 1 arterial, 2 local); `pub fn tile_for(level: u8, p: LonLat) -> u32` (row-major over lon −180..180, lat −90..90; `row * cols + col`).
  - `pub enum RoadClass { Motorway, Trunk, Primary, Secondary, Tertiary, Unclassified, Residential, LivingStreet, Service }` with `pub fn level(self) -> u8` (Motorway/Trunk/Primary → 0, Secondary/Tertiary → 1, rest → 2).
  - `pub struct NodeRec { pub pos: LonLat, pub traffic_signals: bool, ... }`, `pub struct EdgeRec { pub end: GraphId, pub opposing: Option<u8>, pub length_m: f32, pub speed_kmh: u8, pub speed_limit_kmh: u8 /*0 = unknown*/, pub class: RoadClass, pub link: bool, pub toll: bool, pub roundabout: bool, pub restrictions: u64 }` where bit `i` forbids taking the end node's `i`-th outgoing edge, counted across all its level copies in ascending level order (a restriction can lead onto another level), `pub struct EdgeInfo<'a> { pub name: &'a str, pub road_ref: &'a str, shape, lanes }` with `pub fn shape(&self) -> impl Iterator<Item = LonLat>` (in the edge's direction) and `pub fn lanes(&self) -> impl Iterator<Item = u16>` (lane direction bits, `LaneDir` constants: `LEFT, SLIGHT_LEFT, SHARP_LEFT, THROUGH, RIGHT, SLIGHT_RIGHT, SHARP_RIGHT, REVERSE, MERGE_LEFT, MERGE_RIGHT`).
  - `pub struct TileView<'a>` with `pub fn parse(bytes: &'a [u8]) -> Result<Self, TileError>`, `node(i) -> Option<NodeRec>`, `node_edges(i) -> Option<Range<u32>>`, `edge(i) -> Option<EdgeRec>`, `edge_info(i) -> Option<EdgeInfo<'a>>`, `transitions(i) -> impl Iterator<Item = GraphId>`, `node_count()`, `edge_count()`.
  - `pub struct RoutingSection<'a>` with `pub fn open(bytes: &'a [u8]) -> Result<Self, TileError>` and `pub fn tile(&self, level: u8, tile: u32) -> Option<&'a [u8]>` (binary search of a directory sorted by `(level, tile)`).
  - Writer (`write`): `pub struct TileBuilder` (`add_node`, `add_edge`, `add_transition`, `finish() -> Vec<u8>`) and `pub fn write_section(tiles: &[(u8, u32, Vec<u8>)]) -> Vec<u8>`. Task 2 builds the level/tile split on top of these.
- Format: section magic `BRRT`, version `1`; tiles uncompressed, fixed-size little-endian node/edge/transition records plus an info blob (names, ref, zigzag-varint delta-encoded e7 shape, lanes), shared by opposing edges with a "reversed" bit. Document the byte layout in `tile.rs`'s module doc. Limits: ≤ `1 << 20` tiles, tile ≤ 16 MiB, ≤ `1 << 21` nodes and edges per tile, ≤ 64 outgoing edges per node across all its level copies, ≤ 2 transitions per node, name and ref ≤ 255 bytes, ≤ 4096 shape points per edge, ≤ 16 lanes. Reader clamps `speed_kmh` to `5..=130`.

- [ ] **Step 1: Failing tests** (inline in `tile.rs`):
  - `graph_id_round_trip` for `(2, 1_036_799, (1 << 39) - 1)` and `(0, 0, 0)`.
  - `tile_for_clermont`: `tile_for(2, LonLat{lon:3.0863, lat:45.7772})` = row 543, col 732 → `543 * 1440 + 732`.
  - `tile_round_trip`: build a 3-node, 4-edge tile (one oneway, one toll, one roundabout, one with lanes `left|through|through;right` and name "Rue Blatin") → parse → every field equal, shape points within 1e-7°.
  - `opposing_edges_share_reversed_shape`: an edge and its opposing edge return the same points in reverse order.
  - `section_lookup`: three tiles across levels; `tile(1, x)` returns the right bytes, a missing key returns `None`.
  - `truncated_never_panics`: every prefix of a valid tile and of a valid section → `Err` or a view whose accessors return `None`, never a panic.
  - `bad_indices_return_none`: an edge whose info offset or edge range points past the end → `edge_info`/`node_edges` return `None`.
- [ ] **Step 2:** `cargo test -p brumie-core routing` → FAIL.
- [ ] **Step 3:** Implement. Fuzz target `routing_tile` parses arbitrary bytes as a section and as a tile and walks every accessor; commit 3 seeds made by the writer.
- [ ] **Step 4:** Tests PASS; riscv build passes; `cargo +nightly fuzz run routing_tile fuzz/corpus/routing_tile fuzz/seeds/routing_tile -- -max_total_time=60` → no crash.
- [ ] **Step 5:** Commit `feat(core): routing tile format with validating zero-copy reader`.

---

### Task 2: Tile source, view cache and snapping

**Files:**
- Create: `crates/core/src/routing/source.rs`, `crates/core/src/routing/snap.rs`, `crates/core/src/routing/graph_builder.rs` (feature `write`), `crates/core/src/routing/testgraph.rs` (feature `test-util`)
- Modify: `crates/core/Cargo.toml` (self dev-dependency gets `features = ["write", "test-util"]`)

**Interfaces:**
- Consumes: Task 1 types.
- Produces:
  - `pub trait RoutingSource { fn tile(&self, level: u8, tile: u32) -> Option<&[u8]>; }`, implemented for `RoutingSection`. Several packs can be layered later by another impl.
  - `pub struct Graph<'s>` wrapping a `&dyn RoutingSource` plus a fixed LRU of `ROUTING_TILE_CACHE = 64` parsed `TileView`s: `pub fn node(&mut self, id: GraphId) -> Option<NodeRec>`, `edges_of(node) -> Option<(GraphId /*first edge*/, u32 /*count*/)>`, `edge(id) -> Option<EdgeRec>`, `edge_info(id) -> Option<EdgeInfo>`, `transitions(node) -> Vec of ≤ 2 GraphId`. Tiles that fail to parse are treated as missing.
  - `pub struct PathLocation { pub edge: GraphId, pub fraction: f32 /*0 = edge start*/ }` and `pub fn snap(g: &mut Graph, p: LonLat) -> Option<SnapResult>` where `SnapResult { pub candidates: Vec<PathLocation> /*the edge and its opposing edge, car-accessible ones only*/, pub distance_m: f32 }`. `pub const SNAP_RADIUS_M: f32 = 500.0;`
  - `graph_builder` (write): `pub struct GraphBuilder` taking graph nodes (`pos`, `traffic_signals`), undirected edges (`from`, `to`, `class`, `link`, `oneway: Oneway { Both, Forward, Backward }`, `toll`, `roundabout`, `speed_kmh`, `speed_limit_kmh` per direction, `name`, `road_ref`, `shape`, `lanes` per direction) and via-node restrictions (`from_edge`, `via_node`, `to_edge`, `only: bool`), and `pub fn build(self) -> Result<Vec<u8>, String>` returning a `Routing` section: puts each edge on its class's level, gives a node one copy per level it has edges on, links copies with transitions, tiles by `tile_for`, sets opposing indices and restriction bits. The packer (Task 6) feeds it; it is the only code that lays out tiles.
  - `testgraph` (test-util): `pub struct TestGraph`, a terse wrapper over `GraphBuilder` for tests (nodes by `(lon, lat)`, ways by node index with defaults: residential, two-way, 30 km/h, no name) that yields a `RoutingSection`-ready `Vec<u8>`. Viewer tests use it too (viewer dev-dependency on core with `test-util`).
- Snapping scans the tile containing `p` at each level plus the 8 neighbours at level 2, projects onto every shape segment (equirectangular metres around `p` is enough), and keeps the nearest within `SNAP_RADIUS_M`.

- [ ] **Step 1: Failing tests:**
  - `builder_levels_and_transitions`: a residential edge meeting a primary edge → the junction has a level-0 and a level-2 copy, linked both ways; each edge lands in the tile `tile_for` gives.
  - `builder_restriction_across_levels`: `no_left_turn` from the residential edge onto the primary edge sets the right bit (counted across copies).
  - `cache_is_bounded`: touching 200 distinct tiles leaves 64 cached views.
  - `snap_mid_edge`: point 10 m off the middle of a 200 m two-way residential edge → two candidates (edge and opposing), fractions ≈ 0.5 and ≈ 0.5, `distance_m` ≈ 10.
  - `snap_oneway_gives_one_candidate`.
  - `snap_too_far_is_none`: 600 m from the nearest edge → `None`.
  - `snap_prefers_nearest_across_levels`: a motorway 50 m away and a residential street 20 m away → the residential edge.
  - `missing_tile_is_skipped`: an edge whose end tile is absent → `Graph::node` returns `None`, no panic.
- [ ] **Step 2:** `cargo test -p brumie-core routing` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Tests PASS; riscv build passes.
- [ ] **Step 5:** Commit `feat(core): routing graph access, tile cache and snapping`.

---

### Task 3: Costing and route types

**Files:**
- Create: `crates/core/src/routing/costing.rs`
- Modify: `crates/core/src/style.rs` (route colours)

**Interfaces:**
- Consumes: `EdgeRec`, `RoadClass`.
- Produces:
  - `pub enum RouteType { Fastest, Eco, Shortest, NoTolls, NoHighways, Simplest }` with `pub const ALL: [RouteType; 6]` in that order.
  - `pub enum Turn { Straight, SlightRight, Right, SharpRight, SlightLeft, Left, SharpLeft, UTurn }` and `pub fn classify_turn(in_bearing_deg: f32, out_bearing_deg: f32) -> Turn` (|Δ| < 30 straight, 30–60 slight, 60–120 normal, 120–170 sharp, > 170 U-turn; positive Δ = right).
  - `pub struct Costing { route_type: RouteType, tolls_allowed: bool }` with `pub fn new(t: RouteType, tolls_allowed: bool) -> Self`, `pub fn allowed(&self, e: &EdgeRec) -> bool`, `pub fn edge_cost(&self, e: &EdgeRec) -> f32`, `pub fn transition_cost(&self, turn: Turn, signals: bool, entering_roundabout: bool) -> f32`, `pub fn heuristic(&self, metres: f32) -> f32` (admissible lower bound).
  - Measures used for every route's totals, whatever its type: `pub fn travel_time_s(e: &EdgeRec) -> f32` (length / speed) plus `pub fn time_penalty_s(turn, signals) -> f32`, and `pub fn fuel_l(e: &EdgeRec) -> f32` plus `fuel_penalty_l(turn, signals)`.
  - `pub fn route_color(t: RouteType) -> Rgba` in `style.rs`.
- Values:
  - Time penalties (s): right 2 / 4 / 8 (slight / normal / sharp), left 4 / 8 / 12, U-turn 30, traffic signals +10.
  - Fastest: `travel_time_s + time_penalty_s`; tolls forbidden when `tolls_allowed` is false. NoTolls: same, tolls always forbidden. NoHighways: same, `Motorway` class (incl. its links) forbidden.
  - Shortest: cost = metres; U-turn rule only.
  - Eco: fuel c(v) = `3.0 + 150.0 / v + 0.0005 * v * v` L/100 km (v = `speed_kmh`); +0.02 L per traffic signal, +0.01 L per normal or sharp turn; cost = `1000 * fuel_l + 0.2 * time_s`.
  - Simplest: `travel_time_s` + 60 s per non-straight turn + 15 s per signal + 30 s per roundabout entry.
  - Heuristic bounds: time at 130 km/h; Eco uses c_min = 7.236 L/100 km (minimum of c(v)) and 130 km/h.

- [ ] **Step 1: Failing tests:**
  - `heuristic_is_admissible`: for every `RouteType`, every class and `speed_kmh` in `5..=130`, `heuristic(length) <= edge_cost(edge)`.
  - `no_tolls_forbids_toll_edges` and `fastest_forbids_tolls_when_toggle_off`.
  - `no_highways_forbids_motorway_and_links_allows_trunk`.
  - `left_costs_more_than_right`.
  - `classify_turn_table`: (0→10) Straight, (0→45) SlightRight, (0→90) Right, (0→150) SharpRight, (0→−90) Left, (0→180) UTurn, (350→20) Straight (wraps).
  - `eco_prefers_moderate_speed`: per-km Eco cost at 70 km/h < at 130 km/h and < at 30 km/h.
  - `route_colors_exact`: the six hex values above; none equals a reserved colour.
- [ ] **Step 2:** `cargo test -p brumie-core costing style` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Tests PASS; riscv build passes.
- [ ] **Step 5:** Commit `feat(core): costing for the six v0.1 route types`.

---

### Task 4: A* search with hierarchy limits

**Files:**
- Create: `crates/core/src/routing/search.rs`

**Interfaces:**
- Consumes: `Graph`, `PathLocation`, `snap`, `Costing`.
- Produces:
  - `pub struct SearchScratch` (`pub fn new() -> Self`): reusable label storage and priority queue, growing up to `MAX_LABELS = 1 << 20`.
  - `pub fn find_path(g: &mut Graph, origin: &[PathLocation], dest: &[PathLocation], costing: &Costing, scratch: &mut SearchScratch) -> Result<Path, RouteError>`
  - `pub struct Path { pub edges: Vec<GraphId>, pub start_fraction: f32, pub end_fraction: f32 }`
  - `pub enum RouteError { NoRoadNearOrigin, NoRoadNearDestination, NoRoute, SearchLimit }`
- Algorithm (edge-based A*; a label is a directed edge, so turn costs and restrictions apply between consecutive edges):
  - Seeds: each origin candidate costs `(1 - fraction) * edge_cost`. Target: settling a destination candidate's edge adds `fraction * edge_cost` minus the full edge; if origin and destination share an edge with the destination ahead, return that partial edge directly.
  - From edge `e` into node `n`, try each outgoing edge `o` of `n` and of its transitions (other-level copies, cost 0): skip if `!costing.allowed(o)`, if bit `o`'s local index is set in `e.restrictions`, or if `o` is `e`'s opposing edge unless `n` has no other allowed edge (U-turn only at dead ends).
  - Hierarchy limits: edges on level 2 are expanded only within 5 km (straight line) of the origin or the destination; level 1 only within 100 km; level 0 always.
  - If the limited search exhausts without a path, retry once without limits. Exceeding `MAX_LABELS` → `SearchLimit`. Tiles or nodes that are missing → that edge is skipped.

- [ ] **Step 1: Failing tests** (graphs from `TestGraph`):
  - `grid_fastest_takes_primary`: a 5×5 residential grid with one primary road along one side → Fastest uses the primary road when it saves time; Shortest takes the straight residential line.
  - `oneway_forces_detour`: start and end on the same oneway edge with the end behind the start → the route leaves and comes back round the block (length > 0, not backwards).
  - `same_edge_ahead_is_partial`: end ahead of start on one edge → a one-edge path with `start_fraction < end_fraction`.
  - `obeys_no_left_turn` and `obeys_only_straight_on`.
  - `no_u_turn_mid_street`: the only alternative is a U-turn at a through node → the search takes the longer loop; at a dead end the U-turn is used.
  - `no_tolls_avoids_toll_bridge`: the only short way crosses a toll edge → NoTolls goes around; if no way around, `NoRoute`.
  - `hierarchy_fallback`: start and end 8 km apart joined only by residential roads → found by the retry without limits.
  - `label_cap_gives_search_limit`: a large grid with `MAX_LABELS` overridden small (test-only constructor `SearchScratch::with_cap`) → `SearchLimit`.
  - `missing_tile_no_panic`: an edge to an absent tile is skipped; the route uses the other way or returns `NoRoute`.
- [ ] **Step 2:** `cargo test -p brumie-core search` → FAIL.
- [ ] **Step 3:** Implement. Use a binary heap keyed by `cost + heuristic(distance to destination)`; store labels in `Vec`s with a `GraphId → label` map (`alloc::collections::BTreeMap` or a hash map written in core; no new crate).
- [ ] **Step 4:** Tests PASS; riscv build passes.
- [ ] **Step 5:** Commit `feat(core): edge-based A* with hierarchy limits and restrictions`.

---

### Task 5: Routes, maneuvers and route choices

**Files:**
- Create: `crates/core/src/routing/route.rs`, `crates/core/src/routing/maneuver.rs`

**Interfaces:**
- Consumes: `find_path`, `Path`, `Graph`, costing measures.
- Produces:
  - `pub struct RouteRequest { pub origin: LonLat, pub destination: LonLat, pub route_type: RouteType, pub tolls_allowed: bool }`
  - `pub fn route(src: &dyn RoutingSource, req: &RouteRequest, scratch: &mut SearchScratch) -> Result<Route, RouteError>` (snaps both ends, searches, assembles). Off-route rerouting later calls this from the current position.
  - `pub struct Route { pub route_type: RouteType, pub edges: Vec<GraphId>, pub shape: Vec<LonLat>, pub length_m: f64, pub duration_s: f64, pub fuel_l: f64, pub uses_tolls: bool, pub uses_motorway: bool, pub maneuvers: Vec<Maneuver>, pub speed_limits: Vec<SpeedLimitSpan> }` (`duration_s` and `fuel_l` always use the measures from Task 3, whatever the type; shape trimmed at both partial ends).
  - `pub struct Maneuver { pub kind: ManeuverKind, pub shape_index: u32, pub distance_to_next_m: f64, pub street: String, pub road_ref: String, pub roundabout_exit: u8, pub lanes: Vec<Lane> }`
  - `pub enum ManeuverKind { Depart, Arrive, Continue, SlightLeft, Left, SharpLeft, SlightRight, Right, SharpRight, UTurn, Roundabout, ExitLeft, ExitRight, Merge, KeepLeft, KeepRight }`
  - `pub struct Lane { pub directions: u16, pub active: bool }`; `pub struct SpeedLimitSpan { pub from_shape_index: u32, pub limit_kmh: u8 /*0 = unknown*/ }` (one span per change).
  - `pub struct RouteCard { pub types: Vec<RouteType>, pub route: Route }`; `pub fn route_choices(src, origin: LonLat, destination: LonLat, scratch) -> Result<Vec<RouteCard>, RouteError>` (all six types with tolls allowed; identical edge sequences merged into one card, types in `RouteType::ALL` order; error only if every type fails, with the first type's error).
  - `pub fn visible_cards(cards: &[RouteCard], tolls_allowed: bool) -> (Vec<&RouteCard>, usize /*hidden because of tolls*/)`.
- Maneuver rules, at each node along the path: no maneuver while on a roundabout; entering one → `Roundabout` with `roundabout_exit` = number of car-accessible exits passed including the one taken; from a non-link onto a link → `ExitRight`/`ExitLeft` by side; from a link onto a motorway or trunk → `Merge`; two allowed options within 30° of each other → `KeepLeft`/`KeepRight`; otherwise a non-straight `Turn` emits the matching kind if the node has another allowed option; a straight pass emits `Continue` only when name or ref changes and the node has ≥ 2 other allowed options. `lanes` come from the incoming edge; a lane is `active` when its bits include the maneuver's direction.

- [ ] **Step 1: Failing tests** (`TestGraph`):
  - `depart_and_arrive_present`, distances summing to `length_m` (± 1 m).
  - `left_turn_named`: a turn into "Rue Blatin" → one `Left` with `street == "Rue Blatin"`.
  - `roundabout_third_exit`: enter a 4-arm roundabout and leave at the third arm → `Roundabout` with `roundabout_exit == 3` and no turns inside.
  - `motorway_exit_and_merge`.
  - `lanes_marked_active`: lanes `left|through|through;right`, turning right → only lane 3 active.
  - `speed_limit_spans`: 50 → 30 → unknown along the path → three spans.
  - `choices_merge_identical`: a graph with one sensible route → a single card listing all six types.
  - `toll_card_hidden`: Fastest uses a toll, NoTolls doesn't → `visible_cards(_, false)` hides the Fastest card and reports 1 hidden; NoTolls stays.
  - `durations_comparable`: Fastest's `duration_s` ≤ every other card's `duration_s` + 1 s.
- [ ] **Step 2:** `cargo test -p brumie-core routing` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Tests PASS; riscv build passes.
- [ ] **Step 5:** Commit `feat(core): route assembly, maneuvers, lanes and route choices`.

---

### Task 6: Packer: OSM to routing graph

**Files:**
- Create: `crates/packer/src/osm/mod.rs`, `crates/packer/src/osm/read.rs`, `crates/packer/src/osm/tags.rs`, `crates/packer/src/osm/graph.rs`
- Modify: `crates/packer/src/main.rs` (subcommand `routing`), `crates/packer/Cargo.toml` (`osmpbf`)
- Test: `crates/packer/tests/routing.rs` plus unit tests in `tags.rs` and `graph.rs`

**Interfaces:**
- Consumes: core `routing::write::{TileBuilder, write_section}`, `RoadClass`, `tile_for`.
- Produces:
  - In-memory input types `OsmNode { id, lon, lat, tags }`, `OsmWay { id, nodes, tags }`, `OsmRestriction { kind: RestrictionKind, from_way, via_node, to_way }`; `read::load(pbf: &Path, bounds: Bounds) -> Result<OsmData, String>` (two passes: routable ways and restrictions, then only their nodes; keeps ways with at least one node inside `bounds`).
  - `graph::build(data: &OsmData) -> Result<(Vec<u8> /*Routing section*/, Stats), String>`: splits ways into edges, applies tag rules and restrictions, drops small components, then hands everything to core's `GraphBuilder` (Task 2). `Stats` holds counts only.
  - CLI: `brumie-packer routing --pbf <file> --bounds <minlon,minlat,maxlon,maxlat> --out <file>`.
- Tag rules (`tags.rs`):
  - Routable `highway`: motorway, trunk, primary, secondary, tertiary (+ `_link` of each), unclassified, residential, living_street, service. Excluded: `area=yes`; `access`, `motor_vehicle` or `motorcar` = `no`/`private` (the most specific key wins); `service=emergency_access`.
  - Oneway: `oneway=yes|1|true` forward, `-1` reverse; implied for motorway, motorway_link and `junction=roundabout|circular` unless `oneway=no`.
  - Speed limit from `maxspeed` (and `:forward`/`:backward`): numbers in km/h, `"N mph"` converted, `FR:urban` 50, `FR:rural` 80, `FR:motorway` 130, `FR:zone30` 30, `walk` 6; anything else unknown (0).
  - Class default travel speed (km/h): motorway 120, trunk 100, primary 80, secondary 70, tertiary 60, unclassified 50, residential 30, living_street 10, service 15, motorway_link 60, trunk_link 50, other links 40. Travel speed = min(limit if known, default), clamped `5..=130`.
  - `toll=yes` or `toll:motorcar=yes`; `name`, `ref`; `turn:lanes` (`:forward`/`:backward`) tokens to `LaneDir` bits; node `highway=traffic_signals`.
  - Restrictions: `type=restriction`, `restriction` or `restriction:motorcar` `no_*`/`only_*` with a via node; via-way restrictions are skipped and counted.
- Graph rules: graph nodes = way ends + nodes shared by two routable ways or repeated in one; edges = segments between graph nodes with intermediate shape. Levels, copies, transitions and restriction bits are `GraphBuilder`'s job. Drop weakly connected components with fewer than `MIN_COMPONENT_EDGES = 50` edges. Print stats (ways, nodes, edges, dropped restrictions, dropped components); never coordinates.

- [ ] **Step 1: Failing tests:**
  - `tags.rs`: `maxspeed_parsing` table (`"50"`→50, `"30 mph"`→48, `"FR:rural"`→80, `"FR:zone30"`→30, `"none"`→0); `oneway_rules` (roundabout implied, `oneway=-1`, motorway with `oneway=no`); `private_access_excluded` (`access=yes` + `motorcar=private` → excluded).
  - `graph.rs`: `splits_at_shared_nodes` (two ways crossing at a shared node → 4 edges per direction); `restriction_maps_to_edges` (a `no_left_turn` relation becomes a `GraphBuilder` restriction between the right edges; a via-way restriction is counted as dropped); `small_component_dropped` (a 10-edge island next to a 100-edge network disappears).
  - `tests/routing.rs`: build a section from in-memory `OsmData`, open it with core's `RoutingSection`, and `route()` between two points returns the expected street sequence.
- [ ] **Step 2:** `cargo test -p brumie-packer` → FAIL.
- [ ] **Step 3:** Implement. Check `osmpbf`'s licence (must be MIT/Apache) and pin its version.
- [ ] **Step 4:** Tests PASS.
- [ ] **Step 5:** Commit `feat(packer): build routing tiles from OSM`.

---

### Task 7: Routing in packs and fixture routes

**Files:**
- Modify: `crates/packer/src/main.rs` (`wrap --routing <file>` optional; `build` also runs the routing step and adds the section), `scripts/build-puy-de-dome.sh` (no new flags needed if `build` does both), `testdata/clermont.brumiepack`, `testdata/README.md`
- Create: `crates/core/tests/routing_clermont.rs`

**Interfaces:**
- Consumes: Task 6 CLI and `graph::build`; core `route`, `route_choices`, `Pack::section(SectionKind::Routing)`.
- Produces: packs with `MapTiles` + `Routing` sections.

- [ ] **Step 1: Failing tests:**
  - `crates/packer/tests/wrap.rs`: `wrap --routing` puts the routing bytes in `section(Routing)`; `wrap` on a file that isn't a routing section exits non-zero with `not a routing section`.
  - `crates/core/tests/routing_clermont.rs` (opens `testdata/clermont.brumiepack` with `testdata/dev.pub`, key id 0):
    - Never put a real coordinate or shape in an assertion message.
  - `jaude_to_station`: from Place de Jaude (3.0822, 45.7772) to Gare de Clermont-Ferrand (3.1003, 45.7787), Fastest → `Ok`, `length_m` in 1 400..=4 000, `duration_s` in 120..=900.
    - `all_types_route`: `route_choices` for the same pair → at least one card, every type present in some card, Shortest `length_m` ≤ Fastest `length_m`.
    - `far_point_errors`: origin (3.0, 45.0) → `NoRoadNearOrigin`.
- [ ] **Step 2:** `cargo test --workspace` → FAIL.
- [ ] **Step 3:** Implement. Check `free -g` first, then rebuild the fixture with the command in `testdata/README.md` (keep it under 4 MB) and the Puy-de-Dôme pack with `scripts/build-puy-de-dome.sh`; stop if memory runs out. Record build time and routing section size in the commit message body.
- [ ] **Step 4:** Tests PASS.
- [ ] **Step 5:** Commit `feat(packer): routing section in packs; clermont fixture with routing`.

---

### Task 8: Route lines in the renderer

**Files:**
- Modify: `crates/render-wgpu/src/lib.rs`, `crates/render-wgpu/src/tessellate.rs`
- Test: `crates/render-wgpu/tests/reference.rs`, new ref `crates/render-wgpu/tests/ref/route_lines.png`

**Interfaces:**
- Consumes: `Camera::world_to_screen`, `Rgba`.
- Produces: `pub struct OverlayLine { pub points: Vec<WorldPoint>, pub color: Rgba, pub width_px: f32 }` and `MapRenderer::set_overlay_lines(&mut self, lines: Vec<OverlayLine>)`; lines draw above the map in the order given (selected route last), in screen space each frame (no f32 precision loss at zoom 20), points closer than 1 px dropped, total capped at `MAX_OVERLAY_POINTS = 65_536`, round joins and caps.

- [ ] **Step 1: Failing tests:** `route_lines` reference: the synthetic day tile with a Fastest-purple line 5 px and an Eco-green line 8 px crossing it, 256×256, same tolerance as Plan 1 refs; `overlay_points_capped` (unit): 200 000 points tessellate without exceeding the cap or panicking.
- [ ] **Step 2:** `cargo test -p brumie-render-wgpu` → FAIL.
- [ ] **Step 3:** Implement; check the new reference image by eye before committing it.
- [ ] **Step 4:** Tests PASS on lavapipe.
- [ ] **Step 5:** Commit `feat(render-wgpu): route overlay lines`.

---

### Task 9: Route choice in the viewer

**Files:**
- Create: `crates/viewer/src/routing_ui.rs`
- Modify: `crates/viewer/src/app.rs`, `crates/viewer/src/overlay.rs`, `crates/viewer/src/pack_source.rs` (expose the routing section)

**Interfaces:**
- Consumes: `route_choices`, `visible_cards`, `route_color`, `MapRenderer::set_overlay_lines`.
- Produces: viewer behaviour:
  - Right-click sets the start, a second right-click sets the end and computes the choices, a third clears both.
  - One card per visible route, top-right: colour swatch, type names joined with " · ", `"<min> min · <km> km"`, and `"tolls"` when it uses tolls. Keys `1`–`6` select a card; the selected route draws last at 8 px, the others at 5 px, each in its type colour.
  - `T` toggles tolls; hidden cards are replaced by the line `"<n> route(s) hidden: they use tolls"`; the selection moves to the first visible card.
  - Errors show as a card line: `No road within 500 m of the start` / `of the end`, `No route found`, `Route too long for this device`.
  - stderr prints `route choices: <n> searches in <ms> ms` (no coordinates). Attribution and pack status stay visible.
- `routing_ui.rs` holds the state machine (`RouteUi` with `on_right_click`, `on_key`, `cards_text() -> Vec<String>`, `lines() -> Vec<OverlayLine>`) so it is testable without a window.

- [ ] **Step 1: Failing tests** (`routing_ui.rs`, using the Clermont fixture): `two_clicks_compute_choices`; `third_click_clears`; `toll_toggle_hides_and_explains` (a `TestGraph` source where Fastest uses a toll → after `T`, the cards text contains `1 route(s) hidden: they use tolls`); `selected_route_drawn_last_and_thicker`.
- [ ] **Step 2:** `cargo test -p brumie-viewer` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Tests PASS. Manual check (user, with `data/puy-de-dome.brumiepack`): Clermont centre → Thiers shows Fastest on the A89 marked "tolls" and a different No tolls card; `T` hides the toll cards with the explanation line; Clermont → Issoire routes along the A75; keys 1–6 switch the highlighted route; attribution visible throughout.
- [ ] **Step 5:** Commit `feat(viewer): route choice with toll toggle`.

---

### Task 10: Final verification

- [ ] Run every command in the CLAUDE.md Commands section, the riscv core build, and every fuzz target (`mvt`, `pmtiles`, `pack`, `pack_resigned`, `routing_tile`) for 60 s each, one at a time.
- [ ] `cargo tree -p brumie-core -e normal --depth 1` lists only `ed25519-dalek`, `libm`, `miniz_oxide`, `sha2`.
- [ ] `grep -rn "lon\|lat\|shape" --include=*.rs crates | grep -i "print\|log\|trace\|debug!"` shows nothing that prints coordinates.
- [ ] Timing on desktop (release): the longest Puy-de-Dôme route (north-west corner to south-east corner) for all six types; record the time in the ledger as the baseline for the phone target in Plan 4.
- [ ] Add the routing fuzz command to CLAUDE.md's Commands section if the generic one doesn't cover it; commit any fixes.
