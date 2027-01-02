# Plan 4 follow-ups (measurements and deferred review findings)

Plan 4.1 ("phone skeleton") measurements on the test phone, and review
findings from its tasks that were left for later. Already fixed during the
plan, so not listed: the check-apk false pass (Task 1), dark text on the dark
window (Task 1, fixed by the Task 7 theme), dependency checks on the test
classpaths (Task 1, ruling R-C), the dead end after a failed pack pick
(Task 7), the 120 Hz vote held while the map is still, and the debug overlay
polling in the background (Task 9, ef3880f). Fixed in the final-review fix
wave: the MapView tests skipped by `cargo test --workspace`, the missing
attribution fallback on the phone and the duplicated trust check, the
blank tiles after a whole-zoom crossing (partly, see "Stutter input"), the
extra keys tried after any error, the full copy of a non-pack file, the
AGP dependency blob, the `debug` gitignore trap, the toolchain missing
from the Rust build inputs, and the host mmap SAFETY and `LoadError::Io`
comments. Everything below is still open. Delete an entry when it is fixed.

## Carry-over for Plan 4.2

- With the screen off, `idleCheck` may not run, so the 120 Hz vote stays
  raised until the screen is back on. No battery effect: the window is
  invisible meanwhile (Task 9, ruling R-K).
- The camera resets when a new pack is picked.
- Third-party license notices (Rust crates under MIT/Apache-2.0/MPL-2.0,
  JNA, the Material icon paths) are not shipped yet. Plan a generated
  notices file for 7.4's About screen.
- `check-apk.sh` runs on the debug APK only. Run it on the release APK once
  release signing exists.

## Test phone

- Galaxy S23 (SM-S911B) on an **unofficial LineageOS** build (23.2, Android
  16), with no Google Play Services. So the app already runs de-Googled
  (CLAUDE.md rule 7). Reached over wireless adb (the VM has no USB
  passthrough; the port changes on every reconnect).
- System refresh settings: `peak_refresh_rate=120.0`,
  `min_refresh_rate=120.0`. With that minimum, nothing below 120 Hz is
  possible for any app (see the idle refresh below).

## Measurements (Plan 4.1)

Debug overlay: fps · p95 frame interval · p95 time in `renderFrame` ("cpu"),
over the last 120 frames.

| Case | fps | p95 interval | cpu p95 |
|---|---|---|---|
| Clermont fixture, launch while tiles load | 108–112 | 8.3 ms | 1.2–1.4 ms |
| Clermont, pan + fling while new tiles load | 111 | **16.7 ms** | 1.3 ms |
| Puy-de-Dôme, owner check (pan, fling, pinch, double tap) | 112 | 8.3 ms | 1.2 ms |
| Puy-de-Dôme, adb swipe after the refresh fix | 118–120 | 8.3 ms | 1.5–5.2 ms |
| Puy-de-Dôme, first seconds after launch (initial tile load) | **46** | **58.4 ms** | **21.6 ms** |

- Pack transfer: the 109 MB Puy-de-Dôme pack took 47 s by `adb push` over
  Wi-Fi. The in-app copy + signature check took about 0.5 s (owner).
- Memory: app RSS about 336 MB with the Puy-de-Dôme pack mapped (owner
  check; 322 MB in a later `top`). Most of that is the mapped file. The
  memory budget (spec §8) is still to be set.
- Idle: render thread about 0 % CPU, and screenshots 2 s apart are
  identical (only the status-bar clock changes). Main thread while idle:
  7.4 % in the owner check (overlay polling 4×/s through JNA), 0.9–1.1 %
  after ef3880f (the overlay reads the stats only when a frame ran, and
  only while resumed). The coroutine timer thread adds 0.5–0.7 %. Debug
  builds only.
- Panel refresh rate (`dumpsys SurfaceFlinger` activeMode / renderRate, and
  the app's votes in `dumpsys display` / SurfaceFlinger layers):
  - Baseline, launcher idle with Brumie in the background: 120 Hz (3
    samples over 6 s), because of `min_refresh_rate=120`.
  - Before the fix (ec431cd): 120 Hz idle and moving. The app window voted
    120 Hz all the time (`preferredDisplayModeId`).
  - After the fix (ef3880f), moving: 120 Hz. The app votes
    `APP_REQUEST_BASE_MODE_REFRESH_RATE 120` and the SurfaceView layer
    requests 120 Hz.
  - After the fix, idle ≥ 2 s: no app vote at all (no `APP_REQUEST` vote,
    window `NoPreference`, no SurfaceView rate). The panel still reads
    120 Hz, set by the OS minimum, as the launcher baseline shows. With a
    lower minimum in Settings → Display, the panel should drop on its own.
    Not checked, since the phone's settings were left as they are.
- Owner: "no stutters, it is buttery smooth". Screen off / on / unlock
  brings the map back. Fling alone and pinch alone were not measured
  separately; the owner reported no stutter across pan, fling, pinch and
  double tap.

## Stutter input for 7.3 (tiles)

Plan 4.3a Task 1 (7d20338) moved tile preparation to a worker thread with an
upload time budget; Task 2 fixed the gaps below. Target: p95 under 8.3 ms for
(a) the first 5 s after opening Puy-de-Dôme, (b) pan and fling over Clermont,
(c) double taps across whole zooms; (d) day/night switch to be looked at.
Re-measured on the S23 on 2026-12-27 (head bdee7a9); results in "Plan 4.3a"
below. Numbers from Plan 4.2 for comparison:

- p95 16.7 ms during pan + fling on Clermont while new tiles load
  (`MAX_NEW_TILES_PER_FRAME = 2`): more than 5 % of frames take two vsyncs.
- Puy-de-Dôme's first seconds: 46 fps, p95 58.4 ms, cpu p95 21.6 ms.
- Fixed in Task 1 (7d20338), not re-measured: the per-frame cost of
  preparing tiles on the render thread (worker thread, 2 ms upload budget).
- Tiles at pixel ratio 2.75 are large (about 700-1400 px), so a missing
  tile shows as a big background rectangle until it is prepared. Same as
  before; the worker should shorten it (pending measurement).
- Whole-zoom crossings: a pending tile is drawn from a cached mesh of the
  same generation (same tile at another style zoom, else nearest cached
  ancestor, else cached children), clipped to the tile. Task 2: the stand-ins
  drawn in a frame are `touch`ed, so LRU no longer evicts one while it is
  still on screen. Still open: the stand-in is tessellated for the old zoom
  (the old level's detail and line widths; a parent is coarser) for those
  frames, and zooming out, the area the previous frame never showed stays
  empty for a frame or two until prepared (expected, to record on the phone).
- Day/night switch: fixed in Task 2. After a style (or pixel ratio) change
  the renderer keeps drawing the previous generation's meshes and background
  until every visible tile has a mesh of the new one, or `STYLE_SWITCH_MAX_MS`
  (1000 ms) passed, then shows the new one everywhere in one frame
  (`style_switch_shows_all_at_once`). While waiting, tiles the old generation
  never had stay background.
- `TOLERANCE_PX` flattening: fixed in Task 2. It is now in device px
  (`tessellate_tile` takes the pixel ratio, so 0.25 device px at any ratio),
  and the generation changes with the effective pixel ratio so meshes of
  another ratio are never reused.

## Android / Gradle

- `check-apk.sh` exits silently (no message) if the build-tools directory
  is missing (`ls` under pipefail), and with an empty build-tools it
  resolves a bare `aapt2` relative path (broken SDK only) (Task 1).
- `checkNoProprietaryDeps` reads configurations lazily in a provider; not
  configuration-cache friendly (Task 1).
- R8 keep rules for JNA and `org.brumie.ffi` are needed once minify is
  enabled (Task 6).
- The `UniffiBindgen` task compiles brumie-host + wgpu for the host once
  per variant (slow, RAM-heavy); a bindgen-only crate would be lighter. Its
  `rustSources` input is redundant (Task 6).
- `PackStore.install` doesn't close the opened handle if `Files.move`
  throws. `Files.move` is not `ATOMIC_MOVE`, and a stale `incoming.tmp` is
  not cleaned at startup (Task 7).
- Install progress is written from the IO thread every 64 KB chunk;
  throttle it or post it to the main thread (Task 7).
- `PackStoreTest` gaps: a second good install replacing the first, a
  stream throwing mid-copy deleting the tmp file, a stale tmp file
  (Task 7).
- JNI window registry: a window leaks when `surfaceCreated` runs after
  `quit()` (bounded at 8 pending; past the cap the map is blank until
  restart). Add `release(id)` or check `closed` before `acquire`
  (Task 8).
- `MapLifecycleTest` asserts neither that `cameraZoom` is unchanged nor
  that a real re-attach happened (Task 8).
- Gestures: a system cancel (`onCancelPointerInput`) is treated as a
  release, so it can fling or count as a tap. There is no slop before a
  pinch starts (Task 9).
- The refresh vote ramps up at the first pointer down; the actual mode
  switch latency was not measured (the phone's minimum is 120 Hz)
  (Task 9, ruling R-K).

## ffi / render

- One repeated frame at fling start: after drag frames (which return
  false), `previous_frame_nanos` is reset, so the fling's first step has
  dt = 0. An 8 ms hitch when the release lands one frame after the last
  move. A proper fix needs the time of the last touch event, not the last
  frame (Task 9).
- `animate_zoom_by` doesn't validate the anchor (NaN moves the center to
  0.5, 0.5); `Motion::zoom_by` has the same gap, harmless because
  `clamp_unit` maps NaN to 0.5 (Tasks 5, 9).
- Input queue: the pan applied after a clamped zoom uses the requested
  scale (sub-pixel error at the zoom limits). Worth a doc note (Task 9).
- The "cpu" stat is wall time in `render_frame`, including any wait for a
  swapchain texture (Fifo) (Task 9).
- `tile_budget` test's center-pixel check may be trivially true (Task 8).

## core

- `fling_travels_v_tau` uses exact f32 equality on dy (Task 5).
- The viewer camera's `pixel_ratio` starts at 1.0 until the first redraw,
  so input before the first frame uses ratio 1 (Task 4).

## UI / design

- Figtree is a variable font registered as a single `Font()`; bold needs
  variation settings later (Task 1).
- Error banner uses M3 `errorContainer` red (the design reserves red for
  closures and restrictions), the Dismiss label has low contrast, and the
  banner is not a live region (TalkBack). Settle in the 7.4 theme pass
  (Task 7).
- Error and progress state use `remember`, not `rememberSaveable`
  (Task 7).
- Status-bar icons are white in light mode (Task 8).
- The frame stats overlay sits at the end of the "Change map pack" row,
  under the status chip (the chip is about 87 % of the screen width) (Task 9).
- `testdata/README.md` repeats the OpenMapTiles credit (lines 3–4 and 16)
  (Task 2).

## Rulings made during execution

Decisions taken on the owner's behalf while running the plan, with the
cost if each turns out wrong.

- R-A: without a surface, `render_frame` still steps the motion and
  returns whether it is active; it draws nothing. Cost: the render thread
  may tick a few frames without a surface during a fling, harmless.
- R-B: SDK cmdline-tools pinned at 22.0, because 23+ replaces `sdkmanager`
  with "Android CLI", which collects usage metrics by default. Never
  install `cmdline-tools;latest`. Cost: an older sdkmanager may not know
  the newest package formats.
- R-C: the no-proprietary-dependency check also covers the androidTest and
  unit-test classpaths. Cost: tiny.
- R-D (superseded in the final-review fix wave): `rejects_truncated` ran
  only with `dev-key` (without it, core checks the key id before bounds).
  It now opens the fixture with a test-only dev key, like
  `rejects_tampered` and the MapView tests, so the plain workspace suite
  runs it. Only `opens_fixture_with_dev_key` and
  `rejects_dev_key_without_feature` depend on the feature. Cost: none.
- R-E: **accepted by the owner (2026-12-25), for testing only.** junit 4.13.2 (EPL-1.0, not GPL-compatible)
  comes both through androidx.test and as a direct
  `testImplementation(libs.junit)` (Task 7, the JVM unit tests). It is on
  the test classpaths only and is never in the app APK or shipped by
  F-Droid. The license rule in CLAUDE.md now states this exception.
- R-F: Task 7 theme = Material 3 baseline light/dark schemes, dark
  background #111418, no dynamic color. Cost: colors are retuned in 7.4
  anyway.
- R-G: the Task 7 phone check was driven over adb (uiautomator, per-app
  locale), never by changing the owner's phone settings. Cost: none.
- R-H: phone checks never lock the owner's phone (no KEYCODE_POWER: the PIN
  can't be entered over adb). Screen off/on moved to the owner check.
  Cost: one lifecycle path verified a task later.
- R-I: gesture methods and `frame_stats` never take the render lock; they
  use a separate input queue and stats mutex, so the UI thread never waits
  for a vsync. Cost: a small refactor.
- R-J: Task 9 landed as a code commit before the owner check and a docs
  commit after it. Cost: one extra commit.
- R-K: the 120 Hz request (window preferred mode + `Surface.setFrameRate`)
  is raised only while the map moves (from the first pointer down) and
  cleared 500 ms after the last frame. Cost: a mode switch may lag a few
  frames at gesture start on phones whose minimum is lower.

## Plan 4.2 (drive-following)

Owner check (Task 10, 2026-12-26): the owner ran the viewer drive mode on
`data/puy-de-dome.brumiepack` and said "it works". Phone check of Task 1
(render thread survives panics/GPU errors): app installs and runs on the
S23, pan and zoom fine at 118 fps, p95 8.3 ms, no `BrumieRender` error lines.

### Measurements (Plan 4.2, simulated GPS)

Measured 2026-12-26 with simulated GPS (owner's request), after the two-fix
switch (an instant switch needs two consecutive fixes on the same ready
route), release build, `cargo test -p brumie-viewer --release -- --ignored
measure_simulated_drives --nocapture` (crates/viewer/src/measure.rs; ~27 s).
Real-drive numbers come from the phone in Plan 4.4.

Routes: town 3.7 km (inside Clermont-Ferrand), long 44.3 km (Clermont-Ferrand
to Le Mont-Dore). Simulated time in 1 s steps; the car waits for a reroute
after 3 s, and each simulated second lasts at least a wall second while the
toll alternative or the next junction's wrong exits are still being
computed, so "ready at the junction" reflects a real drive's timing. Each
`w`/`W` takes an exit no earlier press took.

| Drive | GPS | Arrive (sim s) | False off-route | Switches (instant) |
|---|---|---|---|---|
| town | Clean | 439 | 0 | 0 (0) |
| town | Normal | 440 | 0 | 0 (0) |
| town | Poor | 439 | 1 | 1 (0) |
| long | Clean | 2441 | 0 | 0 (0) |
| long | Normal | 2441 | 0 | 0 (0) |
| long | Poor | 2453 | 0 | 1 (1) |

Missed turns (`w`, Normal GPS, 10 per route): a ready route existed at the
junction 10/10 times on both routes (including right after a reroute);
instant switch 6/10 on both; the other 4 needed an urgent reroute although a
ready route existed (the simulated car goes straight on after the wrong exit,
and leaves the ready route where it turns). Urgent reroute ms min/median/max:
town 21 / 31 / 35, long 74 / 79 / 88.

Turn-offs (`W`, Normal GPS, 5 per route): town 5 urgent, 16 / 21 / 28 ms;
long 2 urgent (70 / 77 / 77 ms), 2 instant switches, 1 back on the route.

Scratch labels kept after a job, peak: urgent 65 536, background 65 536
(`SCRATCH_KEEP_LABELS`; `scratch_label_capacities` reports what is kept after
the shrink, not the peak inside a search).

Finding: with Poor GPS (15 m noise, a 50 m jump one fix in 15) and no wrong
turn, the previous run (one-fix switch) switched instantly to a wrong exit's
ready route 4 times (town) and 3 times (long), arriving at 459 s and 2753 s.
After the two-fix switch: none on the town drive (its one switch is the
urgent reroute after its one false off-route) and 1 on the long drive,
arriving at 439 s and 2453 s (2441 s with Normal GPS). Missed turns still
switch instantly 6/10 times on both routes, as before. A false instant
switch is not in the false off-route column: it never passes through
Rerouting. A real car would stay on its road and go off route from the
wrong route, then reroute back.

Wrong way near the route (owner decision 2026-12-26): ruling B stops the
match from sliding back when the heading points back along the route, so a
U-turn or the opposite carriageway goes off route under the distance AND
heading rule after about 40 m plus 3 fixes (~6 s at 50 km/h). Option C
chosen: beyond 150 m from the route a fix is away whatever its heading
(design note amended). Option A (heading alone) declined.

Deferred findings (can wait):
- ffi: no back-off on repeated fatal GPU errors; `recover_device` and a real
  device loss have no automated test (lavapipe can't provoke one).
- core routing: (fixed in Plan 4.4a: `toward` now searches past the exit
  road of a roundabout); `origin_heading` has no one-way-trap avoidance
  and measures its window from the nearest allowed road;
  `ESCAPE_COST_FACTOR = 10` is a tunable (how far a No tolls reroute may
  stay on a toll road).
- core nav: a first fix more than 5 km along the route matches at the 5 km
  clamp (needed for resume after relaunch in 7.4); `RouteLine` copies the
  route shape (tier 0 memory); a `NoTolls` trip still computes an identical
  toll alternative (battery; owner ruling); unknown speed gives a 450 m
  junction lead; a car turning round on one leg of a hairpin may match the
  parallel leg; no hairpin test.
- host: results queue is unbounded (the host must drain on every notify:
  a contract for the 4.4 ffi); the junction exit loop doesn't check
  shutdown; a running Choices search delays an urgent reroute (no
  pre-emption).
- viewer: redraw keeps running when the simulated car stops before
  Arrived; a surface Timeout/Occluded stops the drive loop until input;
  right-click/search still compute route choices during a drive.
- Follow-ups review (2026-12-26): the measuring harness
  (`crates/viewer/src/measure.rs`) copies about 60 lines of `Drive::key` /
  `follow` (drift risk: share a helper), has no overall wall-time cap, and
  its per-drive generation offset can be skewed by a late result of the
  previous drive (timing only); its scratch figure is the keep cap, not an
  in-search peak. Two-fix switch: no regression test yet for a no-heading
  fix between two qualifying fixes, for held fixes neither counting nor
  clearing, or for `drop_ready` clearing the candidate (mutation-checked
  only); a reroute queued by the first qualifying fix is superseded by the
  switch on the second (untested). Poor GPS still gave one false instant
  switch on the long drive (two noisy fixes in a row on a wrong exit).
- Plan deviation confirmed by the owner (2026-12-26): the ffi wrapper of
  the routing workers and `NavDriver` is built in Plan 4.4.

Rulings made during Plan 4.2 execution (owner may revisit):
- R4.2-1 Escaping a forbidden origin road costs ×10 on forbidden edges.
- R4.2-2 `origin_heading`'s dead-end check ignores the node behind the car.
- R4.2-3 Arrival rule 1 needs the fix within max(40 m, accuracy) of the
  route; rule 2 (past the end, within 100 m of the end point) applies even
  to fixes that are off route (car stopped or turned in past the end).
- R4.2-4 The first fix matches in [0, 5 km] of the route.
- R4.2-5 An off-route fix doesn't move the match ("last good match").
- R4.2-6 Every nav job carries a `seq`; reroute and toll-alternative
  results are accepted only for the outstanding `seq`.
- R4.2-7 The toll toggle switches to the kept alternative only when the
  last fix lies on it; otherwise it asks for a forced reroute, which on
  failure reverts the toggle and restores the route's options.
- R4.2-8 Matching doesn't reach behind the last match when the heading
  points back along the route (ruling B above).

## Plan 4.3a (camera and driving view)

Owner check, all **pending owner check** (nothing below has been tried by
the owner yet; no result is recorded). The viewer was built in release but
not run by the implementer (no way to see the window).

Viewer (`cargo run --release -p brumie-viewer -- data/puy-de-dome.brumiepack --key keys/dev.pub --key-id 0`,
simulated drive with `d`):
- Follow mode on at drive start: puck low on the screen, heading up, tilted
  to 50°; the camera glides in rather than snapping. Pending owner check.
- The puck glides with no jumps at 1 Hz fixes (also at higher time speeds,
  `+`). Pending owner check.
- The driven part of the route turns grey behind the puck (trail), the rest
  stays navigation blue with its casing. Pending owner check.
- Rotate `q`/`e` (±15°), tilt `r`/`f` (±10°), `x` north up and flat: eased,
  and they turn follow mode off. Pending owner check.
- Shift + left drag: horizontal rotates (0.25° per px, dragging right turns
  the map clockwise, so the bearing decreases), vertical tilts (up = more).
  Pending owner check.
- `c` comes back to follow mode (glides in); any drag or wheel turns it off.
  Pending owner check.
- Night mode `n` while driving (trail and casing colors). Pending owner check.
- Missed turn `w`: puck leaves the route, reroute, follow continues.
  Pending owner check.

Fixed in Plan 4.3b (Task 1): the puck snapped (usually a few metres) when it
rejoined the route from off-route and on a reroute. `Glide` now keeps a
decaying display offset (position and heading), and the viewer builds the new
route's `Glide` with `Glide::continue_from`. The final whole-branch review also
left some minors marked "can wait".

Phone, measured by Claude over wireless adb on 2026-12-27 (debug build of
bdee7a9, Puy-de-Dôme pack, night mode unless noted). Not yet tried by hand by
the owner.

How: one-finger gestures with `input swipe` / `input tap`; two-finger gestures
through a virtual touchscreen made with the system `uinput` tool (JSON
register + inject, 8 ms steps; writing to `/dev/input/event8` is blocked by
SELinux). Frame times from SurfaceFlinger present timestamps of the map's
SurfaceView layer (`dumpsys SurfaceFlinger --latency`, sampled every 0.2 s on
the device, since it keeps only 64 frames). "Late" = interval over 1.5 vsync.
The overlay's p95 is not used for motion: with the worker, frames drawn when
a tile arrives after the camera stopped (no motion on screen) count as long
intervals up to the 100 ms reset.

- Rotate with two fingers: works, the map turns with the fingers (60°
  clockwise finger twist turned the map about 60° clockwise). 79 intervals,
  1 late (the first frame).
- Tilt: two fingers up tilts (up = more), stops at 60°; two fingers down
  flattens. 84 intervals, 1 late (first frame). At the 60° stop the camera
  no longer changes, so frames are skipped (not jank).
- Pinch with a ±6° twist (under the 8° gate): zooms, no rotation (bearing
  unchanged by eye, out and back in). 81 and 79 intervals, 1 late each (first
  frame).
- Pan and fling at 60° tilt, rotated 60°: 3 pans, 531 intervals, 10 late
  (1.9 %, max 41.7 ms), p95 8.3 ms. 3 flings, 591 intervals, 2 late, p95
  8.3 ms. No holes seen afterwards; far tiles show the lower LOD.
- 120 Hz: SurfaceFlinger period 8.33 ms; overlay 108–120 fps while moving.
- (b) Pan and fling over Clermont, flat: slow pans 266 + 383 intervals, 4 + 9
  late (1.5 % and 2.3 %, max 25 ms), p95 8.3 ms. Flings 414 intervals, 2
  late, p95 8.3 ms. Plan 4.2 was p95 16.7 ms.
- (c) Double taps (0.35 s ease): 5 measured. p95 8.3 ms in 3, 16.7 ms in 2.
  Each has the first frame late (loop waking from idle) and 1–4 late frames
  at 270–360 ms, the end of the ease, when the new zoom's tiles arrive (one
  92 ms gap after the ease ended). Worth a look by hand: a hitch at the end of
  the zoom, if visible.
- (a) First seconds after opening: SurfaceFlinger has no history for the new
  layer, so overlay only, 3 launches: 40–48 fps, p95 50.1–58.4 ms, cpu
  2.8–4.2 ms (Plan 4.2: 46 fps, p95 58.4 ms, cpu 21.6 ms). The render thread
  is no longer busy (cpu p95 down about 5×); the long intervals are waits for
  the worker while nothing moves. Screen recording: the map appears about
  1.4 s after the tap (splash included) and fills tile by tile within about
  0.17 s. Target "p95 under 8.3 ms" is not met by the overlay figure, which
  no longer measures stutter here.
- (d) Day/night (`cmd uimode night no/yes`, restored to night): the whole
  map switches in the same frames, no tile-by-tile patchwork. The change is
  a crossfade over about 0.1 s of the whole window, status bar included
  (system or activity recreation, not the renderer).
- Pack edge: the straight empty edges south and east are the pack's
  rectangle (`BOUNDS` 2.38,45.28,3.99,46.26), not missing tiles.

Tuning asks (zoom curve, widths, constants) go here once the owner has
tried it; they are follow-up commits, not a re-plan.

## Plan 4.3b (labels)

Built on branch `plan-4-3b-labels` (9 tasks, subagent-driven, every task
reviewed). Atlas: Clermont fixture 264 glyphs, 804 kern pairs, 1024×320;
Puy-de-Dôme 314 glyphs, 1014 kern pairs, 1024×384 (155 KB). The only char
without a Figtree glyph in Puy-de-Dôme is U+200B, which extraction drops.

Phone, measured by Claude over wireless adb on 2026-12-27 (debug build of
1f0af46, Puy-de-Dôme pack rebuilt with the atlas, night mode, Browsing
detail). Same method as Plan 4.3a (SurfaceFlinger present times of the map
SurfaceView; "late" = over 1.5 vsync; two-finger gestures through `uinput`).

- Labels show at every zoom: cities and road numbers at région zoom,
  neighbourhoods (uppercase, spaced), road numbers along their roads and
  street names along curves in Clermont, POI icons with names at street level.
- Pans over Clermont at street level: 943 intervals, 0 late, p95 8.3 ms.
- Flings: 837 intervals, 2 late (0.2 %, max 16.7 ms), p95 8.3 ms.
- Rotate 60° with two fingers: 176 intervals, 1 late (first frame,
  83 ms), p95 8.3 ms. Tilt to 60°: 190 intervals, 2 late, p95 8.3 ms.
  Tilted, far labels are smaller and fade into the haze.
- Label placement time (overlay): 0.4 ms at région zoom, 2.7 ms at city
  zoom, 5.8 ms p95 at street level with many POIs (cpu p95 6.4 ms, still
  120 fps).
- Battery: with the map still, the newest SurfaceFlinger frame did not
  change over 3 s, so frames stop once fades end.
- No flicker seen while rotating in screenshots, and no label drawn over
  another.

Seen on the phone, for the owner's tuning pass:
- Labels draw under the screen's chrome: the dev-key banner, "Change map
  pack", the stats overlay, the attribution and the status bar (for example
  "Marsat" under "Change map pack"). The UI's covered rects could be passed
  to the Placer as marker boxes.
- Road numbers with several refs show raw: "A 71;A 89". Split on `;` (show
  the first, or "A 71 / A 89").
- Browsing at street level is crowded with unnamed parking discs (dozens on
  screen). Options: hide unnamed parking while browsing below z17, or lower
  parking's priority.
- Two neighbouring labels can read as one ("Beauregard-l'Évêque Rue des
  Gravières"): collision padding is 2 px.
- The Clermont-Ferrand city label is absent at z12-13 over the city.
- Parking disc `#3D63C9` is close to police blue (plan writer's call).

Final whole-branch review (2026-12-27): ready to merge, no Critical or
Important findings. It could not reproduce the missing Clermont-Ferrand label
in core (placed at z11.5-14 in a probe); likely under the chrome or stats
overlay: re-check with the overlay hidden.

Carry-overs (not blocking):
- Before France-wide pack builds: a glyph outside the atlas record limits
  fails the whole pack build (`crates/packer/src/atlas.rs`); skip it and list
  it in the stats instead.
- ~~Before phone driving (4.4): `set_overlay` clones every avoided route line
  each call and `Placer::mark_route` projects every route point each frame;
  clip routes to the view first.~~ Fixed in Plan 4.4a Task 4: `DriveView`
  projects the route once per generation and its overlay holds only the runs
  near the view (`clip_runs`).
- The frame cap (`MAX_FRAME_CANDIDATES`) fills nearest tile first, not by
  priority: at z14 over Clermont 2 474 candidates had anchors on screen, so
  the farthest tiles can lose labels at the edges. Merge tiles by priority.
- A hostile tile could still keep about 2 MB of line points (signed packs
  only); a per-tile point budget would close it.
- Halo wider than the SDF spread fills the quad (`render-wgpu/src/text.rs`);
  unreachable with the current palette, guard it when themes arrive.
- Smaller deferred items from the task reviews: the viewer overwrites the
  drawn pose with `None` before the first fix; the day/night label palette is
  picked by comparing backgrounds (`style.rs`); rank sorts before the
  distance to a shown label; stand-in candidates are cloned per frame;
  vanished candidates pop out without a fade; the zoom-crossing and tilted
  reference tests are loose; the `reference.rs` doc names Rue Gonod for
  Boulevard Lafayette.

Rulings made during execution (owner can revert any):
- Root `Cargo.toml` gets dev `opt-level = 3` for brumie-packer, rustybuzz
  and ttf-parser (debug atlas builds took 11 s; workspace tests 2 min → 1 min).
- Label line geometry is shared per piece (`Arc<[WorldPoint]>`) instead of
  copied per anchor, and `Geom::Line` carries its tile zoom `z`.
- Extraction also drops zero-width and format characters (U+200B etc.).
- All label px constants are logical px times the pixel ratio.
- The Placer keeps a shown label against grazing neighbours (collision
  hysteresis: its boxes are shrunk by the padding), not in the plan.
- Empty-text keys (unnamed fuel/parking) are exempt from the repeat rule.
- Line labels' off-screen check lives in the Placer, not `layout_line`.

Owner check, viewer drive (2026-12-27), three asks, all fixed on the branch:
- Parking icons flashed at some zooms. Cause: unnamed parkings shared one
  label key, so a blocked parking took over a shown one's fade every frame
  (stuck at 5 % opacity, fades never ended, frame loop never idled: also a
  battery bug). POI keys now include the feature id (f576528). A probe on
  the Puy-de-Dôme pack now settles at every zoom 13-18.
- The puck slowed down and sped up as if the GPS were poor. Cause (from
  Plan 4.3a): on the route the puck chased each 1 Hz fix within 0.25 s and
  never moved backward, so 5 m of position noise gave stop-and-go (12.7 %
  of frames under half speed). It now moves at the fix speed and corrects
  the position over 2 s (74583b4): 0 % under half speed.
- Follow mode was too far: 0.5 zoom closer at every speed (owner's choice).

Phone by hand: pending.

Tuning pass (2026-12-27, branch `tuning-4-3b`), from the phone list above:
- Road numbers: OSM `;` lists read "A 71 / A 89" (owner's choice): two at
  most, duplicates once, the first alone if the joined text passes 64 chars.
- Unnamed parkings: browsing shows them from z17 on (owner's choice);
  named parkings and driving unchanged.
- Collision padding 2 → 4 px a side (Claude's call): labels at least 8 px
  apart.
- UI chrome: the status bar, pack chip, "Change map pack", frame stats,
  error banner and attribution report their bounds (`CoveredAreas`,
  `MapView::set_covered_rects`); the renderer adds them to the puck and pin
  as Placer markers (14 UI boxes at most).
- Missing Clermont-Ferrand: reproduced on the phone at région zoom after a
  pan (Cournon-d'Auvergne shown instead). Cause: City and Town share
  priority 0 and shown labels sort first, so the town, shown while the city
  was under the UI, kept the spot for good. A first fix (rank before
  "shown", 3a0d885) was replaced after the owner's rule: labels must not
  disappear while zooming in or panning. Now (2265ef4): shown labels sort
  first again (nothing new pushes one out; they go when they leave the
  screen, get covered, or meet another shown label while zooming out), and
  a place, POI or house number hidden only by the UI (`PlaceInput::covered`)
  or by the screen edge (anchors up to 128 px off screen are laid out for
  this) keeps its spot, so a lesser neighbour can't take it. What the puck or
  pin covers holds nothing (the pin never moves off it); street names never
  hold a spot (a first try reserved a cut street name and changed the
  driving reference image). Still-frame reference images are unchanged.
- Known limit: a city coming into view from beyond 128 px past the edge,
  onto a town already shown, stays hidden until the town leaves the screen.
- Phone check (S23, debug build of 3a0d885, before the rework above): labels stop at the chrome's
  edge; Clermont-Ferrand shows after the same pan and at z12 and z16-17;
  z16 shows only the named parking, z17 adds the unnamed ones.
- Not seen on screen yet: a shared-ref stretch ("A 71 / A 89"), covered
  by the unit test only.

Owner's hands-on check of the tuning pass (2026-12-27), two asks:
- Text faded out near the screen borders. Now (fcd2b3e) a label already
  shown slides past the edge, cut by it, while its anchor is up to 128 px
  off screen; a new label still shows only once it fits (a first try let
  cut labels win the repeat slot: "evard Lafayette" instead of the whole
  name, and house numbers next to the pin lost to same-numbered ones off
  screen). Still-frame reference images unchanged.
- POIs: nothing before z14, then all at once. Cause: OpenMapTiles puts
  POIs in z14 tiles only (the Clermont z14 tile holds ~2 600), and its
  rank favours bus stops and public places. Fixes:
  - app (1847db5): POIs show by rank as the zoom grows, rank ≤
    2^(1.5·(z−14)), at least 1 (1 up to z14, 2 at z15, 8 at z16, 22 at
    z17, 64 at z18);
  - packer (dec1c2d, 34c0890): re-ranks every z14 tile's POIs per 6×6
    cell, everyday classes first (fuel, grocery, pharmacy, restaurant,
    bakery, parking, then other named places, then unnamed; OpenMapTiles'
    rank breaks ties), and lifts the best everyday POI per cell into z13
    (from the four z14 children) and z12 (from the z13 picks) with rank 1.
    `wrap`/`build` do it before signing; `lift-pois` re-signs an existing
    pack and is idempotent. Puy-de-Dôme: 2293 z14 tiles re-ranked, 1048
    POIs into 431 z13 tiles, 775 into 219 z12 tiles, 4 s, pack +0.5 MB.
    Lifted pack: data/puy-de-dome.lifted.brumiepack (dev key); the old one
    is kept.
  - Core under the `write` feature (packer only): the PMTiles writer now
    keeps header fields and metadata and shares identical tiles;
    `PmTiles::metadata`; the MVT encoder; `labels::poi_class` is public.
  - Headless renders over Clermont: z12.5 a few fuel stations, a Lidl, a
    restaurant; z13.5 supermarkets; z14.5 shops and the first restaurants;
    z15.5 pharmacies, restaurants, shops. Bus stops only from z14 on.
- Open for the owner: the class order (fuel first) makes z13 mostly
  supermarkets; bus/tram stops still show from z14 (product question from
  Plan 3).

Owner's second hands-on check (2026-12-27), on the lifted pack: class order
OK; two asks, fixed in f16da0d:
- Icons still faded near the borders. Causes: a shown label was kept only
  while its anchor (the icon) was within 128 px past the edge, so a POI's
  name still on screen faded with it; and the 2048-candidate frame cap
  (nearest tile first) dropped edge tiles' labels at street level. Now a
  shown label stays while any part of it is on screen (anchors up to
  512 px off screen are laid out), and the cap never drops a shown label.
- A POI (Pharmacie Psaltis) vanished when a place name came in, until
  zoomed far in. Now three collision layers: place names (keep clear of
  each other and of street names, drawn on top), street names (clear of
  everything), icons (POIs and house numbers: clear of street names and
  each other, not of place names). A first try with two layers put street
  names under place names (text under text) and was dropped.
- House numbers are exempt from the repeat rule (equal numbers on two
  streets both show).
- Still-frame reference images unchanged.
- Owner (after this round): "a lot better". Later ask, not done: still show
  some things when zoomed far out (today the packer lifts POIs to z12 only,
  and below that the tiles hold places and roads). Candidates: lift the
  best POIs further (z11-z10, coarser grid), or other low-zoom content.

## Plan 4.4a (first drive)

Built on branch `plan-4-4a-first-drive` (Tasks 1-10, subagent-driven, every
task reviewed, then a final review and its fix pass, rulings R7-R9). Checked on
the phone in two parts on 2026-12-29: real GPS on a924c2a, then the simulated
drive and the measurements on bfda9d5. The drive works. Three bugs were
found (fixed since, see below), and a short list is still to check.

Real GPS and permission, over wireless adb (debug build of a924c2a, lifted
Puy-de-Dôme pack, night, portrait):

- Instrumented tests: 4 of 4 pass, `DriveFlowTest` included (again on the final
  code, 41a9916).
- Search field: `imeOptions=0x3000006`, so the "no personalized learning" bit
  (`0x1000000`) is set.
- First Go without permission: Android's location prompt shows. After "Don't
  allow", the place sheet says "Allow location to start a trip." and the
  next Go asks again.
- After "While using the app": "Waiting for GPS position", then a fix after
  about 16 s (one try). Go then planned a route from it and opened the driving
  screen. Standing still, the trip kept running and End went back to browsing.
  Map not looked at, on purpose: it showed a real position.
- `logcat` for that run: 47 lines from the app's process, none with a
  coordinate, the search query or the picked place's name. The names of the
  roads on the real route were not searched for. `uiautomator dump`, used by
  the check itself, does write screen texts to `logcat` under its own process:
  leave its lines out of this check, and clear the log afterwards.

Simulated drive, over wireless adb (debug build of bfda9d5, same pack, routes of
4 to 83 km, GPS normal unless noted):

- Night and day: violet route with casing, puck and pin, grey trail, turn card,
  then chip, lanes, speed and limit, arrival time, badges. The route line runs
  to the horizon and to the pin: no cut far end seen in the follow view.
- Toll switch both ways: 37 min with tolls, 43-44 min without. The setting is
  kept after End for the next Go.
- After a pan the recenter button shows, and follow mode is back about 8 s
  later (seen on video); the button itself goes back at once.
- Wrong turn: a new route each time. Reroute shown: 0 ms when the wrong exit was
  prepared, 10 ms once at ×16, 56 ms for a toll switch.
- Arrival at ×8 and at ×16: "You have arrived", pin under the puck. End goes
  back to browsing, north-up and flat.
- Tunnel at ×1 and ×16: "Waiting for GPS position", a dash for the speed, no
  then chip, then back to normal with the next fix.
- Home for a bit over a minute and back: the trip had gone on.
- French and rotation mid-trip: the trip goes on, all app texts change.
- The attribution does not touch the puck, in portrait or landscape.
- `logcat` of a simulated trip: 56 lines from the app, no coordinate, query or
  place name. No crash.

Refresh rate: this phone's settings pin the display to 120 Hz (minimum and peak
both 120), so the panel's real rate can't show the fix. Read instead: the app's
own request (`preferredDisplayMode` of its window). It is set while driving,
dropped within about 0.5 s of the puck stopping in a tunnel, stays off but for
one short return when the card changes, and is set again with the next fix.
After arrival it is dropped too. The car stood on a motorway 2.9 km or more
before its exit (Tunnel) and at the destination (Poor, Normal). In both cases no
fix arrives while it stands: the simulator can't make a car stand still with
live fixes, near a turn or elsewhere.

Measurements (SurfaceFlinger present times of the map layer, as in Plan 4.3b;
night, portrait, follow mode with labels; "late" = over 1.5 vsync):

| Run | Frames | p95 | Late | Longest |
|---|---|---|---|---|
| ×1, 75 s | 9 042 | 8.3 ms | 0 | 9.5 ms |
| ×1, 122 s, no touch | 14 593 | 8.3 ms | 4 (0.03 %) | 16.7 ms |
| ×8, 62 s | 7 474 | 8.3 ms | 3 (0.04 %) | 16.7 ms |

- Idle: after arrival the newest frame did not change over about 3.5 s.
- **Memory budget figure for 4.4 (spec §8): 261 MB PSS**, the highest of four
  readings while driving (252 to 261 MB; debug build, Puy-de-Dôme pack).
- Screen: on after 2 min without a touch. The phone's own timeout is 30 min, so
  the proof is the window's `KEEP_SCREEN_ON` flag, set during a trip and gone
  after End.

Bugs found, fixed on 2026-12-30 (branch `fix-plan-4-4a-bugs`):
- Day: the status bar's icons stayed white on the light map. `enableEdgeToEdge`
  now runs once in `onCreate` with a style that reads day or night itself: the
  library keeps the first style and applies it again on every configuration
  change. Checked on the phone: day and night, live switches, both landscapes.
  Not checked: Android 14 and older, where the app now also draws behind the
  system bars.
- Landscape: the panels share a column on the left and the car sits in the
  middle of the map beside it (owner's choice). `FollowCamera::set_puck_x`
  places it and turns the view a little, so the road ahead still goes straight
  up; the arrow follows. Speed, limit and attribution are at the bottom of the
  map, the badges are left out, and the road is one line when lanes show.
  Checked on the phone by day and by night, with and without lanes.
- Debug simulator: after a wrong turn that came back onto the route, no new
  route came and the car stopped for good. It now goes on along its route, in
  the viewer too. Desktop test; on the phone an ordinary wrong turn gave a new
  route (47 ms), that rare case did not come up.

Still to check on the phone:
- The refresh rate request while standing still with live fixes, also near a
  turn (jitter no longer moves the zoom since Plan 4.4b, Task 12): needs real
  GPS. And its return on a
  touch.
- Go with location off, approximate location only, Go after the phone slept
  for over 30 s, the 1 s and 5 s GPS intervals.
- A font size change or a keyboard mid-trip, large font, pack change.

Rulings made during execution (owner can revert any):
- R1: `crates/host` has a `test-gate` feature exposing the workers' test gate,
  so that ffi tests can hold a routing job.
- R2: `Navigator::close` is `shutdown()` in Kotlin (UniFFI already generates
  `close()`).
- R3: a fix older than 30 s counts as no position: Go says so. A running trip
  is not affected.
- R4: the app calls `recenter()` after starting a trip, since a new trip over
  a running one does not go back to follow mode by itself.
- R5: the search field asks the keyboard not to learn and opts out of
  autofill. It is a request: a keyboard may ignore it.
- R6: a Rust panic is caught in `NavSession`, so its text does not reach
  `logcat`; `DriveFlowTest` waits for a real turn distance.
- R7: the final review ran before the simulated drive and the measurements,
  because the phone was not available. Bugs the phone shows get their own fix.
- R8: without a usable fix for 5 s a trip has lost its GPS: no speed, and the
  card says "Waiting for GPS position". A fix less precise than 50 m is not
  usable. The time and distance left and the speed limit stay as they were.
- R9: the age of a fix is also judged on Android's clock, which goes on while
  the phone sleeps.
- R10: with the GPS lost, the bottom panel and the limit disc keep their last
  values: only the live speed and the turn distance would mislead.
- R11: a polled frame asks for 120 Hz only from the second wanted frame in a
  row, or each 1 Hz fix would raise the rate at a standstill.
- R12: the zoom moving with GPS jitter near a turn waits for 4.4b (battery only,
  nothing wrong on screen).
- The "missed turn" test uses maneuver 3 and a 600 s window: the fixture's
  first turn only has a 30 m dead end to miss it into.
- French keeps "Serrez à gauche/droite", the usual GPS wording.
- The turn before the destination says "Destination"; "You have arrived" is
  for the arrival only.

Carry-overs (not blocking).

For 4.4b:
- When the car is stopped within 300 m of a turn, GPS jitter still moves
  `distance_to_maneuver_m`, so the follow zoom eases and the display goes to its
  fast rate part of the time (measured on the desktop with jitter along the
  route, 55 m before a turn: ±1 m 1 %, ±2 m 3 %, ±3 m 11 %, ±5 m 50 % of the
  time; none without jitter): fixed (Plan 4.4b, Task 12). The distance is held
  together with the puck.
- Starting a trip on a route from another pack answers "no route", which
  misleads.
- A toll toggle whose reroute failed went back silently: fixed (Plan 4.4b,
  Task 12). The driving screen says so for 4 s.
- French "Tournez fortement" was stiff: fixed (Plan 4.4b, Task 9). Exits past the 20th
  read "21th" in English. The "21th" is left as it is: no roundabout has 21 exits (Plan 4.4b, Task 9).
- Test gaps, strings: the `noMiddleDot` test missed escaped dots (`\u00B7`,
  `&#183;`): fixed (Plan 4.4b, Task 9).
- Test gaps, ffi: a roundabout with exit number 0, a ready switch
  (`last_reroute_ms` of `Some(0)`), the then turn, the overlay reaching the
  renderer, a second trip; the `still_car` test starts at follow zoom, so it
  does not cover the zoom of a real stop; dropping the `Navigator` without
  `shutdown()` while the simulator runs; two simulator tests loop without a
  bound: all fixed (Plan 4.4b, Task 12).
- Test gaps, host: `clip_by` with an empty route, one point or no margin. The
  doc of `segment_touches` is wrong about NaN points. Fixed (Plan 4.4b, Task 12).
- The rule for when a simulated car still moves (arrived, or the grace after
  its path ends) was written twice: fixed (Plan 4.4b, Task 12), it is
  `SimCar::can_move`.

For 4.4c:
- `scripts/check-apk.sh` refuses `FOREGROUND_SERVICE_LOCATION`; allow it on
  purpose with the foreground service.
- The arrival time does not move on while the trip snapshots stay equal.
- A GPS that gives no speed (NaN) is never held still, so its noise would keep
  the map drawing while stopped.
- Android's bold text setting still recreates the activity and ends the trip
  (`fontWeightAdjustment` is not in `configChanges`).

With the first map outside Europe:
- The toll icon shows a € coin, which is for Europe only: outside Europe it
  must show the local currency sign, such as $ (owner's decision, in
  `docs/design/README.md`). Not built:
  only a map of France exists today.

When France-long routes are measured:
- `clip_by` scans every point of the route on each frame.
- `DriveView::start` runs under the navigator lock.

Other:
- Debug simulator: its clock can step back after a stall over 500 ms, and a
  failed simulated start ends the trip that was running.
- Code size: `host/src/sim.rs` is about 1 200 lines, `ffi/src/nav.rs` about
  1 850.

## Plan 4.4b (browsing and planning)

Left for later by the final review:

- The position dot looks fresh after the phone slept: the navigator's clock
  (`Instant`) stops during sleep. `NavSession` already judges the age on
  Android's clock for Go and search; Kotlin should tell the navigator too that
  its fix is old.
- A category row can have a grey disc without an icon. `SearchAnswer.category`
  should come with the icon.
- "train station", "post office", "fire station", "charging station" and "car
  wash" name no category, so they give no category row.
- The notice of a failed toll switch also shows when the car is off the road
  network, where tolls are not the reason.
- `BrumieApp.kt` and `BrowsingScreen.kt` are over 400 lines each: split them.
- No Compose test covers disabled controls or the permission dialog.
- The category colors at night are for the owner's color review.
- A route tag that was hidden does not come back while a less important one
  holds the room.
- A route time tag can cover the destination pin.
- In landscape the note under the cards (why Start is disabled, why it failed)
  can be below the visible part of the list.
- About 5-6 % of trips of 6-10 m still drive over 300 m, mostly along one-way
  roads (3600 spots in Clermont; single cases not inspected).
- NoRoute from one route type stops the others; a damaged tile gives the same
  error. An error of its own would be clearer.
- The packer does not count how many places got a street (`SearchStats`).

### Phone check (S23, 2026-12-31 and 2027-01-02)

Pack rebuilt with search format 2: 111.5 MB, search section 10.5 MB (was
9.0 MB), 36 093 localities, 19 923 places, 61 497 streets.

Final code (0454493), except where noted:

- The pack of 4.4a opens (checked on 8b2d240) and keeps its map.
- Flow tests on d789758: route 6 of 6, drive 2 of 2, browse 1 of 1. The
  failures seen before came from stale accessibility nodes in the test driver.
- By hand: search and the selector in French, place sheet, taps on a place and
  on an empty spot, double tap, long press, swap, options, landscape, Start,
  wrong turn, End.
- By hand on 1843c8f only: category pins, "Nothing found", choose on the map,
  tolls both ways, day, 200 % text, the location prompt.
- A wrong turn gave a new route in 51 ms.
- Panning with three routes of 12 to 14 min shown: 478 frames, p50 and p95
  8.3 ms, p99 25 ms, 7 frames over 12.5 ms.
- Logs of the process (1843c8f): no query, place or coordinate found.

Final code, 2027-01-02, battery saver on (it caps the screen at 60 Hz and slows
the processor):

- BrowseFlowTest: 1 of 1. The count shows "100+".
- Panning with 100 pins: two runs, 457 and 434 frames at 60 Hz, p95 16.7 ms,
  6 frames missed in the first. The render thread used about 6.7 ms of CPU per
  frame on average.
- Longest route (Ambert to Saint-Éloy-les-Mines, 137 km): after a swap, first
  card in about 0.15 s, all done within 0.6 s. After a fresh start, all done
  at most 1 s after the tap. Town trip (5 km), fresh start: three cards at most
  0.7 s after the tap. Read from a screen recording.
- No new frame in 3 s, with the pins shown and with the selector open.
- Memory: 300 to 329 MB PSS (261 MB in 4.4a).
- A touch stops a fling (3 runs).
- Logs: no query, place or coordinate found; no crash.

Not measured: panning with 100 pins at 120 Hz, a tap on one of two places with
the same name (unit tests only), the notice of a failed toll switch, TalkBack.
