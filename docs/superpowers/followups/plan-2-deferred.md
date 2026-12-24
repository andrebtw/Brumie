# Plan 2 follow-ups (deferred review findings)

Findings from the Plan 2 ("routing") task reviews and the final
whole-branch review that were left for later. The final fix wave
(commits 5a4ad60..d7edaca) fixed final-review Important 1, 2, 4 and 5 and
the `uses_tolls` 0 m minor; everything below is still open. Each entry
says when it starts to matter. Delete an entry when it is fixed.

## Gate before freezing routing format v1

- **16 MiB tile limit may block Île-de-France** (final review Important 3,
  ruling R13). `MAX_TILE_BYTES` is 16 MiB and level-2 tiles are 0.25°;
  a Paris level-2 tile may not fit. Before freezing the format, run the
  packer on the Geofabrik Île-de-France extract. If a tile goes over,
  either raise the limit or use finer level-2 tiles. No pack has shipped,
  so changing the tile layout now costs nothing.

## Before France-scale packs

- **Strong-component pruning in the packer.** Only weakly connected
  components under 50 edges are dropped. A pocket you can leave but not
  enter (one-way service roads behind a private entrance, say) stays in
  the graph. A destination in such a pocket gets an exhaustive NoRoute:
  about 1 s on Puy-de-Dôme, likely `SearchLimit` on a France-wide graph.
  Multi-candidate snapping doesn't help when every road within 40 m is in
  the pocket: 1 of 225 destinations on a central Clermont grid still fails
  this way. Fix: drop (or mark as arrive-only) edges outside the largest
  strongly connected component, Valhalla style. That also replaces the
  arbitrary `MIN_REACH_NODES = 50` trap check in `snap_origin`.
- **Packer pass 1 keeps every routable way of the whole PBF**
  (`crates/packer/src/osm/read.rs`). 446 MB peak RSS for Auvergne, likely
  more than 10 GB for France. Edges are also cloned during compaction.
- **CPU amplification from a shared info entry.** Many edges can point at
  one 4096-point info entry. The snap prefilter now skips far edges
  before decoding, but an edge that passes it still decodes its shape, and
  the search decodes shapes for bearings (`edge_info` validates the whole
  shape on every call). Cap the decoded points per search or cache bearings.

## Plan 4 (navigation session)

- **Search scratch keeps its capacity** after a big search (about
  130–150 MB at `MAX_LABELS`), also on the `SearchLimit` path. Shrink it
  after big searches. Tier 0 needs a much smaller label cap.
- **U-turns refused at pack borders**: `dead_end` counts edges into
  missing tiles.
- **Rerouting from a forbidden origin road** (ruling R9): when the nearest
  road to the origin is one the route type forbids (a toll road with No
  tolls, a motorway with No highways), the origin may use an allowed road
  within 40 m of it instead (a service road or street alongside);
  otherwise the route fails at once with NoRoute. The search must be
  allowed to leave the origin road to its first allowed exit.
- `street` is empty on an unnamed link.

## Viewer

- **`route_choices` runs on the UI thread.** Now about 1 s for a 200 km
  route on Puy-de-Dôme and about 35 ms in town (was up to 2.4 s). Move it
  off-thread before the phone app.
- `RouteUi::start` is written but never read (`Stage::HasStart` holds it).
- stderr says "6 searches" even when snapping failed early.
- `cards()` is rebuilt and its strings formatted on every redraw (about 8
  cards); cache on state change.
- The toll-hidden explanation is the first line dropped in short windows;
  reserve room for message lines.
- The toll on/off state is not shown unless a card is hidden.
- A corrupt routing section shows "no routing data"; `on_right_click`
  return value unused; a route under 30 s shows "0 min".

## Snapping and search

- **Destination snap penalty is a fixed factor.** A candidate road farther
  than the nearest costs 70 × the heuristic per extra metre (about 2 s/m
  for time-based types, 70 m/m for Shortest). On the Clermont grid the
  route now ends on the nearest road's street for 198 of 224 Fastest and
  214 of 224 Shortest destinations (126 and 124 before). Tune with real
  feedback; the penalty also costs about 10–20 ms more search on long
  routes.
- `leads_out` runs once per route type in `route_choices` (bounded, cheap).
- Heap cap (4 × labels) can trigger `SearchLimit` before the label cap.
- A destination fraction just below the origin fraction on the same edge
  forces a full detour (no epsilon).
- An edge with fewer than 2 shape points is reachable but never expanded
  (undocumented).
- `Graph::outgoing` and `transitions` allocate a Vec per call (bounded
  churn in the A* loop).
- Failed tile parses are not negatively cached (re-validated each access).
- Level-2 neighbour scan doesn't wrap the antimeridian (irrelevant for
  France).

## Route assembly and maneuvers

- No Roundabout maneuver when the origin is on the ring.
- Exit fires on urban `*_link` slip lanes (plan-literal).
- Straight-band Keep activates the through lanes of both branches.

## Packer and graph builder

- Restriction pick ignores travel direction, so restrictions at
  roundabouts and through-ways are dropped; `Stats::restrictions`
  overcounts ones the builder ignores. A restriction whose via node is a
  barrier that cuts the way is dropped (counted).
- `except=` ignored on restrictions; with several from/to members the last
  one wins.
- Traffic signals on approach (shape) nodes are lost.
- `Stats::ways` is counted before the component drop.
- Barriers other than bollard, block, chain, cycle_barrier and
  jersey_barrier (swing_gate, kerb, ...) cut a way only with an explicit
  car access tag on the node.
- Restrictions with a missing from/to direction are silently dropped; the
  packer could count them.
- The builder accepts `speed_kmh` 0 (the reader clamps to 5..=130, so safe).
- Writer: e7 latitude checked against the longitude limit; `add_edge` / `add_transition` don't validate GraphId
  level ≤ 2 and `to_u64` silently masks out-of-range level and tile;
  `add_edge` doesn't validate the info offset.

## Tile reader and costing

- Reserved and zero bytes are not checked by the reader.
- Cost functions don't clamp speed > 130 themselves (the reader does).
- `classify_turn` maps NaN to SharpLeft.

## Renderer overlay

- Budget comment wrong at 256 px max width (round caps need about 25
  vertices per point); consider lowering `OVERLAY_MAX_WIDTH_PX`.
- Per-frame overlay scratch (Vec<Vec>, VertexBuffers, StrokeTessellator)
  is not reused across frames.
- Overlay index buffer has no explicit constant bound (indirect via the
  vertex budget); overlay GPU buffers never shrink.

## Test gaps

- **The routing fuzz target covers the reader only.** Add a target that
  runs `nearby`, `snap` and `find_path` on a fuzzed section.
- Tile: the tile-prefix half of `truncated_never_panics` is dead (exact
  length parse).
- Builder: `builder_restriction_across_levels` is a straight-through
  movement, not a literal no_left_turn.
- Costing: `heuristic_is_admissible_with_transitions` only checks
  non-negativity (misnamed); exact f32 compare of 0.03 in the fuel penalty
  test.
- Search: `obeys_no_left_turn` `has_pair` assertion is weak.
- Route: ExitLeft, KeepLeft, UTurn maneuver, a restriction removing an
  option and the lane fallback are untested; no test that `duration_s`
  equals the search cost.
- Packer: the restriction route test is weak; only_* and U-turn
  restrictions are not tested through `route()`; `missing_file_error` test
  name overclaims; the build's Routing section is only covered through the
  committed fixture.
- Viewer: no test for T from a non-zero selection; NoRoute and
  SearchLimit strings not exercised.
- `routing_timing`: the `dev.pub` unwrap gives an unhelpful panic; the
  corner constants are inputs only (never printed).

## Process

- Task 1 and Task 6 commit trailers say Sonnet 5.5 (kept, no history
  rewrite). Task 1 has no captured RED run.
