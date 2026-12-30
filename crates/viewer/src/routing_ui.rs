// SPDX-License-Identifier: GPL-3.0-or-later
//! Route choice state machine: right-clicks set the start and end, cards list
//! the route choices, keys pick a card or toggle tolls or highways.
//!
//! No window or GPU here, so it is testable on its own. Nothing here prints
//! or formats a position, a click or a shape (project rule 1).

use brumie_core::geo::{LonLat, WorldPoint, project, unproject};
use brumie_core::nav::Trip;
use brumie_core::routing::{Route, RouteCard, RouteError, RouteOptions, RouteType};
use brumie_core::style::{Rgba, route_color};
use brumie_render_wgpu::{MapOverlay, OverlayLine, RouteTag};

/// Line width of the selected route and of the others, in pixels.
const SELECTED_WIDTH_PX: f32 = 8.0;
const OTHER_WIDTH_PX: f32 = 5.0;

/// A key the route screen reacts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiKey {
    /// `1`..`6`: select that card.
    Digit(u8),
    /// `T`: toggle tolls.
    Tolls,
    /// `H`: toggle highways.
    Highways,
}

/// One card as the overlay draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardView {
    pub text: String,
    /// Route color, for route cards only.
    pub swatch: Option<[u8; 3]>,
    pub selected: bool,
}

enum Stage {
    Empty,
    HasStart(LonLat),
    Done { from: LonLat, to: LonLat },
}

type Choices = Result<Vec<RouteCard>, RouteError>;

/// A request for the routing workers: the choices for these ends and toggles,
/// answered later through [`RouteUi::on_choices`] with the same `id`.
#[derive(Clone, Copy)]
pub struct ChoicesRequest {
    pub id: u64,
    pub from: LonLat,
    pub to: LonLat,
    pub options: RouteOptions,
}

pub struct RouteUi {
    stage: Stage,
    /// Result for the current start and end, one per toggle combination
    /// (see [`slot`](Self::slot)).
    saved: [Option<Choices>; 4],
    notice: Option<&'static str>,
    options: RouteOptions,
    /// Index among the cards of the current setting.
    selected: usize,
    /// The request in flight (id, slot of its toggle combination).
    pending: Option<(u64, usize)>,
    next_id: u64,
}

impl Default for RouteUi {
    fn default() -> Self {
        Self::new()
    }
}

fn error_text(e: RouteError) -> &'static str {
    match e {
        RouteError::NoRoadNearOrigin => "No road within 500 m of the start",
        RouteError::NoRoadNearDestination => "No road within 500 m of the end",
        RouteError::NoRoute => "No route found",
        RouteError::SearchLimit => "Route too long for this device",
    }
}

fn type_name(t: RouteType) -> &'static str {
    match t {
        RouteType::Fastest => "Fastest",
        RouteType::Eco => "Eco",
        RouteType::Shortest => "Shortest",
        RouteType::Simplest => "Simplest",
    }
}

/// A route card's travel time, in whole minutes.
fn minutes(c: &RouteCard) -> u32 {
    (c.route.duration_s / 60.0).round() as u32
}

/// The point `share` (0 to 1) of the way along `shape`, by projected length.
fn point_along(shape: &[LonLat], share: f64) -> Option<WorldPoint> {
    let points = || shape.iter().map(|&p| project(p));
    let step = |a: WorldPoint, b: WorldPoint| (b.x - a.x).hypot(b.y - a.y);
    let total: f64 = points()
        .zip(points().skip(1))
        .map(|(a, b)| step(a, b))
        .sum();
    let mut left = total * share;
    for (a, b) in points().zip(points().skip(1)) {
        let len = step(a, b);
        if left <= len && len > 0.0 {
            let t = left / len;
            return Some(WorldPoint {
                x: a.x + (b.x - a.x) * t,
                y: a.y + (b.y - a.y) * t,
            });
        }
        left -= len;
    }
    shape.last().map(|&p| project(p))
}

fn card_color(c: &RouteCard) -> [u8; 3] {
    let t = c.types.first().copied().unwrap_or(c.route.route_type);
    let rgba = route_color(t).0;
    [rgba[0], rgba[1], rgba[2]]
}

impl RouteUi {
    pub fn new() -> Self {
        Self {
            stage: Stage::Empty,
            saved: [None, None, None, None],
            notice: None,
            options: RouteOptions::ALLOW_ALL,
            selected: 0,
            pending: None,
            next_id: 1,
        }
    }

    fn clear(&mut self) {
        self.stage = Stage::Empty;
        self.saved = [None, None, None, None];
        self.notice = None;
        self.selected = 0;
        self.pending = None;
    }

    /// Tells the user the open pack has no routing data (also what
    /// [`on_right_click`](Self::on_right_click) does without routing).
    pub fn no_routing(&mut self) {
        self.clear();
        self.notice = Some("This pack has no routing data");
    }

    /// First click sets the start, the second sets the end and asks for the
    /// choices, the third clears both. The screen always changed; the request
    /// (second click only) goes to the routing workers.
    pub fn on_right_click(&mut self, has_routing: bool, at: WorldPoint) -> Option<ChoicesRequest> {
        if !has_routing {
            self.no_routing();
            return None;
        }
        match self.stage {
            Stage::Empty => {
                self.clear();
                self.stage = Stage::HasStart(unproject(at));
                None
            }
            Stage::HasStart(from) => {
                let to = unproject(at);
                self.stage = Stage::Done { from, to };
                Some(self.request(from, to))
            }
            Stage::Done { .. } => {
                self.clear();
                None
            }
        }
    }

    /// The start point when exactly one click was made.
    pub fn pending_start(&self) -> Option<LonLat> {
        match self.stage {
            Stage::HasStart(p) => Some(p),
            _ => None,
        }
    }

    /// Shows the routes from `from` to `to`, replacing whatever was there.
    pub fn set_route(&mut self, from: LonLat, to: LonLat) -> ChoicesRequest {
        self.clear();
        self.stage = Stage::Done { from, to };
        self.request(from, to)
    }

    /// Marks the choices for the current toggles as pending.
    fn request(&mut self, from: LonLat, to: LonLat) -> ChoicesRequest {
        let id = self.next_id;
        self.next_id += 1;
        self.selected = 0;
        self.pending = Some((id, self.slot()));
        ChoicesRequest {
            id,
            from,
            to,
            options: self.options,
        }
    }

    /// Takes the workers' answer. False when `id` is not the pending request
    /// (a newer one replaced it): the result is dropped.
    pub fn on_choices(&mut self, id: u64, result: Choices) -> bool {
        let Some((pending, slot)) = self.pending else {
            return false;
        };
        if pending != id {
            return false;
        }
        self.pending = None;
        if slot == self.slot() {
            self.selected = 0;
        }
        self.saved[slot] = Some(result);
        true
    }

    /// True while the choices for the current toggles are being computed.
    fn computing(&self) -> bool {
        matches!(self.pending, Some((_, s)) if s == self.slot()) && self.current().is_none()
    }

    /// The selected route, if choices are shown.
    pub fn selected_route(&self) -> Option<&Route> {
        self.current_cards().get(self.selected).map(|c| &c.route)
    }

    /// The trip to drive: the destination, the selected card's first route
    /// type and the current toggles.
    pub fn trip(&self) -> Option<Trip> {
        let Stage::Done { to, .. } = self.stage else {
            return None;
        };
        let card = self.current_cards().get(self.selected)?;
        Some(Trip {
            destination: to,
            route_type: card.types.first().copied().unwrap_or(card.route.route_type),
            options: self.options,
        })
    }

    /// Index in `saved` of the current toggle combination.
    fn slot(&self) -> usize {
        usize::from(self.options.tolls_allowed) | usize::from(self.options.highways_allowed) << 1
    }

    /// The saved result for the current toggles.
    fn current(&self) -> Option<&Choices> {
        self.saved[self.slot()].as_ref()
    }

    /// Applies a toggle change: card 1 is selected, and with a route set and
    /// no result for the new toggles a request is made.
    fn toggled(&mut self, has_routing: bool) -> Option<ChoicesRequest> {
        self.selected = 0;
        if let Stage::Done { from, to } = self.stage
            && self.current().is_none()
            && has_routing
            && !self.computing()
        {
            return Some(self.request(from, to));
        }
        None
    }

    fn current_cards(&self) -> &[RouteCard] {
        match self.current() {
            Some(Ok(cards)) => cards,
            _ => &[],
        }
    }

    /// Returns whether the screen changed, and a request when the toggles
    /// need a new computation. `has_routing` is false when the pack has no
    /// routing data.
    pub fn on_key(&mut self, has_routing: bool, key: UiKey) -> (bool, Option<ChoicesRequest>) {
        match key {
            UiKey::Tolls => {
                self.options.tolls_allowed = !self.options.tolls_allowed;
                (true, self.toggled(has_routing))
            }
            UiKey::Highways => {
                self.options.highways_allowed = !self.options.highways_allowed;
                (true, self.toggled(has_routing))
            }
            UiKey::Digit(n) => {
                let i = usize::from(n).wrapping_sub(1);
                let changed = i < self.current_cards().len() && i != self.selected;
                if changed {
                    self.selected = i;
                }
                (changed, None)
            }
        }
    }

    /// The cards the overlay draws, top to bottom.
    pub fn cards(&self) -> Vec<CardView> {
        let line = |text: &str| CardView {
            text: text.to_string(),
            swatch: None,
            selected: false,
        };
        let mut out = Vec::new();
        out.push(line(if self.options.tolls_allowed {
            "Tolls on · T to change"
        } else {
            "Tolls off · T to change"
        }));
        out.push(line(if self.options.highways_allowed {
            "Highways on · H to change"
        } else {
            "Highways off · H to change"
        }));
        if let Stage::HasStart(_) = self.stage {
            out.push(line("Start set: right-click the end"));
        }
        if let Some(n) = self.notice {
            out.push(line(n));
        }
        if self.computing() {
            out.push(line("Computing routes…"));
        }
        if let Some(Err(e)) = self.current() {
            let o = self.options;
            out.push(line(match (e, o.tolls_allowed, o.highways_allowed) {
                (RouteError::NoRoute, false, false) => "No route without tolls or highways",
                (RouteError::NoRoute, false, true) => "No route without tolls",
                (RouteError::NoRoute, true, false) => "No route without highways",
                (e, _, _) => error_text(*e),
            }));
        }
        for (i, c) in self.current_cards().iter().enumerate() {
            let names: Vec<&str> = c.types.iter().map(|&t| type_name(t)).collect();
            let mut detail = format!("{} min · {:.1} km", minutes(c), c.route.length_m / 1000.0);
            if c.route.uses_tolls {
                detail.push_str(" · tolls");
            }
            out.push(CardView {
                text: format!("{} {}\n{detail}", i + 1, names.join(" · ")),
                swatch: Some(card_color(c)),
                selected: i == self.selected,
            });
        }
        out
    }

    #[cfg(test)]
    pub fn cards_text(&self) -> Vec<String> {
        self.cards().into_iter().map(|c| c.text).collect()
    }

    /// The overlay lines: unselected routes first, the selected one last and
    /// thicker, each in its type color.
    pub fn lines(&self) -> Vec<OverlayLine> {
        let shown = self.current_cards();
        let line = |c: &RouteCard, width_px: f32| OverlayLine {
            points: c.route.shape.iter().map(|&p| project(p)).collect(),
            color: route_color(c.types.first().copied().unwrap_or(c.route.route_type)),
            width_px,
            casing: None,
            avoid_labels: true,
        };
        let mut out: Vec<OverlayLine> = shown
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != self.selected)
            .map(|(_, c)| line(c, OTHER_WIDTH_PX))
            .collect();
        if let Some(c) = shown.get(self.selected) {
            out.push(line(c, SELECTED_WIDTH_PX));
        }
        out
    }

    /// A time tag per route, in its type color, the selected one last (on
    /// top). Each sits at a different share of its route's length, so routes
    /// that run together do not stack their tags.
    fn tags(&self) -> Vec<RouteTag> {
        let shown = self.current_cards();
        let tag = |i: usize, c: &RouteCard| {
            let t = c.types.first().copied().unwrap_or(c.route.route_type);
            let share = (i + 1) as f64 / (shown.len() + 1) as f64;
            Some(RouteTag {
                pos: point_along(&c.route.shape, share)?,
                text: format!("{} min", minutes(c)),
                fill: route_color(t),
                // Dark text on gold, white on the others.
                ink: if t == RouteType::Fastest {
                    Rgba([0x2B, 0x2F, 0x36, 0xFF])
                } else {
                    Rgba([0xFF; 4])
                },
            })
        };
        let selected = shown.get(self.selected).map(|c| (self.selected, c));
        shown
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != self.selected)
            .chain(selected)
            .filter_map(|(i, c)| tag(i, c))
            .collect()
    }

    /// The lines, their time tags and the pin at the selected route's
    /// destination.
    pub fn overlay(&self) -> MapOverlay {
        let pin = self
            .current_cards()
            .get(self.selected)
            .and_then(|c| c.route.shape.last())
            .map(|&p| project(p));
        MapOverlay {
            lines: self.lines(),
            puck: None,
            pin,
            tags: self.tags(),
            ..MapOverlay::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::routing::testgraph::{TestGraph, offset};
    use brumie_core::routing::{
        RoadClass, RoutingSection, RoutingSource, SearchScratch, route_choices,
    };
    use brumie_host::{load_pack, read_public_key};
    use std::path::{Path, PathBuf};

    const JAUDE: LonLat = LonLat {
        lon: 3.0822,
        lat: 45.7772,
    };
    const STATION: LonLat = LonLat {
        lon: 3.1003,
        lat: 45.7787,
    };

    fn testdata(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name)
    }

    fn fixture_ui() -> (brumie_host::LoadedPack, RouteUi) {
        let key = (0, read_public_key(&testdata("dev.pub")).unwrap());
        let pack = load_pack(&testdata("clermont.brumiepack"), &[key]).expect("loads");
        (pack, RouteUi::new())
    }

    /// Answers a request the way a routing worker would, at once.
    fn settle(ui: &mut RouteUi, src: &dyn RoutingSource, req: Option<ChoicesRequest>) {
        if let Some(r) = req {
            let mut scratch = SearchScratch::new();
            let result = route_choices(src, r.from, r.to, r.options, &mut scratch);
            assert!(ui.on_choices(r.id, result), "pending id is accepted");
        }
    }

    fn click(ui: &mut RouteUi, src: &dyn RoutingSource, p: LonLat) {
        let req = ui.on_right_click(true, project(p));
        settle(ui, src, req);
    }

    /// A key press with routing data, settled at once.
    fn key(ui: &mut RouteUi, src: &dyn RoutingSource, k: UiKey) -> bool {
        let (changed, req) = ui.on_key(true, k);
        settle(ui, src, req);
        changed
    }

    #[test]
    fn two_clicks_compute_choices() {
        let (pack, mut ui) = fixture_ui();
        let src = pack.routing().expect("routing");
        click(&mut ui, &src, JAUDE);
        assert!(ui.lines().is_empty());
        click(&mut ui, &src, STATION);
        let text = ui.cards_text();
        assert!(!text.is_empty());
        assert!(text[2].starts_with("1 "), "first card is numbered 1");
        assert!(text[2].contains(" min · "));
        assert!(text[2].contains(" km"));
        assert!(!ui.lines().is_empty());
        assert_eq!(ui.lines().len(), text.len() - 2);
        assert!(ui.lines().iter().all(|l| l.avoid_labels));
    }

    #[test]
    fn set_route_computes_cards() {
        let (pack, mut ui) = fixture_ui();
        let src = pack.routing().expect("routing");
        click(&mut ui, &src, JAUDE);
        let req = ui.set_route(JAUDE, STATION);
        settle(&mut ui, &src, Some(req));
        let text = ui.cards_text();
        assert!(text[2].starts_with("1 "));
        assert!(!ui.lines().is_empty());
        assert_eq!(ui.pending_start(), None);
    }

    #[test]
    fn pending_start_after_one_click() {
        let (pack, mut ui) = fixture_ui();
        let src = pack.routing().expect("routing");
        assert_eq!(ui.pending_start(), None);
        click(&mut ui, &src, JAUDE);
        let p = ui.pending_start().expect("start set");
        assert!((p.lon - JAUDE.lon).abs() < 1e-6 && (p.lat - JAUDE.lat).abs() < 1e-6);
        click(&mut ui, &src, STATION);
        assert_eq!(ui.pending_start(), None);
    }

    #[test]
    fn third_click_clears() {
        let (pack, mut ui) = fixture_ui();
        let src = pack.routing().expect("routing");
        click(&mut ui, &src, JAUDE);
        click(&mut ui, &src, STATION);
        click(&mut ui, &src, JAUDE);
        assert_eq!(ui.cards_text(), ON);
        assert!(ui.lines().is_empty());
        // The fourth click starts over.
        click(&mut ui, &src, JAUDE);
        click(&mut ui, &src, STATION);
        assert!(!ui.lines().is_empty());
    }

    fn at(east_m: f64, north_m: f64) -> LonLat {
        offset(
            LonLat {
                lon: 2.1,
                lat: 48.1,
            },
            east_m,
            north_m,
        )
    }

    /// A short, slow free road and a longer 110 km/h bypass of `class` (a toll
    /// road when `toll`): Fastest takes the bypass, the other types the road.
    fn bypass_graph(class: RoadClass, toll: bool) -> Vec<u8> {
        let mut t = TestGraph::new();
        let o = t.node_at(at(0.0, 0.0));
        let a = t.node_at(at(200.0, 0.0));
        let b = t.node_at(at(2200.0, 0.0));
        let e = t.node_at(at(2400.0, 0.0));
        let c = t.node_at(at(200.0, 400.0));
        let d = t.node_at(at(2200.0, 400.0));
        t.way(o, a);
        t.way(a, b);
        for (from, to) in [(a, c), (c, d), (d, b)] {
            let fast = t.way_class(from, to, class);
            t.edge_mut(fast).toll = toll;
            t.edge_mut(fast).speed_kmh = [110, 110];
        }
        t.way(b, e);
        t.build()
    }

    fn toll_graph() -> Vec<u8> {
        bypass_graph(RoadClass::Primary, true)
    }

    fn motorway_graph() -> Vec<u8> {
        bypass_graph(RoadClass::Motorway, false)
    }

    /// The toggle lines with both toggles on.
    const ON: [&str; 2] = ["Tolls on · T to change", HIGHWAYS_ON];
    const HIGHWAYS_ON: &str = "Highways on · H to change";

    const ALL_TYPES: &str = "Fastest · Eco · Shortest · Simplest";

    /// The only road is a toll road.
    fn toll_only_graph() -> Vec<u8> {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(600.0, 0.0));
        let w = t.way_class(a, b, RoadClass::Primary);
        t.edge_mut(w).toll = true;
        t.build()
    }

    #[test]
    fn toggle_lines_always_first() {
        let mut ui = RouteUi::new();
        assert_eq!(ui.cards_text(), ON);
        assert!(ui.on_key(false, UiKey::Tolls).0);
        assert_eq!(ui.cards_text(), ["Tolls off · T to change", HIGHWAYS_ON]);
        assert!(ui.on_key(false, UiKey::Highways).0);
        assert_eq!(
            ui.cards_text(),
            ["Tolls off · T to change", "Highways off · H to change"]
        );
        // With a route and an error the toggle lines stay first.
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0));
        assert_eq!(
            ui.cards_text()[..2],
            ["Tolls off · T to change", "Highways off · H to change"]
        );
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 30_000.0));
        assert_eq!(
            ui.cards_text()[..2],
            ["Tolls off · T to change", "Highways off · H to change"]
        );
    }

    #[test]
    fn toggle_recomputes_then_restores() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0));
        let on = ui.cards_text();
        assert_eq!(on.len(), 4);
        assert!(on[2].contains("Fastest") && on[2].contains(" · tolls"));
        assert!(on[3].starts_with("2 Eco · Shortest · Simplest\n") && !on[3].contains(" · tolls"));
        assert_eq!(ui.lines().len(), 2);

        assert!(key(&mut ui, &src, UiKey::Tolls));
        let off = ui.cards_text();
        assert_eq!(off.len(), 3);
        assert_eq!(off[..2], ["Tolls off · T to change", HIGHWAYS_ON]);
        assert!(off[2].starts_with(&format!("1 {ALL_TYPES}\n")));
        assert!(!off[2].contains(" · tolls"));
        assert_eq!(ui.lines().len(), 1);

        // No source: the saved tolls-on result is shown.
        assert!(ui.on_key(false, UiKey::Tolls).0);
        assert_eq!(ui.cards_text(), on);
        assert_eq!(ui.lines().len(), 2);
    }

    #[test]
    fn toggle_before_route_applies_to_next() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        assert!(key(&mut ui, &src, UiKey::Tolls));
        assert!(ui.lines().is_empty());
        click(&mut ui, &src, at(2300.0, 5.0));
        let text = ui.cards_text();
        assert_eq!(text.len(), 3);
        assert_eq!(text[0], "Tolls off · T to change");
        assert!(text[2].starts_with(&format!("1 {ALL_TYPES}\n")));
    }

    #[test]
    fn no_route_without_tolls() {
        let bytes = toll_only_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(500.0, 5.0));
        let text = ui.cards_text();
        assert_eq!(text.len(), 3);
        assert!(text[2].starts_with(&format!("1 {ALL_TYPES}\n")));
        assert!(text[2].contains(" · tolls"));

        assert!(key(&mut ui, &src, UiKey::Tolls));
        assert_eq!(
            ui.cards_text(),
            [
                "Tolls off · T to change",
                HIGHWAYS_ON,
                "No route without tolls"
            ]
        );
        assert!(ui.lines().is_empty());
    }

    #[test]
    fn tolls_off_errors() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        key(&mut ui, &src, UiKey::Tolls);
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 30_000.0));
        assert_eq!(
            ui.cards_text(),
            [
                "Tolls off · T to change",
                HIGHWAYS_ON,
                "No road within 500 m of the end"
            ]
        );
    }

    #[test]
    fn new_ends_drop_saved_results() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 30_000.0));
        key(&mut ui, &src, UiKey::Tolls);
        assert_eq!(ui.cards_text().len(), 3);
        click(&mut ui, &src, at(100.0, 5.0)); // clears both
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0)); // tolls off
        assert_eq!(ui.cards_text().len(), 3);
        key(&mut ui, &src, UiKey::Tolls);
        let text = ui.cards_text();
        assert_eq!(text.len(), 4, "two route cards, not the old error");
        assert!(text[2].starts_with("1 Fastest"));
    }

    #[test]
    fn route_choices_carry_time_tags() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        assert!(ui.overlay().tags.is_empty());
        click(&mut ui, &src, at(2300.0, 5.0));
        let cards = ui.current_cards().len();
        assert!(cards > 1);
        let overlay = ui.overlay();
        assert_eq!(overlay.tags.len(), cards);
        assert!(overlay.tags.iter().all(|t| t.text.ends_with(" min")));
        // The selected card's tag comes last (on top), like its line.
        let fill = overlay.lines.last().unwrap().color;
        assert_eq!(overlay.tags.last().unwrap().fill, fill);
    }

    #[test]
    fn point_along_walks_the_shape() {
        let shape = [at(0.0, 0.0), at(100.0, 0.0), at(100.0, 300.0)];
        let p = point_along(&shape, 0.5).unwrap();
        let want = project(at(100.0, 100.0));
        assert!((p.x - want.x).abs() < 1e-8 && (p.y - want.y).abs() < 1e-8);
        assert_eq!(point_along(&shape[..1], 0.5), Some(project(shape[0])));
        assert_eq!(point_along(&[], 0.5), None);
    }

    #[test]
    fn toggle_resets_selection() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0));
        assert!(key(&mut ui, &src, UiKey::Digit(2)));
        assert!(ui.cards()[3].selected);
        key(&mut ui, &src, UiKey::Tolls);
        assert!(ui.cards()[2].selected);
        assert!(!key(&mut ui, &src, UiKey::Digit(2)));
        let lines = ui.lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].width_px, 8.0);
    }

    #[test]
    fn toggle_without_routing() {
        let mut ui = RouteUi::new();
        ui.no_routing();
        assert!(ui.on_key(false, UiKey::Tolls).0);
        assert_eq!(
            ui.cards_text(),
            [
                "Tolls off · T to change",
                HIGHWAYS_ON,
                "This pack has no routing data"
            ]
        );
    }

    #[test]
    fn selected_route_drawn_last_and_thicker() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0));
        let fastest = route_color(RouteType::Fastest);
        let eco = route_color(RouteType::Eco);

        let lines = ui.lines();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].width_px, 5.0);
        assert_eq!(lines[0].color, eco);
        assert_eq!(lines[1].width_px, 8.0);
        assert_eq!(lines[1].color, fastest);

        assert!(key(&mut ui, &src, UiKey::Digit(2)));
        let lines = ui.lines();
        assert_eq!(lines[0].color, fastest);
        assert_eq!(lines[0].width_px, 5.0);
        assert_eq!(lines[1].color, eco);
        assert_eq!(lines[1].width_px, 8.0);
        // Keys past the last card do nothing.
        assert!(!key(&mut ui, &src, UiKey::Digit(6)));
        assert!(!key(&mut ui, &src, UiKey::Digit(0)));
    }

    #[test]
    fn errors_show_as_a_line() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 30_000.0));
        assert_eq!(
            ui.cards_text(),
            [
                "Tolls on · T to change",
                HIGHWAYS_ON,
                "No road within 500 m of the end"
            ]
        );
        // Third click clears, then a far start and a near end.
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(-30_000.0, 5.0));
        click(&mut ui, &src, at(100.0, 5.0));
        assert_eq!(
            ui.cards_text(),
            [
                "Tolls on · T to change",
                HIGHWAYS_ON,
                "No road within 500 m of the start"
            ]
        );
        assert!(ui.lines().is_empty());
    }

    /// The only road is a free motorway.
    fn motorway_only_graph() -> Vec<u8> {
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(600.0, 0.0));
        t.way_class(a, b, RoadClass::Motorway);
        t.build()
    }

    #[test]
    fn highway_toggle_recomputes_then_restores() {
        let bytes = motorway_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0));
        let on = ui.cards_text();
        assert_eq!(on.len(), 4);
        assert!(on[2].starts_with("1 Fastest"));
        assert!(on[3].starts_with("2 Eco · Shortest · Simplest\n"));
        assert_eq!(ui.lines().len(), 2);

        assert!(key(&mut ui, &src, UiKey::Highways));
        let off = ui.cards_text();
        assert_eq!(off.len(), 3);
        assert_eq!(
            off[..2],
            ["Tolls on · T to change", "Highways off · H to change"]
        );
        assert!(off[2].starts_with(&format!("1 {ALL_TYPES}\n")));
        assert_eq!(ui.lines().len(), 1);

        // No source: the saved highways-on result is shown.
        assert!(ui.on_key(false, UiKey::Highways).0);
        assert_eq!(ui.cards_text(), on);
    }

    #[test]
    fn each_toggle_combination_keeps_its_result() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0));
        let both_on = ui.cards_text();
        key(&mut ui, &src, UiKey::Tolls);
        let tolls_off = ui.cards_text();
        key(&mut ui, &src, UiKey::Highways);
        let both_off = ui.cards_text();
        assert_ne!(tolls_off, both_off, "the highway line differs");
        // Back through the saved results without a source.
        let _ = ui.on_key(false, UiKey::Highways);
        assert_eq!(ui.cards_text(), tolls_off);
        let _ = ui.on_key(false, UiKey::Tolls);
        assert_eq!(ui.cards_text(), both_on);
    }

    #[test]
    fn no_route_without_highways() {
        let bytes = motorway_only_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(500.0, 5.0));
        assert_eq!(ui.cards_text().len(), 3);

        key(&mut ui, &src, UiKey::Highways);
        assert_eq!(
            ui.cards_text(),
            [
                "Tolls on · T to change",
                "Highways off · H to change",
                "No route without highways"
            ]
        );
        key(&mut ui, &src, UiKey::Tolls);
        assert_eq!(ui.cards_text()[2], "No route without tolls or highways");
        assert!(ui.lines().is_empty());
    }

    #[test]
    fn no_route_with_toggles_on() {
        // Two roads with no link between them.
        let mut t = TestGraph::new();
        let a = t.node_at(at(0.0, 0.0));
        let b = t.node_at(at(600.0, 0.0));
        let c = t.node_at(at(0.0, 2000.0));
        let d = t.node_at(at(600.0, 2000.0));
        t.way(a, b);
        t.way(c, d);
        let bytes = t.build();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(100.0, 2005.0));
        assert_eq!(ui.cards_text()[2], "No route found");
    }

    #[test]
    fn pending_shows_computing() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        let req = ui.on_right_click(true, project(at(2300.0, 5.0)));
        assert_eq!(ui.cards_text()[2..], ["Computing routes…"]);
        assert!(ui.lines().is_empty());
        settle(&mut ui, &src, req);
        assert!(ui.cards_text()[2].starts_with("1 "));
    }

    #[test]
    fn stale_choices_are_ignored() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        let first = ui.set_route(at(100.0, 5.0), at(2300.0, 5.0));
        let second = ui.set_route(at(100.0, 5.0), at(2300.0, 30_000.0));
        assert!(first.id != second.id);
        let mut scratch = SearchScratch::new();
        let old = route_choices(&src, first.from, first.to, first.options, &mut scratch);
        assert!(!ui.on_choices(first.id, old), "stale id");
        assert_eq!(ui.cards_text()[2..], ["Computing routes…"]);
        settle(&mut ui, &src, Some(second));
        assert_eq!(ui.cards_text()[2], "No road within 500 m of the end");
    }

    #[test]
    fn trip_follows_selection() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        assert!(ui.trip().is_none());
        click(&mut ui, &src, at(100.0, 5.0));
        assert!(ui.trip().is_none());
        click(&mut ui, &src, at(2300.0, 5.0));
        let t = ui.trip().expect("trip");
        assert_eq!(t.route_type, RouteType::Fastest);
        assert!(t.options.tolls_allowed && t.options.highways_allowed);
        assert!(ui.selected_route().is_some());
        assert!(key(&mut ui, &src, UiKey::Digit(2)));
        assert_eq!(ui.trip().unwrap().route_type, RouteType::Eco);
        key(&mut ui, &src, UiKey::Highways);
        let t = ui.trip().unwrap();
        assert!(t.options.tolls_allowed && !t.options.highways_allowed);
    }
}
