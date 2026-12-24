# Toll toggle recomputes every route type

Short design, approved by the user on 2026-12-24.

## Intent

The toll toggle changes how every route type is computed. With tolls off,
Fastest, Eco, Shortest, No highways and Simplest are each recomputed with
toll roads forbidden; with tolls on, they are recomputed with tolls
allowed. Every card is always a real route for the current toll setting.
This replaces the Plan 2 behaviour, where the six types were computed once
with tolls allowed and the toggle only hid cards whose route used a toll.

## Goals

- `route_choices` takes the toll setting and runs all six types with it.
- No tolls always forbids tolls and stays in both modes. Identical routes
  still merge into one card with every type's name, so a toll-free Fastest
  route shows as "Fastest · No tolls" (always the case with tolls off).
- Pressing T in the viewer recomputes at once for the new setting.

## Non-goals

- No change to costing: `Costing::new(type, tolls_allowed)` already forbids
  toll edges when `tolls_allowed` is false.
- Moving `route_choices` off the UI thread (still a viewer follow-up).
- Driving-screen rerouting (Plan 4).

## Approaches

1. **Recompute on T, keep each setting's result (picked).** The second
   right-click costs the same as today; the first T costs one
   `route_choices` (about 1 s for a 200 km route on Puy-de-Dôme, about
   35 ms in town); pressing T again to switch back is instant.
2. Compute both settings on the second right-click. Rejected: doubles the
   wait before the first cards (about 2 s on long routes) for a setting the
   user may never pick.
3. Keep hiding toll cards. Rejected: that is the misunderstanding this fixes.

## Design

Core (`crates/core/src/routing/route.rs`):
- `route_choices(src, origin, destination, tolls_allowed, scratch)`: every
  type runs `route_snapped(.., t, tolls_allowed, ..)`. Merging and ordering
  unchanged.
- Remove `visible_cards` (and its export in `routing/mod.rs`); toll cards are
  no longer hidden. Update callers in `crates/core/tests/` to pass `true`.

Viewer (`crates/viewer/src/routing_ui.rs`):
- `RouteUi` keeps one result per toll setting for the current start/end
  (cards or error message). T flips `tolls_allowed`; when a route is set
  (`Stage::Done`) it uses the saved result for the new setting or computes
  it, and selects card 1. T before a route is set only flips the setting,
  used by the next route. The third right-click clears both saved results.
- An always-visible line: "Tolls on · T to change" / "Tolls off · T to
  change".
- Cards keep the "· tolls" note on routes that use a toll road.
- When every type fails with tolls off and the error is NoRoute, the
  message reads "No route without tolls".
- The "N route(s) hidden: they use tolls" line is removed.

Tests:
- Core, on the existing `toll_graph` in `route.rs`: with tolls off, the
  first card avoids the toll road and its types include both Fastest and
  No tolls; with tolls on, behaviour as today. Replace `toll_card_hidden`.
- Viewer: T after a route recomputes (cards change to the toll-free set);
  a second T restores the toll-allowed cards without a new search; T before
  a route applies to the next one; the toll line text in both states.

Docs:
- `docs/superpowers/specs/2026-12-19-v0.1-build-design.md` lines 130-132:
  the toggle recomputes every route type with or without tolls.
- `docs/design/README.md` line 27 likewise; Fastest's meaning becomes
  "Quickest arrival, highways allowed, tolls per the toggle".
- `docs/superpowers/followups/plan-2-deferred.md`: remove the viewer entries
  about the toll-hidden explanation and the toll state not being shown.

## Left to the builder

Names and the shape of the per-setting cache; exact test fixtures. Project
rules apply: never print coordinates, core stays no_std, commit per task,
don't push.
