# Brumie: product design

Date: 2026-12-18. Status: draft for approval.

This document records the product decisions made before any code. It covers
what Brumie is, who it is for, what goes into each release, and the rules for
hazard reports, sessions and mods. How v0.1 is built (core API, map pack
format, relay server, offline search) is a separate design, done next.

CLAUDE.md stays the source of truth for the technical decisions and the
non-negotiable rules. This document adds the product side.

## 1. Why

Brumie is a navigation app for ordinary drivers that does not track them.
That is the main reason someone switches from Google Maps or Waze, and the one
promise those apps cannot make.

- **Goal:** thousands of users, ideally millions.
- **Run as:** a community side project. It must never be something that can
  be sold or taken over.
- **Main users:** everyday car drivers who care about privacy. Many of them
  use de-Googled phones (GrapheneOS, LineageOS, F-Droid).

## 2. Goals, non-goals, anti-goals

Goals:
- Daily-driver quality car navigation that works fully offline.
- Live community hazard reports that stay anonymous.
- Running costs low enough for donations to cover them at large scale.

Non-goals (for now):
- Live location sharing between users.
- An official marketplace or store for mods.
- Police and speed camera reports (until a legal check is done).
- Countries other than France.
- Paid features, subscriptions, ads.

Anti-goals (failure even if it works):
- Any data about a user's trips, searches or position reaching a server
  without the user explicitly sharing it.
- Depending on Google Play Services or Apple-only attestation to function.
- One person or company owning the brand, domain or servers in a way that lets
  the project be sold or shut down.
- Legal exposure for the people running the servers.

## 3. Organisation and money

- Brand, domain and server accounts are held by a fiscal host (for example
  Open Collective) or a small association from the start, not by one person.
- Funding: donations, plus grants for specific milestones (for example NLnet /
  NGI).
- Code license: GPL-3.0-or-later (already in CLAUDE.md).

## 4. Releases

Version numbers start at v0.1. Nothing is called v1 yet.

| Release | Content |
|---|---|
| **v0.1** | France only. Offline map, offline search, car routing with route types and colors, toll toggle, turn-by-turn navigation (voice, lanes, speed limits, rerouting), hazard reports, fuel prices |
| **v0.2** | Sessions (shared pins) |
| **Later** | `.brm` mod files, police reports (after legal check), federated relays, anti-spam tokens, truck mode, 2D software renderer, ESP32-P4 port |

Fuel prices (owner decision, 2026-12-26): v0.1 shows the price of the
user's chosen fuel type on fuel station labels. Prices come from French open
data (prix-carburants, Licence Ouverte), downloaded France-wide like the
hazard feed, so nothing about the user is sent. Built as its own plan after
the Android app's last step (Plan 4.4).

Distribution: Google Play and F-Droid. The Android app uses the system
`LocationManager`, never Google Play Services. iOS through the App Store.
Whether iOS ships at the same time as Android is left to the v0.1 build
design.

## 5. Privacy rule (reworded)

Rule 1 in CLAUDE.md becomes:

> Nothing leaves the device unless the user explicitly shares it (a hazard
> report, a session pin). Trips, routes, searches and GPS traces never leave
> the device. Your position is never shared automatically.

The rest of rule 1 stays: no analytics or tracking SDKs, never log
coordinates, hazard reports carry no account or device ID, timestamps are
rounded.

## 6. Hazard reports (v0.1)

Types: accident, object on the road, stopped vehicle, roadworks, weather,
closure. No police, no speed cameras.

Lifecycle:
1. A new report shows at once, marked **unconfirmed**.
2. When a second user confirms it ("still there", or reports the same thing
   nearby), it becomes a **normal** report.
3. It disappears after a lifetime set per type, or after enough "gone" votes.

Lifetimes and the number of "gone" votes are the builder's call. Starting
point: stopped vehicle 30 min, object 1 h, accident 2 h, weather 3 h,
roadworks and closures 12 h, each extended by a confirmation.

Anti-spam, without accounts:
- **v0.1 (option C):** per-IP rate limit kept in memory only, never logged.
  On the device, a confirmation or "gone" vote is only sent if the phone
  actually drove past the spot.
- **Later (option A):** anonymous report tokens (Privacy Pass style, blind
  signatures). Each install gets a daily allowance; the server cannot link a
  token to an install.
- **Never (option B):** Google Play Integrity or Apple App Attest. They would
  lock out de-Googled phones.

Server: one small relay that accepts anonymous reports and serves them per map
tile. No logs of IP addresses or coordinates. Hazard data is open and served
through a public API (rule 6).

## 7. Sessions (v0.2)

Users coordinate by sharing **pins**, not live locations.

- Join a session with a QR code or link. Nickname per session, no account.
- Anyone in the session can drop a pin with a label. Everyone sees every pin,
  who placed it and when.
- End-to-end encrypted: the key is in the QR code or link. The relay passes
  ciphertext and cannot read pins.
- No history. Pins and the session expire.
- Fallback when there is no signal: a pin or a whole session can be shared as
  a short text code or QR code (SMS, scanning a screen, written on paper).
- Phone-to-phone (Bluetooth / Wi-Fi) transfer is a possible later experiment,
  not planned.

Example users: friends meeting up, event and free party goers. Not the main
audience of the app.

## 8. Mods (`.brm` files)

- No official marketplace. Users share `.brm` files however they want and
  load them into the app.
- A mod is data only: layers, places, styles. Never code.
- Every `.brm` file is untrusted: fuzz-tested parser, size limits, and a clear
  warning screen before install.
- Truck restriction data can never come from a mod (rule 4).

## 9. Legal notes for France (police reports, later)

Not in v0.1. Recorded here so the later decision starts from facts.

- Showing speed camera positions is banned (décret n° 2012-3). Apps show
  "danger zones" instead. Commonly quoted lengths: about 300 m in towns, 2 km
  on other roads, 4 km on motorways, from a 2011 agreement between the state
  and device makers. **Not confirmed against an official text.** The camera's
  position must not be guessable from the zone.
- Décret n° 2021-468 (in force 1 Nov 2021): a préfet can order "tout
  exploitant" to suspend reports of police checks, up to 2 h for alcohol and
  drug checks, up to 12 h for roadblocks. Speed checks are not covered.
- Before police reports ship: read the texts on Légifrance and get a legal
  opinion, and plan how préfecture orders would be received and applied.

## 10. Approaches considered

**Funding model.** Company with paid extras (OsmAnd), donations only (Organic
Maps), selling to businesses (Magic Earth), foundation with grants. Chosen:
community side project under a fiscal host, donations and grants. Reason: the
user wants it to stay a side project that can never be sold.

**Server model.** Central relay, peer-to-peer, federated relays. Chosen:
small central relay now, federated relays later. P2P rejected: it does not
remove legal responsibility, exposes users' IP addresses and areas to
strangers, makes spam harder to stop, and fights mobile OS limits. P2P is kept
for map pack distribution (torrent alongside mirrors).

**Police reports in v0.1.** Without police (A), with full compliance (B),
vague zones (C). Chosen: A. Reason: legal risk would fall on whoever runs the
relay.

**Anti-spam.** Anonymous tokens (A), platform attestation (B), simple limits
(C). Chosen: C now, A later, never B.

**Phone app UI.** Native Kotlin + Swift, Rust UI with Slint, other Rust UI
(egui, Dioxus, Tauri). Chosen: native Kotlin + Swift, as already in
CLAUDE.md.

## 11. Left to the next design (v0.1 build)

- How the Rust core is exposed to Kotlin and Swift (UniFFI proposed).
- Tier 2 map pack format and how packs are built and hosted for France.
- Offline search index and its size per region.
- Relay server: language, hosting, API shape.
- Voice guidance: system text-to-speech or bundled voices.
- Android and iOS at the same time, or Android first.
