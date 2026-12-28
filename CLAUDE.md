# CLAUDE.md

## Project

A privacy-first, offline-first navigation app built on OpenStreetMap (OSM).
It combines Waze-style live community hazard reports with Google Maps-style
place search, shared-pin sessions, and community mods (`.brm` files) for map
expansions and themes. One portable engine runs on everything, from phones and
desktop down to microcontrollers (ESP32-P4/S3, STM32, NXP i.MX RT).
It supports cars and trucks (> 3.5 t, height/weight/width/length limits).

Project name: Brumie (working name).

## Non-negotiable rules

These override convenience. If a task conflicts with one, stop and ask.

1. **Privacy.** Nothing leaves the device unless the user explicitly shares it
   (a hazard report, a session pin). Trips, routes, searches and GPS traces
   never leave the device, and the user's position is never shared
   automatically. Session pins are end-to-end encrypted. No analytics or tracking SDKs. Never log coordinates, even in debug logs.
   Hazard reports are anonymous: no account ID or device ID attached, and
   timestamps are rounded.
2. **Offline first.** Every core feature (map, search, routing, navigation)
   works with no network. The network only adds live reports and downloads.
3. **Portable core.** Core code has no OS, filesystem, threading or GPU
   dependencies. Everything platform-specific goes through the platform layer.
   Phones come first, but core stays `no_std` + `alloc` compatible so the
   microcontroller port remains possible later.
4. **Safety.** For trucks, an unknown clearance or weight limit is treated as
   a risk, never as "no limit". Truck restriction data is core, reviewed data:
   never a mod.
5. **Untrusted community content.** Mod files (`.brm`: themes, map expansions,
   places) are untrusted input. There is no official marketplace: users load
   `.brm` files themselves, after a warning screen. Mods are data only (layers, places, styles), never
   executable code. Every parser of community or downloaded data is fuzz-tested.
6. **Open data and licenses.** OSM data is ODbL: keep attribution visible on
   every map screen, and publish derived databases under ODbL. Hazard data is
   open and served through a public API.
7. **No Google or Apple lock-in.** The app never depends on Google Play
   Services or platform attestation (Play Integrity, App Attest). It must work
   on de-Googled phones and ship on F-Droid.

## Architecture

```
UI (per platform)
CORE: map data · style · routing · search · hazards · navigation logic
RENDERER (plug-in): 2D software | 2D GPU | 3D GPU
PLATFORM LAYER (per device): screen · storage · GPS · input · network · clock
```

Device tiers:

| Tier | Devices | Rendering |
|---|---|---|
| 0 | ESP32-S3, ESP32-P4, STM32, i.MX RT | 2D software (optional per-chip acceleration) |
| 1 | Raspberry Pi, old phones, car head units | 2D, basic GPU if present |
| 2 | Modern phones, desktop, web | 3D GPU, tilted view, animations |

Heavy work happens on the servers, not on devices. The server pipeline builds
a separate map pack per tier: tier 0 packs are pre-projected, pre-simplified,
pre-sorted, with labels placed in advance and the style compiled to a binary
table. Themes are written once and compiled for each tier.

Routing takes the vehicle profile as input (Valhalla-style costing). On tier
0, truck routing uses preset vehicle classes.

## Design

- Mockups: `docs/design/plan-4-4/` (browsing, search, place sheet, route
  selector, driving, arrival; chosen in the Plan 4.4 design pass). Details in
  `docs/design/README.md`. Older mockups in `docs/design/old/` are
  superseded.
- Violet is the brand and means navigation (route, turn card, position):
  `#7C3AED`, `#9B6BFF` on dark backgrounds. Orange means hazards only.
  Police reports use blue. Red means closures and restrictions.
- Route types have fixed colors, always shown with their icon and name:
  Fastest gold, Eco green, Shortest cyan, Simplest slate, Truck-safe brown.
  Exact values in `docs/design/README.md`. Once driving starts, the active
  route turns navigation violet. There is no No tolls or No highways route
  type: the toll switch and the route options cover them.
- The toll switch is always one tap away: on the driving screen (top right,
  under the turn card) and on the route selector. Avoiding highways (and
  later dirt roads, a top speed) lives in the route selector's ⚙ route
  options.
- Font: Figtree. Night background: graphite #111418, not pure black.
- Driving mode shows as little as possible. Browsing mode shows full detail.

## Product

Full product design: `docs/superpowers/specs/2026-12-18-brumie-product-design.md`.

- Why: navigation that doesn't track you, for everyday drivers, aiming at
  thousands to millions of users.
- Run as a community side project that can never be sold: brand and servers
  held by a fiscal host or association, funded by donations and grants.
- Releases start at v0.1 (nothing is called v1 yet):
  - v0.1, France only: offline map, search, car routing, turn-by-turn
    navigation, hazard reports (no police, no speed cameras), fuel prices
    for the user's chosen fuel type (open data, own plan after Plan 4.4).
  - v0.2: sessions (shared pins, end-to-end encrypted, QR/text code fallback).
  - Later: `.brm` mods, police reports after a legal check, federated relays,
    anonymous anti-spam tokens, truck mode, microcontrollers.
- Hazard reports show at once as "unconfirmed" and become normal when a
  second user confirms. Anti-spam in v0.1: in-memory IP rate limit (never
  logged) and on-device "drove past it" check.

## Decisions

Made:
- Language: Rust for the core and the renderers.
- Map data: OpenStreetMap. Own rendering engine (MapLibre can't run on
  microcontrollers).
- Phone version first (tier 2), Android first; iOS later (built on a Mac,
  reusing the core through UniFFI's Swift bindings). Microcontrollers come later;
  the first one will be an ESP32-P4 board with screen, GPS module and SD card.
- Build order: Rust core + GPU renderer for phones → phone apps (car
  navigation + hazards = v0.1) → sessions (v0.2) → `.brm` mods → truck mode →
  2D software renderer and microcontroller port.
- Phone apps are native: Kotlin + Jetpack Compose on Android, SwiftUI on iOS.
  All logic lives in the shared Rust core; the native code only does UI and
  platform access (GPS, storage, network, notifications).
- Phone map renderer: wgpu (Vulkan on Android, Metal on iOS), in its own
  renderer crate. Core itself never depends on wgpu.
- Rust core exposed to Kotlin (later Swift) through UniFFI, in a separate
  `crates/ffi` crate (std). Core itself stays `no_std` + `alloc`.
- v0.1 build design: `docs/superpowers/specs/2026-12-19-v0.1-build-design.md`
  (tiled A* routing, France base + régions packs in PMTiles/MVT, BAN + OSM
  search, France-wide 30 s hazard feed, Ed25519-signed packs and feed).
- Approved core crates: `ed25519-dalek` (pack and feed signatures),
  `miniz_oxide` (gzip in PMTiles), `libm` (math in `no_std`),
  `sha2` (SHA-512 pack section hashes).
- License for the project's code: GPL-3.0-or-later (apps, core, renderers and
  servers). Use the SPDX identifier `GPL-3.0-or-later` in `Cargo.toml` and
  file headers.

Open (ask before assuming):
- Tier 0 map pack binary format.

## Commands

```sh
cargo test --workspace
cargo test -p brumie-ffi --features dev-key
cargo test -p brumie-ffi --features dev-key,sim-drive
cargo build -p brumie-core --target riscv32imafc-unknown-none-elf
cargo clippy --workspace -- -D warnings
cargo fmt --check
cargo run --release -p brumie-viewer -- data/puy-de-dome.brumiepack --key keys/dev.pub --key-id 0
cd crates/core && cargo +nightly fuzz run <target> fuzz/corpus/<target> fuzz/seeds/<target> -- -max_total_time=60
```

The end-of-task checks include `cargo test -p brumie-ffi --features dev-key`: it runs
the tests that need the debug build's development key (`opens_fixture_with_dev_key`),
which the plain workspace run skips. They also include
`cargo test -p brumie-ffi --features dev-key,sim-drive`: the simulated drive of debug
builds (`crates/ffi/src/sim.rs`), which release builds leave out.

Android (SDK in `~/Android/Sdk`, `android/local.properties` holds `sdk.dir`, gitignored). Keep
`cmdline-tools` at 22.0: versions 23+ replace `sdkmanager` with "Android CLI", which collects
usage metrics. Never run the `android` binary.

```sh
cd android && ./gradlew assembleDebug check
cd android && ./gradlew installDebug
cd android && ./gradlew connectedDebugAndroidTest
scripts/check-apk.sh android/app/build/outputs/apk/debug/app-debug.apk
cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings
```

## Working rules for Claude

- Ask before adding a crate to core, and check it supports `no_std` (with
  `alloc`).
- Every dependency must have a GPLv3-compatible license (MIT, Apache-2.0,
  BSD, MPL-2.0, LGPL-3.0, GPL-3.0). Never GPLv2-only or proprietary code.
  Exception (owner's decision): JUnit 4 (EPL-1.0) is allowed on test
  classpaths only, never in anything shipped.
- Every new core feature gets a test that runs on desktop. Renderer changes are
  checked against reference images.
- Keep memory use in core predictable: no unbounded allocations in the render
  or routing loop.
- When a decision in "Open" gets made, move it to "Made".
