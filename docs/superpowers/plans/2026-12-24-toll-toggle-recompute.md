# Toll Toggle Recompute Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The toll toggle recomputes all six route types with tolls allowed or forbidden, instead of hiding toll cards.

**Architecture:** `route_choices` in core gains a `tolls_allowed` argument passed to every type's costing. The viewer's `RouteUi` keeps one result per toll setting for the current start/end; T flips the setting and uses the saved result or computes it. An always-visible first overlay line shows the toll state.

**Tech Stack:** Rust (core `no_std` + `alloc`, viewer std + winit/wgpu).

**Spec:** `docs/superpowers/specs/2026-12-24-toll-toggle-design.md`

## Global Constraints

- Core stays `no_std` + `alloc`; no new crates anywhere.
- Never print, log or format coordinates, clicks or shapes (project rule 1).
- No change to costing: `Costing::new(type, tolls_allowed)` is used as is.
- `route_choices` stays on the UI thread (non-goal).
- Commit per task; never push. Commit messages end with
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Before finishing a task: `cargo test --workspace`,
  `cargo clippy --workspace -- -D warnings`, `cargo fmt --check`,
  `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf` all pass.
- Exact copy: `Tolls on · T to change`, `Tolls off · T to change`,
  `No route without tolls`. Route cards keep the ` · tolls` note.

## Review Focus

1. Ends change after a toll flip: route A→B, T, third click clears, new route
   C→D, T → the result must be computed for C→D, never a saved A→B result.
   (Test `new_ends_drop_saved_results`, Task 2.)
2. Card 2 selected, then T to a setting with fewer cards → selection back to
   card 1, `Digit(2)` does nothing, one line drawn.
   (Test `toggle_resets_selection`, Task 2.)
3. Tolls off with an error other than NoRoute (no road near an end) keeps its
   own text, not "No route without tolls". (Test `tolls_off_errors`, Task 2.)
4. A pack without routing data: T must not panic and the toll line still
   flips. (Test `toggle_without_routing`, Task 2.)
5. Short windows drop overlay lines from the bottom: the toll line is the first
   line so it is never the one dropped. (Asserted in `toll_line_always_first`,
   Task 2.)

---

### Task 1: Core `route_choices` takes the toll setting

**Files:**
- Modify: `crates/core/src/routing/route.rs:105-138` (`route_choices`), tests at
  `:769-819` (`choices` helper, `toll_card_hidden`, `choices_skip_failed_types`)
  and `:442` (`no_road_near_ends`)
- Modify: `crates/core/tests/routing_clermont.rs:69`,
  `crates/core/tests/routing_timing.rs:89,126,209`
- Modify: `crates/viewer/src/routing_ui.rs:135` (pass `true`; keeps today's
  viewer behaviour until Task 2)

**Interfaces:**
- Produces:
  `pub fn route_choices(src: &dyn RoutingSource, origin: LonLat, destination: LonLat, tolls_allowed: bool, scratch: &mut SearchScratch) -> Result<Vec<RouteCard>, RouteError>`
- `visible_cards` stays in this task (the viewer still calls it); Task 2
  removes it.

- [ ] **Step 1: Write the failing tests** in `route.rs`'s test module. Change
  the `choices` helper to `choices(bytes, o, d, tolls_allowed: bool)` and
  replace `toll_card_hidden` with:

```rust
#[test]
fn tolls_on_keeps_toll_route() {
    let cards = choices(&toll_graph(), at(100.0, 5.0), at(2300.0, 5.0), true);
    assert_eq!(cards.len(), 2);
    assert!(cards[0].types.contains(&RouteType::Fastest));
    assert!(cards[0].route.uses_tolls);
    assert_eq!(cards[1].types, [RouteType::NoTolls]);
    assert!(!cards[1].route.uses_tolls);
}

#[test]
fn tolls_off_recomputes_every_type() {
    let cards = choices(&toll_graph(), at(100.0, 5.0), at(2300.0, 5.0), false);
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].types, RouteType::ALL); // "Fastest · ... · No tolls · ..."
    assert!(!cards[0].route.uses_tolls);
    assert_eq!(cards[0].route.route_type, RouteType::Fastest);
}
```

  In `choices_skip_failed_types` (only road is a toll road), keep the tolls-on
  assertions (`choices(.., true)`) and add:

```rust
let sec = RoutingSection::open(&bytes).unwrap();
assert_eq!(
    route_choices(&sec, at(100.0, 5.0), at(500.0, 5.0), false, &mut SearchScratch::new()),
    Err(RouteError::NoRoute)
);
```

  (bind `let bytes = t.build();` first). Other existing `choices(..)` callers
  pass `true`; `no_road_near_ends` passes `true`.

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p brumie-core --lib routing::route`
Expected: compile error, `route_choices` takes 4 arguments.

- [ ] **Step 3: Implement.** Add `tolls_allowed: bool` after `destination`;
  the loop calls `route_snapped(&mut g, &o, &d, t, tolls_allowed, scratch)`.
  Doc comment: "Routes of all six types for the toll setting (No tolls always
  forbids tolls)…", rest unchanged. Pass `true` in the three integration test
  files and in `routing_ui.rs:135`.

- [ ] **Step 4: Verify**

Run: `cargo test --workspace` then `cargo clippy --workspace -- -D warnings`,
`cargo fmt --check`, `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf`
Expected: all pass (viewer tests unchanged and green).

- [ ] **Step 5: Commit**

```bash
git add crates/core crates/viewer/src/routing_ui.rs
git commit -m "feat(core): route_choices takes the toll setting"
```

---

### Task 2: Viewer recomputes on T; remove `visible_cards`; docs

**Files:**
- Modify: `crates/viewer/src/routing_ui.rs` (state, `on_key`, `cards`, `lines`, tests)
- Modify: `crates/viewer/src/app.rs:300-312` (pass the routing source to `on_key`)
- Modify: `crates/core/src/routing/route.rs:140-155` (delete `visible_cards`),
  `crates/core/src/routing/mod.rs:47` (drop the export)
- Modify: `docs/superpowers/specs/2026-12-19-v0.1-build-design.md:130-132`,
  `docs/design/README.md:27,36`, `docs/superpowers/followups/plan-2-deferred.md:56,63-65`

**Interfaces:**
- Consumes: `route_choices(src, origin, destination, tolls_allowed, scratch)` (Task 1).
- Produces:
  `pub fn on_key(&mut self, src: Option<&dyn RoutingSource>, key: UiKey) -> bool`
  (`None` when the pack has no routing data). `on_right_click`, `no_routing`,
  `cards`, `lines` keep their signatures.

State shape (names are a suggestion, behaviour is fixed):
- `Stage::Done { from: LonLat, to: LonLat }`; drop the unread `start` field.
- `saved: [Option<Result<Vec<RouteCard>, RouteError>>; 2]`, indexed by
  `tolls_allowed as usize`. The second right-click computes the current
  setting's slot; the third right-click (and `no_routing`) clears both.
- `notice: Option<&'static str>` for "This pack has no routing data".
- T: flip `tolls_allowed`, `selected = 0`; if `Stage::Done` and the new slot
  is `None` and `src` is `Some`, compute it (keep the existing stderr timing
  line, no positions in it). Returns true.
- Error text: tolls off and `RouteError::NoRoute` → `No route without tolls`;
  every other case uses `error_text` as today.

`cards()` order, top to bottom: toll line (`Tolls on · T to change` /
`Tolls off · T to change`, no swatch, never selected) always first; then
"Start set: right-click the end" in `HasStart`; then the notice or error line;
then the route cards numbered from 1. No hidden-routes line. `lines()` draws
every card of the current slot.

- [ ] **Step 1: Write the failing tests** in `routing_ui.rs`. Replace
  `toll_toggle_hides_and_explains`; update existing tests for the toll line
  (`third_click_clears` expects `["Tolls on · T to change"]`;
  `errors_show_as_a_line` expects the toll line then the error;
  `two_clicks_compute_choices` checks `text[1].starts_with("1 ")` and
  `lines().len() == text.len() - 1`). Helper for "only road is a toll road":
  `toll_only_graph()` = nodes at `at(0,0)`, `at(600,0)`, one Primary toll way.
  All `on_key` calls in tests pass `Some(&src)` unless stated.

```rust
#[test]
fn toll_line_always_first() {
    let mut ui = RouteUi::new();
    assert_eq!(ui.cards_text(), ["Tolls on · T to change"]);
    assert!(ui.on_key(None, UiKey::Tolls));
    assert_eq!(ui.cards_text(), ["Tolls off · T to change"]);
    // With a route and an error the toll line stays first.
    let bytes = toll_graph();
    let src = RoutingSection::open(&bytes).unwrap();
    click(&mut ui, &src, at(100.0, 5.0));
    assert_eq!(ui.cards_text()[0], "Tolls off · T to change");
    click(&mut ui, &src, at(2300.0, 5.0));
    assert_eq!(ui.cards_text()[0], "Tolls off · T to change");
}

#[test]
fn toggle_recomputes_then_restores() {
    // toll_graph, tolls on: 2 route cards, first has Fastest and " · tolls",
    // second is "2 No tolls" without " · tolls".
    // T: text == [toll line "Tolls off", "1 Fastest · Eco · Shortest · No tolls · No highways · Simplest\n..."],
    //    no " · tolls" note, lines().len() == 1.
    // T again with on_key(None, ..): no source, so the saved result must be
    // used; text equals the first tolls-on text exactly, lines().len() == 2.
}

#[test]
fn toggle_before_route_applies_to_next() {
    // click start, T (returns true, no search), click end:
    // text == ["Tolls off · T to change", "1 Fastest · ... · Simplest\n..."].
}

#[test]
fn no_route_without_tolls() {
    // toll_only_graph: route on → one card (5 types, " · tolls");
    // T → ["Tolls off · T to change", "No route without tolls"], lines() empty.
}

#[test]
fn tolls_off_errors() {
    // T first, then a far end (at(2300, 30_000) on toll_graph):
    // ["Tolls off · T to change", "No road within 500 m of the end"].
}

#[test]
fn new_ends_drop_saved_results() {
    // toll_graph: route with a far end (error, tolls on), T (computes the
    // tolls-off error), third click clears, route at(100,5) → at(2300,5)
    // with tolls off (1 card), T → 2 cards with tolls on, not the old error.
}

#[test]
fn toggle_resets_selection() {
    // toll_graph tolls on, Digit(2) selects card 2, T → card 1 selected,
    // !on_key(Some(&src), Digit(2)), lines().len() == 1 with width 8.0.
}

#[test]
fn toggle_without_routing() {
    // ui.no_routing(); on_key(None, Tolls) → true;
    // text == ["Tolls off · T to change", "This pack has no routing data"].
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p brumie-viewer routing_ui`
Expected: compile error (`on_key` takes 2 arguments) or assertion failures.

- [ ] **Step 3: Implement the `RouteUi` changes** described above, then in
  `app.rs` pass `self.pack.routing()` as an `Option<&dyn RoutingSource>` to
  `on_key` (keep the section binding alive across the call).

- [ ] **Step 4: Remove `visible_cards`** from `route.rs` and its export in
  `routing/mod.rs`.

- [ ] **Step 5: Update docs**
  - build design spec lines 130-132: "all six route types are computed for the
    current toll setting (No tolls always without tolls); identical routes are
    merged into one card. Switching the toll toggle recomputes every route
    type with or without tolls."
  - `docs/design/README.md` line 27: "Switching the toll toggle recomputes
    every route with or without tolls." Line 36 Fastest meaning: "Quickest
    arrival, highways allowed, tolls per the toggle".
  - `plan-2-deferred.md`: delete the entries "`RouteUi::start` is written but
    never read", "The toll-hidden explanation is the first line dropped…" and
    "The toll on/off state is not shown unless a card is hidden."

- [ ] **Step 6: Verify**

Run: `cargo test --workspace`, `cargo clippy --workspace -- -D warnings`,
`cargo fmt --check`, `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf`;
`grep -rn visible_cards crates docs/design` prints nothing.
Expected: all pass.

- [ ] **Step 7: Commit**

```bash
git add crates docs
git commit -m "feat(viewer): toll toggle recomputes every route type"
```

---

## Manual check (user)

The user runs the viewer on the Puy-de-Dôme pack: route across a toll
motorway, press T (cards change to toll-free routes, "Tolls off · T to
change"), press T again (instant, toll cards back). Claude may screenshot the
window with niri.
