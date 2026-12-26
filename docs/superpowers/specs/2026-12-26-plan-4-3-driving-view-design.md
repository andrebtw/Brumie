# Plan 4.3: Driving view, design note

Date: 2026-12-26. Status: settled with the owner in brainstorming; approved by
the owner (2026-12-26).

Completes §7.3 of `docs/superpowers/specs/2026-12-25-plan-4-android-design.md`
(read it all; §4 anti-goals, §5 constraints and §8 targets apply) and answers
its §9 font question. This note records the choices §7.3, §9 and §10 left
open, as settled with the owner. Everything in §7.3 not changed here stands.

## Intent

The map becomes a driving map: heading-up, tilted, following the car
smoothly at 120 Hz, with the route on top and enough context around it
(street names, neighbourhoods, everyday places) that the driver knows where
they are. This is the "Google Maps richness inside Waze's clean design" half
of the owner's goal (spec §1). The same renderer serves browsing at full
detail. Everything shows in the viewer and on the phone.

Success: in the viewer, a simulated drive in follow mode with labels, no
flicker, no jumps; on the S23, browsing and driving at 120 Hz without
dropped frames while tiles load (spec §8).

## Approaches considered (owner's pick: two plans)

| | Shape | Trade-off |
|---|---|---|
| **A** | **Two plans: 4.3a camera and driving view, then 4.3b labels** | Each plan ends with something to try; the camera (perspective, footprint, follow mode) is settled before labels are placed in that perspective, so label work isn't redone. One extra plan/review cycle. |
| B | One plan for all of §7.3 | One cycle, but a very long plan (camera, stutter, colors, puck, trail, atlas, placement, fade, detail levels); nothing to try until the end; review drift. |
| C | Labels first, then camera | Labels are visible sooner, but placement and collision would be built for a flat north-up map and reworked for bearing and pitch. |

**Font rendering** (answers spec §9; owner's pick: packer atlas).

| | Where glyphs come from | Trade-off |
|---|---|---|
| **A** | **`crates/packer` builds a Figtree SDF glyph atlas and stores it in the pack** | No font crate in the renderer or on the phone; same glyphs on every tier (a tier 0 pack can carry a pre-rendered bitmap atlas the same way); glyph set limited to what the pack's names use, plus a fixed set. A font-outline crate is needed in packer only. |
| B | `swash` in `render-wgpu`, glyphs rasterized at runtime | Any text, shaping, hinting; but a sizeable dependency on the phone, runtime rasterization cost, and nothing reusable for tier 0. |
| C | `fontdue` in `render-wgpu` | Small and fast, but still runtime rasterization on the device, no SDF (blurry when tilted/zoomed unless re-rasterized), and also no tier 0 reuse. |

**Plan order.** Each plan is written just before its step starts (spec
§7): the 4.3b plan is written only after 4.3a is done, so atlas and
placement choices are made with the perspective camera in hand.

## Plan 4.3a: camera and driving view

### First task: tile-loading stutter (carry-over)

From `docs/superpowers/followups/plan-4-deferred.md` "Stutter input for
7.3": p95 16.7 ms while panning Clermont as tiles load; Puy-de-Dôme's first
seconds at 46 fps. `MAX_NEW_TILES_PER_FRAME = 2` (`crates/ffi/src/map.rs`)
counts tiles, not time, and a tilted view will ask for more tiles than today.

- Tile preparation (MVT decode + tessellation) moves **off the render
  thread**: a preparation worker in `crates/ffi` (std, threads allowed)
  produces vertex/index data; the render thread only uploads, within a
  **per-frame time budget** (not a tile count). The viewer uses the same
  path so it measures what the phone does.
- The pending-tile stand-ins from the Plan 4.1 fix wave stay.
- The known gaps listed there get resolved or re-listed: day/night switch
  (old-style meshes), zoom-out area never shown, LRU evicting a stand-in
  still in use, and `TOLERANCE_PX` in logical rather than device px
  (cache-key change).
- Target: p95 frame time under 8.3 ms on the S23 while panning and
  flinging Clermont and in Puy-de-Dôme's first seconds, measured with the
  existing stats overlay.

Where the worker lives (ffi or host, and how many threads): builder's call,
bounded queue, dropped when the camera moves on.

### Camera

- `core::view::Camera` gains `bearing` and `pitch` (pitch up to about 60°).
  `render-wgpu` draws with a perspective projection.
- Visible tiles from the tilted footprint; far tiles may use a lower zoom
  so the tile count stays bounded (LOD strategy: builder's call, spec §10).
- Eased transitions for pan, zoom, rotate and tilt.
- **Follow mode:** heading-up, tilted, zoom adapting to speed and to the
  distance to the next maneuver (curve: builder's call, spec §10). Puck
  placed in the lower part of the screen so the road ahead shows.
- **Smooth position:** puck and camera move every frame, extrapolating
  along the route from the last fix's speed (Plan 4.2 `NavState` gives the
  matched position), blending into each new fix instead of jumping.
- Phone gestures: two-finger rotate, two-finger vertical drag for tilt, on
  top of the 7.1 gestures. Touching the map leaves follow mode (recenter
  comes in 7.4).

### Map colors (owner's pick: option C "lavender grey")

Motorway and trunk move off amber (too close to hazard orange and No tolls
gold), with casings on all roads:

| | Day | Night |
|---|---|---|
| Motorway | `#E3E0EF` | `#5A566E` |
| Trunk | `#EEECF4` | `#4A4759` |

Casing colors for the other roads and exact casing widths: builder's call,
checked against the mockups and the reserved-color test (reserved colors
stay out of base map rules). `docs/design/README.md` is updated with the
new values.

### Route, puck and pin (owner's pick: 2b)

- Route line in navigation blue with a casing: casing day `#1E48B8`, night
  `#0B1F5C`. Always drawn above roads and labels' collision boxes keep it
  clear (4.3b).
- The part already driven turns **grey**: day `#A9B0BB`, night `#4B515B`.
- Puck: **blue arrow with a white border, no accuracy circle**. (Spec §7.3
  said "accuracy halo"; the owner dropped it.)
- Destination pin: blue.
- Route-choice lines keep their route-type colors and time labels
  (unchanged).

### Viewer and tests

- Viewer: rotate/tilt by keyboard and mouse; simulated drives (Plan 4.2)
  run in follow mode.
- Reference images: rotation, tilt, route line with trail, puck, pin, new
  road colors, day and night.
- Unit tests in core for the camera math (footprint, projection
  round-trip, easing ends exactly at the target).

Owner tries 4.3a: on the phone, rotate and tilt the map at 120 Hz with no
stutter while tiles load; in the viewer, a simulated drive in follow mode
with the trail and puck.

## Plan 4.3b: labels

### Glyph atlas (packer)

- `crates/packer` builds a **Figtree SDF glyph atlas** and stores it in the
  pack as a new section (`SectionKind` 4, hashed and signed like the
  others; older readers reject unknown kinds, so packs are rebuilt).
- Glyph set: every character in the pack's label names, plus digits, `€`,
  `,` `.` `:` `-`, and the French accented letters, so prices and house
  numbers never miss a glyph. Characters Figtree lacks are reported by the
  packer and drawn as a fallback box at runtime.
- Each glyph stores its advance; kerning pairs for the glyph set are
  stored too. No shaping beyond kerning (French needs none).
- Source: Figtree (OFL 1.1), the variable font already in
  `android/app/src/main/res/font/figtree.ttf`. Which weights are instanced
  (for example Medium for streets, SemiBold for places): builder's call,
  matched to the mockups.
- Glyphs are keyed by codepoint and the atlas belongs to its pack, so a
  later base + région layering can hold several atlases at once and look up
  each label's glyphs in its own pack's atlas. *(Designer's call; Plan 4
  opens one pack.)*
- **POI icons go in the same atlas section**, rasterized by the packer
  from the chosen icon set (SVG, so the packer also needs an SVG
  rasterizer, for example `resvg`, MPL-2.0, license-checked) and stored as
  SDF so they can be tinted day and night. Same reasons as the glyphs: no
  image decoding on the phone, signed with the pack, reusable on tier 0.
  *(Designer's call, following the owner's font decision.)*
- The packer needs a font-outline crate (for example `ttf-parser`,
  MIT/Apache). Packer isn't core, so no owner approval is needed, but its
  license is checked (CLAUDE.md working rules). `render-wgpu` only loads
  the atlas; no font crate on the phone.
- The atlas parser in core is untrusted-input code: fuzz target and seeds
  like the other pack sections.

### Placement (core `labels` module)

- New core module `labels`: `no_std` + `alloc`, single-threaded,
  allocation-bounded (fixed caps on labels per frame and on collision
  boxes). Input: camera, tile features, glyph advances from the atlas.
  Output: placed labels (position, rotation per glyph for line labels,
  opacity).
- Street names along roads (`transportation_name`), road numbers ("N 89",
  plain haloed text as in the option C mockup, no shield), place and
  neighbourhood names (`place`), POI icons with names (`poi`), house
  numbers (`housenumber`) at high zoom.
- Label text *(owner's pick)*: always the local `name` tag, whatever the
  phone's language (matches the road signs). `name_en` and other `name:*`
  tags are ignored, so the glyph set only covers local names and the
  labels API takes no language.
- Collision in screen space in the tilted view; priority order and the
  algorithm are builder's calls (spec §10), with two fixed rules: the
  **route is always on top** (no label covers it) and labels thin out by
  collision, never overlap.
- Which lines count as the route *(designer's call)*: while driving, the
  active route; on the route choice screen, every route line shown. Labels
  may sit beside a route line, never across it, so the name of the street
  the route follows can show next to it (as in the mockup).
- Placement need not run every frame, but labels never flicker or jump
  while the map turns (spec §4). Fade timing: builder's call.

### Detail levels (owner's pick: option C "more context")

- **Driving:** all street names, neighbourhood names, everyday POIs
  (pharmacy, supermarket, bakery, restaurant, fuel, parking), and house
  numbers near the destination. Labels thin out by collision; route on
  top. This replaces spec §7.3's "only fuel and parking near the
  destination".
- **Browsing:** full detail.
- Mockups: `.superpowers/brainstorm/7365-1798312472/content/driving-detail.html`.

### Fuel price-tag slot

- Fuel station labels get a slot for a price tag: a **small neutral pill
  next to the fuel icon** ("1,79 €", plus the price's age when it is old),
  never orange (orange is hazards only). *(Designer's call, open to the
  owner.)*
- 4.3b only builds the slot and its placement (it collides like any
  label), tested with sample prices in the viewer and in reference images.
  Real prices come in the fuel-prices plan after 4.4 (below).

### Tests

- Reference images: street labels along curved roads, rotated and tilted;
  place and POI labels; house numbers; price tag; day and night; driving
  vs browsing detail.
- Core tests for placement: no two placed labels overlap, none covers the
  route, same input gives the same output, caps respected.
- Packer test: atlas holds every character of the fixture's names.

Owner tries 4.3b: on the phone, browse with full detail at 120 Hz; in the
viewer, a simulated drive in follow mode with driving-level labels.

## Fuel prices (new owner decision, own plan after 4.4)

Recorded here because 4.3b reserves the slot; the full decision lives in
the product spec §4 and the v0.1 build design §1.

- v0.1 shows the price of the **user's chosen fuel type** on fuel station
  labels.
- Source: French open data "prix-carburants" (Licence Ouverte). The app
  downloads the France-wide file, like the hazard feed, so nothing about
  the user is sent. Cached with its age for offline use. Matched to OSM
  stations through `ref:FR:prix-carburants`.
- Its own plan after Plan 4.4. It is the first network use in the app (the
  Plan 4 app has no `INTERNET` permission).

## Left to the builder

From spec §10, unchanged: follow-mode zoom curve, label fade timing, label
placement algorithm and collision method, tile footprint and LOD strategy.
Also: the tile-preparation worker's shape and frame budget; casing colors
and widths for non-motorway roads; which Figtree weights go into the atlas;
SDF parameters (glyph size, spread); label priority order; atlas section
encoding.

## Calls made after the builder check

Settled by the designer, open to the owner's correction:
- The 4.3b plan is written after 4.3a is done.
- POI icons are stored as SDF in the pack's atlas section, built by the
  packer.
- One atlas per pack, glyphs keyed by codepoint (ready for base + régions).
- Road numbers are plain haloed text, no shield.
- Labels avoid the active route while driving and every shown line on the
  route choice screen; they may sit beside a route line.
- Fuel price tag: neutral pill next to the fuel icon, never orange.

Answered by the owner after the builder check: labels always use the local
`name`, whatever the phone's language.
