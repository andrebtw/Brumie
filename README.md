# Brumie

A navigation app that doesn't track you. Brumie works offline, is built on
[OpenStreetMap](https://www.openstreetmap.org), and never sends your trips,
searches or position anywhere.

> **Status: early development.** Search, routing and turn-by-turn navigation
> work on Android with a map of one French département (Puy-de-Dôme). There is
> no public release yet. The first one, v0.1, will cover France.

<table>
  <tr>
    <td align="center"><img src="docs/screenshots/browse.png" width="250" alt="Night map of the Clermont-Ferrand area with a search button"><br>Offline map</td>
    <td align="center"><img src="docs/screenshots/search.png" width="250" alt="Search results for Aulnat with distances"><br>Offline search</td>
    <td align="center"><img src="docs/screenshots/routes.png" width="250" alt="Three routes on the map with their times, and a card for each below"><br>Choose a route</td>
  </tr>
  <tr>
    <td align="center"><img src="docs/screenshots/drive-night.png" width="250" alt="Night driving screen with lanes, speed and speed limit"><br>Navigation with lanes, at night</td>
    <td align="center"><img src="docs/screenshots/drive-day.png" width="250" alt="Day driving screen with a right turn in 45 metres"><br>By day</td>
    <td align="center"><img src="docs/screenshots/drive-french.png" width="250" alt="Driving screen in French, taking an exit"><br>In French</td>
  </tr>
</table>

*Screenshots of a debug build on a Galaxy S23, during simulated drives. The
"Simulated drive", "Time", "GPS" and "Wrong turn" buttons are test tools that
release builds don't have.*

## What works today

**Map**
- Own map renderer in Rust (wgpu): zoom, rotate, tilt, day and night.
- Place names, street names, road numbers and points of interest.
- Smooth at 120 Hz on the test phone.

**Search**
- Places, streets and addresses, fully offline, from OpenStreetMap and the
  French national address database (BAN).
- Categories ("pharmacy", "parking"): every one nearby, as pins on the map.
- Tap a place on the map, or long-press any point, to go there.

**Route planning**
- Several routes to choose from: fastest, eco, shortest and simplest, with their
  time, distance and estimated fuel saved.
- Start and destination from search, your position or the map. Avoid tolls or
  highways.

**Navigation**
- Car routing on the phone, with new routes computed in milliseconds when you
  miss a turn.
- Turn card with lanes and the next turn, speed and speed limit, arrival time.
- One-tap toll switch during the trip.
- The map follows the car, and says so when GPS is lost.
- English and French.

**Privacy and security**
- The Android app doesn't have the internet permission: it can't send anything.
- Trips are not recorded, and positions are never written to logs.
- No Google Play Services, no analytics, no account.
- Map packs are signed, and checked when they are opened.

## What comes next

- **Now:** polishing the browsing and route planning screens, then stops on the
  way.
- **v0.1 (France):** anonymous hazard reports, fuel prices, and map packs for
  the whole country.
- **v0.2:** shared pins with end-to-end encryption.
- **Later:** community map packs and themes, truck mode, iOS, and
  microcontrollers such as the ESP32-P4.

When online features arrive, the network will only be used for live reports and
downloads. Everything else will keep working offline.

## Try it

You need [Rust](https://rustup.rs). A small signed map of Clermont-Ferrand is
included for tests. To open it in the desktop viewer:

```sh
cargo run --release -p brumie-viewer -- testdata/clermont.brumiepack --key testdata/dev.pub --key-id 0
```

To build the Android app, you also need the Android SDK and NDK, and
[cargo-ndk](https://github.com/bbqsrc/cargo-ndk):

```sh
cd android && ./gradlew assembleDebug
```

Copy `testdata/clermont.brumiepack` to the phone, then load it with "Load a map
pack".

To run the tests:

```sh
cargo test --workspace
```

## How it is built

| Folder | What it does |
|---|---|
| `crates/core` | Map data, style, routing, search and navigation (`no_std`, so it can run on microcontrollers later) |
| `crates/render-wgpu` | Map renderer for phones and desktop |
| `crates/host` | Pack loading, routing threads and driving view, shared by the phone and the desktop viewer |
| `crates/ffi` | Connects the Rust core to Kotlin (UniFFI) |
| `crates/packer` | Builds and signs map packs |
| `crates/viewer` | Desktop viewer |
| `android` | Android app (Kotlin, Jetpack Compose) |

## License and data

The code is licensed under [GPL-3.0-or-later](LICENSE).

Map data © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright),
available under the [ODbL](https://opendatacommons.org/licenses/odbl/). Map tiles
use the [OpenMapTiles](https://openmaptiles.org) schema. French addresses come
from the [Base Adresse Nationale](https://adresse.data.gouv.fr). The font is
[Figtree](android/licenses/Figtree-OFL.txt) (SIL Open Font License).
