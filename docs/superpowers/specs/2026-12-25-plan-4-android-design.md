# Plan 4: Android app, design

Date: 2026-12-25. Status: draft for approval.

Builds on §2–4 and §6–7 of
`docs/superpowers/specs/2026-12-19-v0.1-build-design.md`, the product design,
and the rules in `CLAUDE.md`. Plan 4 of 5 (map on screen → routing → search →
**Android app** → hazards).

## 1. Intent

Put Brumie on the owner's phone (Samsung Galaxy S23) and drive a real trip
with it: search a destination, pick a route, follow turn-by-turn guidance,
get rerouted after a wrong turn, arrive.

Success, in the owner's words:
- **The UI is amazing, better than Waze and Google Maps combined.** Waze's
  clean driving design, with Google Maps' richness of information on the map.
- **Fluid.** Animations and graphics are fast; the map runs at 120 Hz on
  phones that support it (the S23 does).
- **Reroutes are fast** when the driver takes a wrong turn. They must feel
  instant: routes for the wrong exits are computed in the background before
  the driver reaches the junction.
- The app's main color theme is **purple**.

## 2. Goals

- A native Android app (Kotlin + Jetpack Compose) running the Rust core
  through UniFFI (`crates/ffi`) and the map through `render-wgpu` on Vulkan.
- **Driving:** the driving screen from the mockups (turn card with distance,
  street, lanes and the following turn; speed and speed limit; toll toggle;
  bottom panel with arrival, time left, distance, end button, "Offline map"
  and "Trip not recorded" badges). Heading-up, tilted map that follows the
  car smoothly. Automatic rerouting. Arrival.
- **Drive-following logic in core** (new): match each GPS fix to the route,
  progress to the next maneuver, off-route detection, rerouting, arrival.
  Tested on desktop, and in the viewer with simulated drives.
- **Pre-computed reroutes** (decided by the owner): near a junction, routes
  for the wrong exits are computed in the background, so a wrong turn swaps
  in a ready route.
- **Renderer upgrades:** map rotation (bearing), tilt (perspective), smooth
  camera and position animation, street names along roads, place names,
  place icons, house numbers at high zoom, route line with casing, position
  puck. Shared by the viewer and the phone.
- **Browsing:** Google Maps-level detail on the map (shops, restaurants,
  fuel, parking, etc. with icons and names; street names; house numbers;
  buildings; parks). Tap a place to see its details and route to it.
- **Search, route choice** on the phone, reusing Plans 2 and 3.
- **Purple brand** (decided: option A): purple for app chrome (toggles,
  Start button, search bar accents, app icon). Navigation stays blue while
  driving. Fastest gets a new route color (it is purple today).
- **120 Hz** where the display supports it.
- Pack loading from a file on the phone, with signature status shown.
- "© OpenMapTiles" added to the attribution (deferred from Plan 1).

## 3. Non-goals (this plan)

- Hazards: no hazard alert, no report button, no relay, no feed (Plan 5).
- Voice guidance (not in v0.1). The mute button from the mockup is dropped.
- Pack downloads, the pack manager's download side, updates, base + région
  layering. Plan 4 opens one pack file chosen by the user.
- Bigger packs. The owner's test trip stays inside the Puy-de-Dôme pack
  (lon 2.38–3.99, lat 45.28–46.26; decided by the owner), so the packer
  scaling work deferred to France-scale packs stays deferred.
- iOS, Android Auto, tier 0/1 devices.
- Truck mode (the "Car" chip on the route choice screen is shown, fixed).
- Search history, favourites, recent destinations, reverse geocoding.
- Opening hours, phone numbers, ratings, photos (not in the packs).
- Any network access. The Plan 4 app has **no `INTERNET` permission**.
- Reproducible builds and the F-Droid submission itself (but nothing may
  block them later, see §5).

## 4. Anti-goals

These make the plan a failure even if the app works:

- A coordinate, query, place name tied to a search, or route appears in any
  log (logcat, stderr, panic message, crash report, test output). Kotlin
  never logs a `Location`; Rust errors crossing the FFI carry no
  coordinates.
- A trace of the trip is stored anywhere, even temporarily on disk ("Trip not
  recorded" must be true). GPS fixes live in memory only.
- A dependency on Google Play Services, Firebase, or any proprietary
  library. Location comes from `android.location.LocationManager`.
- The map stutters: dropped frames while driving or panning, a position that
  jumps once per second, labels that flicker when the map turns.
- Routing or search on the UI thread or the render thread.
- A reroute after a wrong turn that takes visibly longer than the GPS needs
  to show the turn.
- Unbounded memory: the render loop, the routing loop and the pre-computed
  reroutes all have fixed budgets.
- The GPU drawing at 120 Hz while nothing moves (battery).
- A new core crate without the owner's approval.

## 5. Constraints

- `CLAUDE.md` rules. Core stays `no_std` + `alloc`, single-threaded,
  `#![forbid(unsafe_code)]`. Threads, files, JNI and `unsafe` live in
  `crates/ffi` (std) and Kotlin.
- Approved core crates only: `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2`.
  Plan 4 needs no new core crate. Crates outside core still need a
  GPLv3-compatible license, and the owner is asked before adding a font
  rasterizer to `render-wgpu` (see §9).
- Every dependency F-Droid compatible: open source, no GMS, no proprietary
  Maven artifacts. Gradle uses only Maven Central and Google's Maven
  repository for AndroidX.
- Dev machine: 15 GB RAM, 10 cores, Arch Linux, no Android Studio installed.
  Builds run from the command line (Gradle wrapper + `cargo-ndk`). Check
  free memory before heavy builds; cap the Gradle daemon heap (about 3 GB).
- Test device: Samsung Galaxy S23 over USB (`adb`). No emulator dependency
  (Vulkan in the emulator is unreliable).
- Fonts: Figtree (SIL OFL 1.1), bundled in the app and used by both Compose
  and the map renderer. Place icons: an icon set under CC0, MIT or Apache-2.0
  (for example Maki, Temaki or Material Symbols).
- Licenses: GPL-3.0-or-later with SPDX headers, as in the rest of the repo.
- Language (decided by the owner): **French and English from day one**. All
  UI text lives in Android string resources and follows the phone's
  language. Core returns structured data only (maneuver kind, street, ref,
  exit number, distances); turn-instruction text is built in Kotlin from
  string resources. *(Where the text is built: builder-check call.)*
  The viewer stays English.

## 6. Approaches considered

**Order of work** (owner's pick: A).

| | Order | Trade-off |
|---|---|---|
| **A** | Phone skeleton first (map on the S23 at 120 Hz), then drive-following logic, then the driving view in the renderer, then the full app | Risky unknowns (Android build, wgpu on a phone, 120 Hz, UniFFI) surface first; every later step is testable on the phone at once |
| B | Logic and renderer in the desktop viewer first, the whole Android app at the end | Smoother development, but phone problems show up last, when they cost most |
| C | Everything in one long plan | Nothing works end to end until the very end |

**Where labels are drawn.** Street names, place names and icons are drawn
by `render-wgpu`, not as Compose views over the map: Compose overlays can't
stay in step with a rotating, tilted map at 120 Hz. Label placement and
collision live in core (portable, shared by viewer and phone).

**Brand color** (owner's pick: A). A: purple for the brand and app chrome,
navigation stays blue, Fastest moves to a new color. Rejected: B, purple
replacing navigation blue (Fastest must move anyway, police blue gets close
to the brand); C, Fastest's purple as the brand (brand and a route type share
a color).

**Reroute speed** (owner's pick). Computing the reroute only after leaving the
route takes up to about 1 s on long routes on desktop. Pre-computing the wrong
exits ahead of each junction makes the common case (a missed turn) instant.
Plain on-demand rerouting stays as the fallback.

## 7. Steps

Plan 4 runs as four steps. Each gets its own implementation plan, written
just before the step starts, and each ends with something the owner can try.

### 7.1 Phone skeleton

The current map (Plan 1 rendering) running on the S23, at 120 Hz, inside a
bare Compose app.

- Toolchain: Android SDK command-line tools, platform, build tools and NDK
  installed under the user's home (no root), `cargo-ndk`, the
  `aarch64-linux-android` Rust target. Documented in `CLAUDE.md` Commands.
- `android/`: Gradle project (Kotlin, Compose, Gradle wrapper). A Gradle
  task builds `crates/ffi` with `cargo-ndk` for `arm64-v8a` and packs the
  `.so` into the APK. Only arm64 in Plan 4.
- `crates/ffi` (std): UniFFI bindings (proc-macro mode) plus one small
  hand-written JNI entry point that turns an Android `Surface` into an
  `ANativeWindow` for wgpu (UniFFI can't pass a `Surface`).
- A `SurfaceView` hosts the map; Compose draws on top of it.
- Render loop: a dedicated render thread driven by `Choreographer` frame
  callbacks calls `render_frame(frame_time)` in Rust, which returns whether
  another frame is needed. No callbacks are posted while the map is still.
- 120 Hz: `Surface.setFrameRate` (API 30+) and the window's preferred
  refresh rate; verify on the S23 with a frame-time counter that it actually
  runs at 120 Hz while panning (Samsung's adaptive refresh drops to 60 Hz
  without the hint).
- Gestures: pan with fling, pinch zoom, double-tap zoom.
- Pack: the user picks a `.brumiepack` with the system file picker (Storage
  Access Framework); the app copies it into app-private storage and Rust
  memory-maps it from there. The signature is verified on open and the
  status shown ("Signed by Brumie, verified", build date, OSM and BAN
  dates; rejected packs shown with the reason).
- Signing keys (decided by the owner): **debug builds also trust the
  development key** (id 0) and show "Signed with development key" with a
  warning icon (not hazard orange). Release builds trust only
  `core::keys::TRUSTED_KEYS`, which stays free of the dev key (existing
  test). The dev-key allowance lives in `ffi`, behind a debug-only flag,
  never in core's list. The real release key is created before the first
  public release, not in Plan 4.
- Application ID: `org.brumie.app` as a placeholder. *(Builder-check call;
  must be confirmed before the first public release, since changing it later
  breaks upgrades.)*
- Attribution visible on the map ("© OpenStreetMap contributors",
  "© OpenMapTiles", "Base Adresse Nationale"); the packer string changes and
  the Clermont fixture and Puy-de-Dôme pack are rebuilt.
- Minimum Android version: API 29 (Android 10), for a dependable Vulkan
  baseline. *(Builder's call, recorded here.)*

Owner tries: install the APK, load the Puy-de-Dôme pack, pan and zoom at
120 Hz.

### 7.2 Drive-following logic

New core module `nav` (no_std, single-threaded, allocation-bounded):

- `NavSession` built from a `Route` and the request (route type, options).
- `update(fix) -> NavState`, where a fix is position, speed, bearing,
  accuracy and a monotonic time. `NavState` holds: matched position on the
  route (shape index and distance along), current and next maneuver,
  distance to the next maneuver, current speed limit (from
  `SpeedLimitSpan`), remaining distance and time, and a status: on route,
  off route, arrived.
- Map matching against the route shape, using distance, bearing and
  accuracy. Off route when the fix is consistently away from the route and
  heading elsewhere; thresholds tuned with simulated noisy drives (start
  around 30 m or the reported accuracy, whichever is larger, over 2
  consecutive fixes).
- Rerouting from the current position with the same route type and
  options, preferring roads in the direction of travel (the origin snap
  takes the bearing into account, so a reroute doesn't start with a U-turn).
- **Pre-computed reroutes:** when the car is within a few hundred metres
  (or about 15 s) of a decision point, the session lists the wrong exits
  (outgoing edges not on the route, at most a fixed number per junction) and
  asks for a route from each one to the destination. The work runs on a
  background thread in `ffi`; core only says what to compute and accepts
  the results. When matching puts the car on a wrong exit that has a ready
  route, the session switches at once, without waiting for the off-route
  threshold. Ready routes are dropped once the junction is passed. A fixed
  budget caps memory and CPU.
- **Toll toggle while driving:** the alternative (with or without tolls) is
  computed in the background when the trip starts and after each reroute,
  so the toggle also switches at once.
- Arrival: within a short distance of the destination, or past it on the
  last edge.
- Plan 2 deferred items folded in: rerouting from a forbidden origin road
  (ruling R9), U-turns refused at pack borders (`dead_end` counting edges
  into missing tiles), empty `street` on unnamed links (the turn card falls
  back to the road ref, then to the next named road, then to a plain
  instruction).
- Plan 2 deferred, search: shrink the search scratch after a big search
  (130–150 MB is too much for a phone).
- Viewer: simulated drives along the selected route (adjustable speed,
  synthetic GPS noise, a key to take a wrong turn at the next junction).
  Routing moves off the UI thread in the viewer too (Plan 2 deferred).
  Simulated drives use generated fixes only; no real trace is ever stored or
  replayed.

Owner tries: in the viewer, start a simulated drive, take a wrong turn, see
the new route appear at once.

### 7.3 Driving view in the renderer

Starts with a short design pass for map colors, before new style layers and
reference images are made: the motorway and trunk ambers (`#F2B84B`,
`#F5CB6E`, left open in Plan 1) sit too close to hazard orange and No tolls
gold, and get resolved here, day and night. *(Builder-check call: moved
before 7.4 so the style table and reference images are made once.)*

`core::view::Camera` gains bearing and pitch; `render-wgpu` draws with a
perspective projection. Everything here shows in both the viewer and the
phone.

- Rotation and tilt (pitch up to about 60°). Visible tiles come from the
  tilted view's footprint; far tiles may use a lower zoom to keep the tile
  count bounded.
- Camera animation: eased transitions for pan, zoom, rotate and tilt;
  follow mode (heading-up, tilted, zoom adapting to speed and to the
  distance to the next maneuver, as Waze and Google Maps do).
- Smooth position: the puck and camera move every frame, extrapolating
  along the route from the last fix's speed, and blend into each new fix
  instead of jumping.
- Route line in navigation blue with a casing; the part already driven is
  dimmed. Route-choice lines keep their route-type colors and time labels.
- Position puck (arrow with accuracy halo), destination pin.
- Labels: street names along roads (`transportation_name`), place names
  (`place`), place icons with names (`poi`), house numbers (`housenumber`)
  at high zoom. Placement and collision in a new core module (`labels`,
  no_std), using glyph advances handed in by the renderer. Rendering with a
  signed-distance-field glyph atlas built from Figtree, so text stays sharp
  while the map rotates, tilts and zooms. Labels fade in and out; placement
  doesn't need to run on every frame, but labels never flicker or jump
  while the map turns.
- Driving vs browsing detail: browsing shows full detail; driving shows
  street names, the route, and only places that matter on a drive (fuel,
  parking near the destination). *(Owner may adjust.)*
- Style: new layers for the above, day and night, in the existing Rust
  style table. Reserved colors stay out of base map rules (existing test).
- Reference-image tests for rotation, tilt, labels and the route line.
- Gestures on the phone: two-finger rotate, two-finger vertical drag for
  tilt, plus the 7.1 gestures.

Owner tries: on the phone, browse the map with full detail at 120 Hz; in the
viewer, a simulated drive in follow mode.

### 7.4 The full app

- **Design pass first.** Update the mockups
  (https://claude.ai/artifact/DtYVvy42cuaRj5cAQiDwfL) with: the purple brand
  shade, Fastest's new color, the browsing screen, the search screen, the
  place sheet and the arrival screen. The owner picks; `docs/design/README.md`
  and the Design section of `CLAUDE.md` are updated to match before UI code.
- Screens:
  - **Map (browsing):** map, search bar, recenter button, attribution.
  - **Search:** results as you type, ranked near the user's position (or the
    visible map area without a fix).
  - **Place sheet:** name, category, address when known, distance, "Go".
  - **Route choice:** as in the mockup (From/To, toll toggle, highway
    toggle, fixed Car chip, route lines with time labels, cards, Start).
    From defaults to the current location and can be changed to a searched
    place. Cards appear as each route type finishes, so long routes don't
    block the screen.
  - **Driving:** as in the mockup, minus the hazard alert, report button and
    mute button. Recenter button after the driver pans away; follow mode
    comes back on its own after a few seconds.
  - **Arrival.**
  - **Pack:** load a pack file, show its signature status.
  - **About:** licenses (GPL-3.0-or-later, ODbL, OpenMapTiles CC-BY,
    Licence Ouverte for BAN, OFL for Figtree, icon set license).
- Near-identical route cards merge (Plan 2 deferred: Eco and Shortest showed
  as two cards with the same time and distance). Merge rule: builder's call,
  for example routes sharing at least 95% of their length.
- Location: `LocationManager` GPS provider at the fastest rate the device
  offers (at least 1 Hz) while driving, lower while browsing, off in the
  background unless a trip is running. Permission asked when first needed;
  without it, browsing and search still work and From must be picked by
  hand.
- While driving the screen stays on. If the driver switches apps, the trip
  continues in a foreground service (type `location`) whose notification
  shows the next turn and distance; the trip and all fixes stay in memory.
- Day and night: automatic by sunrise and sunset computed on the device from
  the position and clock (nothing leaves the phone), with a manual override.
- Threading: Kotlin coroutines call blocking FFI functions on background
  dispatchers; `ffi` owns one routing worker (cancelable, serves both
  on-demand and pre-computed routes) and serializes access to core state.

Owner tries: the real trip.

## 8. Targets

- Map at the display's full refresh rate (120 Hz on the S23, frame time
  under 8.3 ms) while driving in follow mode with labels, and while panning.
  Measured with a frame-time counter (debug overlay, no coordinates).
- Wrong turn with a pre-computed route: the new route shows within one
  frame of the matching decision. Without one: the new route shows within
  1 s of the off-route decision for a route inside Puy-de-Dôme.
- Town trips: route cards in under 0.5 s. The longest Puy-de-Dôme route:
  first card under 1 s, all cards within about 3 s on the S23 (desktop
  baseline is about 1 s for all six).
- Search results update on every keystroke without visible lag.
- Memory: the app stays under a fixed, documented budget while driving
  (builder sets the number after measuring 7.1).

## 9. Questions for the owner during the plan

- Font rasterizer crate for `render-wgpu` (renderer, not core; candidates
  such as `fontdue` or `swash`, MIT/Apache). Asked when 7.3 is planned.
- The design pass in 7.4: brand purple shade and Fastest's new color, picked
  from mockups.

## 10. Left to the builder

- UniFFI version and exact API shape of `crates/ffi`; which JNI/NDK helper
  crates (license-checked).
- Off-route thresholds, the pre-computation distance and budget, the follow
  mode zoom curve, the label fade timing.
- Label placement algorithm and collision method.
- Tile footprint and level-of-detail strategy for the tilted view.
- Merge rule for near-identical route cards.
- Icon set (CC0, MIT or Apache-2.0).
- Memory budget numbers.

## 11. Calls made after the builder check

Settled by the designer, open to the owner's correction:
- Application ID placeholder `org.brumie.app` (§7.1).
- Turn-instruction text built in Kotlin, core returns structured data
  (§5).
- Map color design pass (motorway/trunk ambers) at the start of 7.3 rather
  than in 7.4.
- Dev-key status shown with a warning icon, not hazard orange (orange is
  hazards only).
