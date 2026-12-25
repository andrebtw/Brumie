// SPDX-License-Identifier: GPL-3.0-or-later
//! Route choice state machine: right-clicks set the start and end, cards list
//! the route choices, keys pick a card or toggle tolls or highways.
//!
//! No window or GPU here, so it is testable on its own. Nothing here prints
//! or formats a position, a click or a shape (project rule 1).

use brumie_core::geo::{LonLat, WorldPoint, project, unproject};
use brumie_core::routing::{
    RouteCard, RouteError, RouteOptions, RouteType, RoutingSource, SearchScratch, route_choices,
};
use brumie_core::style::route_color;
use brumie_render_wgpu::OverlayLine;
use std::time::Instant;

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

pub struct RouteUi {
    stage: Stage,
    /// Result for the current start and end, one per toggle combination
    /// (see [`slot`](Self::slot)).
    saved: [Option<Choices>; 4],
    notice: Option<&'static str>,
    options: RouteOptions,
    /// Index among the cards of the current setting.
    selected: usize,
    scratch: SearchScratch,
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
        RouteType::NoTolls => "No tolls",
        RouteType::NoHighways => "No highways",
        RouteType::Simplest => "Simplest",
    }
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
            scratch: SearchScratch::new(),
        }
    }

    fn clear(&mut self) {
        self.stage = Stage::Empty;
        self.saved = [None, None, None, None];
        self.notice = None;
        self.selected = 0;
    }

    /// Tells the user the open pack has no routing data. Call instead of
    /// [`on_right_click`](Self::on_right_click) in that case.
    pub fn no_routing(&mut self) {
        self.clear();
        self.notice = Some("This pack has no routing data");
    }

    /// First click sets the start, the second sets the end and computes the
    /// choices, the third clears both. Returns true (the screen changed).
    pub fn on_right_click(&mut self, src: &dyn RoutingSource, at: WorldPoint) -> bool {
        match self.stage {
            Stage::Empty => {
                self.clear();
                self.stage = Stage::HasStart(unproject(at));
            }
            Stage::HasStart(from) => {
                let to = unproject(at);
                self.stage = Stage::Done { from, to };
                self.compute(src, from, to);
            }
            Stage::Done { .. } => self.clear(),
        }
        true
    }

    /// The start point when exactly one click was made.
    #[allow(dead_code)] // wired into the window in the next task
    pub fn pending_start(&self) -> Option<LonLat> {
        match self.stage {
            Stage::HasStart(p) => Some(p),
            _ => None,
        }
    }

    /// Shows the routes from `from` to `to`, replacing whatever was there.
    #[allow(dead_code)] // wired into the window in the next task
    pub fn set_route(&mut self, src: &dyn RoutingSource, from: LonLat, to: LonLat) {
        self.clear();
        self.stage = Stage::Done { from, to };
        self.compute(src, from, to);
    }

    /// Computes the choices for the current toggles and saves them.
    fn compute(&mut self, src: &dyn RoutingSource, from: LonLat, to: LonLat) {
        let t0 = Instant::now();
        let result = route_choices(src, from, to, self.options, &mut self.scratch);
        eprintln!(
            "route choices: {} searches in {} ms",
            RouteType::ALL.len(),
            t0.elapsed().as_millis()
        );
        self.selected = 0;
        self.saved[self.slot()] = Some(result);
    }

    /// Index in `saved` of the current toggle combination.
    fn slot(&self) -> usize {
        usize::from(self.options.tolls_allowed) | usize::from(self.options.highways_allowed) << 1
    }

    /// The saved result for the current toggles.
    fn current(&self) -> Option<&Choices> {
        self.saved[self.slot()].as_ref()
    }

    /// Applies a toggle change: card 1 is selected, and with a route set the
    /// saved result for the new toggles is used or computed.
    fn toggled(&mut self, src: Option<&dyn RoutingSource>) {
        self.selected = 0;
        if let Stage::Done { from, to } = self.stage
            && self.current().is_none()
            && let Some(src) = src
        {
            self.compute(src, from, to);
        }
    }

    fn current_cards(&self) -> &[RouteCard] {
        match self.current() {
            Some(Ok(cards)) => cards,
            _ => &[],
        }
    }

    /// Returns true when the screen changed. `src` is `None` when the pack
    /// has no routing data.
    pub fn on_key(&mut self, src: Option<&dyn RoutingSource>, key: UiKey) -> bool {
        match key {
            UiKey::Tolls => {
                self.options.tolls_allowed = !self.options.tolls_allowed;
                self.toggled(src);
                true
            }
            UiKey::Highways => {
                self.options.highways_allowed = !self.options.highways_allowed;
                self.toggled(src);
                true
            }
            UiKey::Digit(n) => {
                let i = usize::from(n).wrapping_sub(1);
                if i < self.current_cards().len() && i != self.selected {
                    self.selected = i;
                    true
                } else {
                    false
                }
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
            let minutes = (c.route.duration_s / 60.0).round() as u32;
            let mut detail = format!("{minutes} min · {:.1} km", c.route.length_m / 1000.0);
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack_source::{load_pack, read_public_key};
    use brumie_core::routing::testgraph::{TestGraph, offset};
    use brumie_core::routing::{RoadClass, RoutingSection};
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

    fn fixture_ui() -> (crate::pack_source::LoadedPack, RouteUi) {
        let key = (0, read_public_key(&testdata("dev.pub")).unwrap());
        let pack = load_pack(&testdata("clermont.brumiepack"), &[key]).expect("loads");
        (pack, RouteUi::new())
    }

    fn click(ui: &mut RouteUi, src: &dyn RoutingSource, p: LonLat) {
        ui.on_right_click(src, project(p));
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
    }

    #[test]
    fn set_route_computes_cards() {
        let (pack, mut ui) = fixture_ui();
        let src = pack.routing().expect("routing");
        click(&mut ui, &src, JAUDE);
        ui.set_route(&src, JAUDE, STATION);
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

    /// A fast 110 km/h shortcut of `class` (a toll road when `toll`) and a
    /// slow free detour (as in core's route tests).
    fn shortcut_graph(class: RoadClass, toll: bool) -> Vec<u8> {
        let mut t = TestGraph::new();
        let o = t.node_at(at(0.0, 0.0));
        let a = t.node_at(at(200.0, 0.0));
        let b = t.node_at(at(2200.0, 0.0));
        let e = t.node_at(at(2400.0, 0.0));
        let c = t.node_at(at(200.0, 400.0));
        let d = t.node_at(at(2200.0, 400.0));
        t.way(o, a);
        let fast = t.way_class(a, b, class);
        t.edge_mut(fast).toll = toll;
        t.edge_mut(fast).speed_kmh = [110, 110];
        t.way(a, c);
        t.way(c, d);
        t.way(d, b);
        t.way(b, e);
        t.build()
    }

    fn toll_graph() -> Vec<u8> {
        shortcut_graph(RoadClass::Primary, true)
    }

    fn motorway_graph() -> Vec<u8> {
        shortcut_graph(RoadClass::Motorway, false)
    }

    /// The toggle lines with both toggles on.
    const ON: [&str; 2] = ["Tolls on · T to change", HIGHWAYS_ON];
    const HIGHWAYS_ON: &str = "Highways on · H to change";

    const ALL_TYPES: &str = "Fastest · Eco · Shortest · No tolls · No highways · Simplest";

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
        assert!(ui.on_key(None, UiKey::Tolls));
        assert_eq!(ui.cards_text(), ["Tolls off · T to change", HIGHWAYS_ON]);
        assert!(ui.on_key(None, UiKey::Highways));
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
        assert!(on[3].starts_with("2 No tolls") && !on[3].contains(" · tolls"));
        assert_eq!(ui.lines().len(), 2);

        assert!(ui.on_key(Some(&src), UiKey::Tolls));
        let off = ui.cards_text();
        assert_eq!(off.len(), 3);
        assert_eq!(off[..2], ["Tolls off · T to change", HIGHWAYS_ON]);
        assert!(off[2].starts_with(&format!("1 {ALL_TYPES}\n")));
        assert!(!off[2].contains(" · tolls"));
        assert_eq!(ui.lines().len(), 1);

        // No source: the saved tolls-on result is shown.
        assert!(ui.on_key(None, UiKey::Tolls));
        assert_eq!(ui.cards_text(), on);
        assert_eq!(ui.lines().len(), 2);
    }

    #[test]
    fn toggle_before_route_applies_to_next() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        assert!(ui.on_key(Some(&src), UiKey::Tolls));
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
        // No tolls cannot route here, so the card has the other five types.
        assert!(text[2].starts_with("1 Fastest · Eco · Shortest · No highways · Simplest\n"));
        assert!(text[2].contains(" · tolls"));

        assert!(ui.on_key(Some(&src), UiKey::Tolls));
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
        ui.on_key(Some(&src), UiKey::Tolls);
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
        ui.on_key(Some(&src), UiKey::Tolls);
        assert_eq!(ui.cards_text().len(), 3);
        click(&mut ui, &src, at(100.0, 5.0)); // clears both
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0)); // tolls off
        assert_eq!(ui.cards_text().len(), 3);
        ui.on_key(Some(&src), UiKey::Tolls);
        let text = ui.cards_text();
        assert_eq!(text.len(), 4, "two route cards, not the old error");
        assert!(text[2].starts_with("1 Fastest"));
    }

    #[test]
    fn toggle_resets_selection() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0));
        assert!(ui.on_key(Some(&src), UiKey::Digit(2)));
        assert!(ui.cards()[3].selected);
        ui.on_key(Some(&src), UiKey::Tolls);
        assert!(ui.cards()[2].selected);
        assert!(!ui.on_key(Some(&src), UiKey::Digit(2)));
        let lines = ui.lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].width_px, 8.0);
    }

    #[test]
    fn toggle_without_routing() {
        let mut ui = RouteUi::new();
        ui.no_routing();
        assert!(ui.on_key(None, UiKey::Tolls));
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
        let no_tolls = route_color(RouteType::NoTolls);

        let lines = ui.lines();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].width_px, 5.0);
        assert_eq!(lines[0].color, no_tolls);
        assert_eq!(lines[1].width_px, 8.0);
        assert_eq!(lines[1].color, fastest);

        assert!(ui.on_key(Some(&src), UiKey::Digit(2)));
        let lines = ui.lines();
        assert_eq!(lines[0].color, fastest);
        assert_eq!(lines[0].width_px, 5.0);
        assert_eq!(lines[1].color, no_tolls);
        assert_eq!(lines[1].width_px, 8.0);
        // Keys past the last card do nothing.
        assert!(!ui.on_key(Some(&src), UiKey::Digit(6)));
        assert!(!ui.on_key(Some(&src), UiKey::Digit(0)));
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
        assert!(on[3].starts_with("2 No highways\n"));
        assert_eq!(ui.lines().len(), 2);

        assert!(ui.on_key(Some(&src), UiKey::Highways));
        let off = ui.cards_text();
        assert_eq!(off.len(), 3);
        assert_eq!(
            off[..2],
            ["Tolls on · T to change", "Highways off · H to change"]
        );
        assert!(off[2].starts_with(&format!("1 {ALL_TYPES}\n")));
        assert_eq!(ui.lines().len(), 1);

        // No source: the saved highways-on result is shown.
        assert!(ui.on_key(None, UiKey::Highways));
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
        ui.on_key(Some(&src), UiKey::Tolls);
        let tolls_off = ui.cards_text();
        ui.on_key(Some(&src), UiKey::Highways);
        let both_off = ui.cards_text();
        assert_ne!(tolls_off, both_off, "the highway line differs");
        // Back through the saved results without a source.
        ui.on_key(None, UiKey::Highways);
        assert_eq!(ui.cards_text(), tolls_off);
        ui.on_key(None, UiKey::Tolls);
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

        ui.on_key(Some(&src), UiKey::Highways);
        assert_eq!(
            ui.cards_text(),
            [
                "Tolls on · T to change",
                "Highways off · H to change",
                "No route without highways"
            ]
        );
        ui.on_key(Some(&src), UiKey::Tolls);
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
}
