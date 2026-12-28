# Plan 4.4: The full app, design note

Date: 2026-12-28. Status: settled with the owner in brainstorming (design
pass done in the browser, builder check answered); approved by the owner
(2026-12-28).

Completes §7.4 of `docs/superpowers/specs/2026-12-25-plan-4-android-design.md`
(read it all; §4 anti-goals, §5 constraints and §8 targets apply). This note
records the design pass §7.4 asked for and the choices it left open, as
settled with the owner. Everything in §7.4 not changed here stands. Where
this note and §2 or `CLAUDE.md` disagree (navigation color, route types,
highway toggle), this note wins and those files are updated.

Mockups chosen by the owner: `docs/design/plan-4-4/*.html` (open in a
browser; static fragments, unstyled outside the brainstorm frame but
readable).

## Intent

Turn the phone app from a map viewer into the navigation app: look things
up on the map, plan a trip from anywhere to anywhere, drive it with
turn-by-turn guidance and instant reroutes, arrive. In the owner's words:
better than Waze and Google Maps combined, fluid at 120 Hz, purple.

**Owner constraint:** the owner drives only to work. No step may depend on
the owner test-driving. Every step is checked on the S23 over adb with a
simulated drive; the owner's commutes are extra real-world checks when they
happen, never a blocker.

## Approaches considered (owner's pick: A)

| | Shape | Trade-off |
|---|---|---|
| **A** | **A rough first drive early (4.4a), then the browsing screens (4.4b), then the rest (4.4c)** | Unknowns that only a phone shows (GPS without Google services, real reroute times, screen kept on, background) surface first, as in Plan 4's own order. Some screens are touched twice. |
| B | Foundations first (workers, GPS, nothing to try), then screens in the order they are used | Each screen built once, but the first drive comes at the very end. |
| C | All screens on fake data first, real data last | Quick to look at; the risky parts come last. |

## Design pass (owner's decisions)

### Colors

- **Brand: violet `#7C3AED`**; on dark backgrounds the accents lift to
  `#9B6BFF`. Used for app chrome: search accents, switches, buttons, the app
  icon.
- **Navigation is violet too** (changes §2 "navigation stays blue" and the
  `CLAUDE.md` rule "Blue means navigation"): the route being driven, the
  position puck, the turn card. Route line day `#7C3AED` with casing
  `#4C1D95`; night `#9B6BFF` with casing `#2E1065`. *(Casing values: my
  call from the mockup; the night route over lavender motorways `#5A566E` is
  the case to check on the phone, and the motorway color may move to a
  neutral grey in the later color review.)*
- **Police blue `#3346C9` stays** (now clearly apart from navigation).
  Hazard orange and closure red unchanged.
- **Route types: No tolls and No highways are removed** (the toll switch and
  the route options make them duplicates). Left: Fastest, Eco, Shortest,
  Simplest (and Truck-safe later).
- **Fastest takes gold `#E3B505`** (freed by No tolls; suits the lightning
  icon). *(My call; the owner did not object.)* Eco, Shortest, Simplest,
  Truck-safe keep their colors.
- The toll switch shows an **icon** instead of the word "Tolls" (icon to be
  designed in 4.4b; until then a placeholder).

### Browsing (map) screen

- Full-detail map, position puck, recenter button, attribution.
- **Bottom sheet** (Waze-style) holding a **"Search" bar** ("Rechercher" in
  French): one line at all times, never wraps. It searches anything:
  places, addresses, categories. It is for looking things up, not only for
  going somewhere.
- Next to it a violet **↱ directions button**: opens the route selector to
  plan between any two points.
- A **menu button** (top left): map pack, day/night override, About.

### Search

- Results as you type, ranked near the position, or near the visible map
  without a fix (spec §7.4).
- Each row: icon disc in the class color, name on line 1, "Category, street"
  (or "Address, town") on line 2, distance at the right. **No "·"
  separators anywhere.** Distances never wrap; long names end with "…".
- A category row ("All pharmacies nearby") shows all matching places on the
  map.
- **Street in the second line (owner: rebuild the pack).** Today a place's
  search entry holds only "<French category label> · <commune>", fixed at
  build time. The packer now stores, per place, its category id, its street
  and house number when known (from the OSM address tags, or the nearest
  BAN address), and its commune, as separate fields; the app builds the
  line in French or English from string resources ("Pharmacy, Rue Blatin";
  "Address, Riom"). New Search section format version, fuzz targets
  updated, the Puy-de-Dôme pack rebuilt (and re-lifted) and pushed to the
  phone. *(How the street is found when OSM has no address: builder's call
  among the two sources named.)*

### Tapping the map (owner: both, in 4.4b)

- **Tap an icon or a place name** on the map: its place sheet (name,
  category, address when the search index knows the place; the link from a
  map feature to its search entry is the builder's call, for example by OSM
  id). Needs a hit test on the labels drawn last frame (core) and a tap call
  on the ffi `MapView`.
- **Long-press anywhere:** a pin and a sheet "Point on the map" with the
  distance, Directions and Go. No address (reverse geocoding stays out of
  v0.1, spec §3).

### Place sheet

- Name, category (in the class color), address when known, distance.
- Two buttons of **equal size**: **Directions** on the left (opens the route
  selector to this place), **Go** on the right, the main (violet) button:
  start driving there now on the Fastest route from the current position,
  with the current toll switch.

### Route selector

- From / To at the top. From defaults to "My location"; both are editable
  (tap to search, or a long-pressed point) and ⇅ swaps them.
- **When From is not "My location"** (owner: option a): the selector plans
  only. Routes, times and cards show; **Start is disabled** (with a short
  line saying why). Without the location permission, From must be picked
  and Start stays disabled. Driving to From first and then on to To comes
  with stops in Plan 4.5.
- One row of controls, left to right: **⚙ route options**, the **toll
  switch** (icon), the fixed **Car** chip. **No highway switch on this
  screen.**
- Routes on the map in their type colors with a time label on each; cards
  below (time, distance, a short note, arrival time); Start.
- A **+** at the bottom right of the map adds stops: **Plan 4.5**, not 4.4
  (see Steps).
- **⚙ Route options** panel: "Avoid highways" (replaces the highway switch;
  routing already supports it). "Avoid dirt roads" and "Top speed" (for
  example 70 km/h) are shown greyed with their arrival step noted, and come
  in Plan 4.5. More options later.

### Driving

- The layout of the older driving mockup, now violet, without the hazard
  alert, report button and mute button (spec §7.4); the reference is
  `docs/design/plan-4-4/6-driving-arrival-options.html`.
- **The toll switch sits top right, under the turn card.**
- Turn card (distance, road, lanes) with the following turn under it; speed
  and speed limit bottom left; bottom panel with arrival time, time left,
  distance, End, "Offline map" and "Trip not recorded" badges.
- Recenter button only after the driver pans away; follow mode returns on
  its own after a few seconds.

### Arrival (option A)

- A card: "You've arrived", the place, its address, trip time and distance,
  Done. Closes on its own after a while; the map goes back to browsing.

## Steps

Each step gets its own plan, written just before it starts (as 4.3a/4.3b).
Each ends with something checked on the phone with a simulated drive.

### 4.4a: first drive

- **Simulated drive (debug builds only):** a fix source that generates GPS
  fixes along the current route (speed, noise, a "wrong turn" action), as
  the viewer's drive mode does. Generated in memory, never recorded, never
  in release builds. All of 4.4a–c is checked with it over adb.
- **GPS:** `LocationManager` GPS provider (no Google services), permission
  asked when first needed. Without permission, browsing and search still
  work.
- **ffi:** `host::RoutingWorkers` and `host::NavDriver` exposed to Kotlin
  (deferred from 4.2), plus search; all off the UI and render threads; the
  ffi drains the workers' results on every notify (4.2 contract).
- **Driving screen** as designed above, with route line, puck and turn card
  in violet (style and overlay colors change in core and render-wgpu;
  reference images updated).
- A bare way to start a drive: Search, place sheet, Go (Fastest from the
  position). The real screens come in 4.4b.
- Screen kept on while driving.
- Carry-overs that block driving: the roundabout exit naming fix (`toward`,
  before the turn card), `set_overlay` cloning every route line and
  `Placer::mark_route` projecting every route point per frame (clip to the
  view).
- **No trip resume** *(my call, from privacy rule 1)*: if Android kills the
  process or the user swipes the app away, the trip is gone; nothing about
  it is ever written to storage. The foreground service (4.4c) keeps a
  running trip alive in normal use. The 5 km first-fix clamp stays as is.

### 4.4b: browsing and planning

- The bottom search sheet, menu, full search screen (rows as above,
  categories on the map), full place sheet (Directions / Go).
- Route selector: From/To editable and swappable, ⚙ options panel (Avoid
  highways), toll switch icon, Car chip, routes and cards as each route
  type finishes (spec §7.4); Start disabled when From is not "My location".
- Map taps: icon or place name to its place sheet; long-press to a point
  sheet.
- Packer and core search: places carry category id, street, house number
  and commune; new Search format version; fuzz targets; pack rebuilt.
- Core: remove `RouteType::NoTolls` and `RouteType::NoHighways`; Fastest's
  color becomes gold; the viewer follows.
- Near-identical cards merge (rule: builder's call, spec §7.4).
- Search scratch shrink after a big search (Plan 2/4.2 deferred).

### 4.4c: the rest

- Arrival card (option A).
- Trips continue in the background: foreground service (type `location`),
  notification with the next turn and distance; everything in memory.
- Day/night by sunrise and sunset computed on the device, with the manual
  override in the menu.
- About: licenses (GPL-3.0-or-later, ODbL, OpenMapTiles CC-BY, Licence
  Ouverte for BAN, OFL for Figtree, the icon set) and a generated
  third-party notices file (4.1 deferred).
- Theme cleanup from 4.1 (error banner color and contrast, status-bar icons
  in light mode, `rememberSaveable`, Figtree bold).

### Plan 4.5: stops and route options (owner: in the first real-trip version, as its own step after 4.4)

- The **+** on the route selector: stops between From and To (routing leg
  by leg, cards summing the legs, guidance announcing each stop and carrying
  on). Touches core routing (Plan 2) and drive-following (4.2).
- Start from a picked From (owner: option c, later): drive to From first,
  then on to To, as a first stop.
- Route options "Avoid dirt roads" and "Top speed".
- Then the real trip (spec §7.4 "Owner tries").

## Documentation changes (with the first commit of 4.4a)

- `CLAUDE.md` Design: navigation and brand violet; route types Fastest
  gold, Eco, Shortest, Simplest, Truck-safe; the toll switch on the driving
  screen (top right, under the turn card) and the route selector; the
  highway switch replaced by "Avoid highways" in ⚙ route options.
- `docs/design/README.md`: the same, plus links to
  `docs/design/plan-4-4/`.
- The older design files (`screens.png`, `route-colors.png`, `*.dc.html`)
  show blue navigation, the old route types and the highway switch: they
  move to `docs/design/old/` with a line saying the `plan-4-4` mockups
  replace them *(my call: kept for history, never the reference)*.
- The claude.ai mockup artifact is not updated *(my call: the chosen HTML
  mockups in the repo are the reference)*.

## Left to the builder

- Location update rates (spec: at least 1 Hz while driving, lower while
  browsing, off in the background unless a trip runs).
- Simulated drive controls on the phone (debug-only UI: speed, noise, wrong
  turn) and how the adb checks drive them.
- How long arrival stays before closing; how long before follow mode
  returns.
- The sunrise/sunset method (on device, no network).
- Card merge rule, memory budget numbers (spec §10).
- The toll switch icon (proposed in 4.4b, owner picks).
