# Plan 4.2: Drive-following logic, design note

Date: 2026-12-25. Status: settled with the owner in brainstorming; approved by
the owner (2026-12-25).

Completes §7.2 of `docs/superpowers/specs/2026-12-25-plan-4-android-design.md`
(read it all; §4 anti-goals, §5 constraints and §8 targets apply). This note
only records the choices §7.2 and §10 left open, as settled with the owner.
Everything in §7.2 not changed here stands.

## Intent

Core follows a drive along a route (matching, progress, off route,
rerouting, arrival). Missed turns feel instant because the wrong exits are
pre-computed. The owner tries it in the viewer with simulated drives before
any phone UI exists (7.4). **Battery comes first** (owner): background work
is kept to the minimum that still makes a missed turn instant.

## First task: render-thread crash (carry-over)

A Rust panic or a wgpu uncaptured error on the render thread crashes the app
(`RenderThread.kt` only catches `MapException`; nothing installs
`on_uncaptured_error`). Install a non-panicking uncaptured-error handler on
the device (log the error kind only, no strings that could carry
coordinates), catch `InternalException` around the render-thread FFI calls
in Kotlin, and keep the map usable (the render mutex already recovers from
poisoning). Plan 4.2's Task 1.

## Routing workers (owner's pick: two threads)

- Live in `crates/host` (std, already shared by viewer and ffi), so the
  viewer exercises the exact code the phone runs. `ffi` wraps them for
  Kotlin. (Spec said "in `ffi`"; moved to `host` for this reason.)
- **Two threads:** an *urgent* thread (on-demand reroutes only) and a
  *background* thread (a queue: the toll alternative first, then the wrong
  exits, nearest junction first). An urgent reroute never waits behind
  background work.
- Each thread opens its own `Graph` on the memory-mapped pack (read-only, no
  lock) and owns its own `SearchScratch`. Results go back over a channel.
- Jobs carry a trip generation number; jobs from an older generation are
  dropped before they start, and their results ignored if one finishes
  late. No cancel check inside `find_path` (core stays unchanged); add one
  later only if measurements show stale jobs hurt.
- The background thread uses a lower label cap than the urgent one, so two
  big searches at once stay bounded. A wrong exit too costly to pre-compute
  simply gets no ready route; the urgent reroute covers it.
- The routing scratch shrinks after a big search (Plan 2 deferred: it kept
  up to 130–150 MB).

Approaches considered: one worker with priorities plus a cancel check
polled inside `find_path` (one scratch, but a core API change and urgent
work waits for a cancel); worker in `ffi` only (viewer would test different
code). Rejected by the owner in favour of two threads.

## Pre-computed reroutes (owner: the minimum)

- Only the **next junction where the route has a maneuver** (a real turn,
  exit, keep, roundabout; not plain straight-on junctions), one junction at
  a time.
- Starts when the car is about **15 s** from that junction at its current
  speed, and at least **150 m** before it.
- At most **2 wrong exits** per junction: the allowed outgoing edges nearest
  in angle to the correct exit. At a roundabout: the exit just before and
  just after the right one.
- Ready routes are dropped once the junction is passed (or on reroute).
- Switch: on the **first fix** that is past the junction, nearer to the
  wrong exit's road than to the route by a clear margin, and heading along
  it. Target (§8): the new route shows within one frame of that decision.
  Amendment (owner, 2026-12-26, after simulated-GPS measurements showed
  false switches with poor GPS): the switch needs **two consecutive fixes**
  that each meet these conditions for the same ready route (about 1 s more
  on a real missed turn; one GPS jump can no longer switch).
- **Toll alternative:** one background route at trip start and after each
  reroute, so the toll toggle switches at once.

## Off route (owner: stricter)

- Off route after **3 consecutive fixes** farther than **max(40 m, reported
  accuracy)** from the route **and** heading more than **45°** from the
  route's direction there. Heading is only checked above about 10 km/h.
- Amendment (owner, 2026-12-26, after Plan 4.2): a fix farther than
  **150 m** from the route counts as away whatever its heading (closes a
  missed fork whose branches stay within 45° of each other when no ready
  route exists). Same 3 consecutive fixes. A wrong-way heading alone does
  not count as away (option A declined).
- Never declared while accuracy is worse than **50 m** (tunnel, town
  canyon): hold the last good match.
- Then an urgent reroute from the current position, same route type and
  options, with the origin snap preferring edges in the direction of travel
  (new bearing-aware variant of `Nearby::origin`; no U-turn start unless a
  dead end).

## Viewer simulation (owner approved)

| Key | Does |
|---|---|
| `D` | Start / stop a simulated drive along the selected route |
| `+` / `-` | Time speed 1×, 2×, 4×, 8×, 16×; the car drives at each road's own speed |
| `G` | GPS quality: clean, normal (~5 m noise), poor (~15 m noise, occasional 50 m jumps), tunnel (no fixes for 10 s) |
| `W` | Miss the next turn: take a wrong exit at the next maneuver junction (tests the instant switch) |
| `Shift+W` | Turn off at the next straight-on junction (no ready route: tests the strict fallback) |
| `T` while driving | Toll toggle, switches at once to the alternative |

- One fix per simulated second. Fixes are generated only, never stored or
  replayed (§7.2). Deterministic noise (small seeded PRNG in the viewer, no
  new crate).
- After a wrong turn the car keeps driving the wrong road (straight on at
  each junction) until the new route arrives, then follows it.
- Text panel: status (on route / off route / rerouting / arrived), next
  maneuver with street and distance, speed limit, remaining distance and
  time, ready-route count, last reroute time in ms. **Never a position.**
- Until 7.3: a plain dot at the matched position, no camera follow.
- Keys already taken: `/`, `N`, `T`, `H`, `1`–`6`.
- `route_choices` moves off the UI thread in the viewer (Plan 2 deferred),
  through the same workers.

## Folded-in Plan 2 items (unchanged from §7.2)

Rerouting from a forbidden origin road (R9); U-turns refused at pack borders
(`dead_end` in `search.rs` counts outgoing edges into missing tiles); empty
`street` on unnamed links (turn card falls back to ref, then next named road,
then a plain instruction).

## Left to the builder

Exact "clear margin" for the wrong-exit switch; label caps per thread and the
scratch shrink threshold; `NavState` field layout; the urgent/background
result API in `host` and `ffi`; how the viewer drives time (frame clock
scaled by the time speed).
