// SPDX-License-Identifier: GPL-3.0-or-later
//! Route choice state machine: right-clicks set the start and end, cards list
//! the route choices, keys pick a card or toggle tolls.
//!
//! No window or GPU here, so it is testable on its own. Nothing here prints
//! or formats a position, a click or a shape (project rule 1).

use brumie_core::geo::{LonLat, WorldPoint, project, unproject};
use brumie_core::routing::{
    RouteCard, RouteError, RouteType, RoutingSource, SearchScratch, route_choices, visible_cards,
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
    Done,
}

pub struct RouteUi {
    stage: Stage,
    start: Option<LonLat>,
    cards: Vec<RouteCard>,
    message: Option<String>,
    tolls_allowed: bool,
    /// Index among the visible cards.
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
            start: None,
            cards: Vec::new(),
            message: None,
            tolls_allowed: true,
            selected: 0,
            scratch: SearchScratch::new(),
        }
    }

    fn clear(&mut self) {
        self.stage = Stage::Empty;
        self.start = None;
        self.cards.clear();
        self.message = None;
        self.selected = 0;
    }

    /// Tells the user the open pack has no routing data. Call instead of
    /// [`on_right_click`](Self::on_right_click) in that case.
    pub fn no_routing(&mut self) {
        self.clear();
        self.message = Some("This pack has no routing data".to_string());
    }

    /// First click sets the start, the second sets the end and computes the
    /// choices, the third clears both. Returns true (the screen changed).
    pub fn on_right_click(&mut self, src: &dyn RoutingSource, at: WorldPoint) -> bool {
        match self.stage {
            Stage::Empty => {
                self.clear();
                self.start = Some(unproject(at));
                self.stage = Stage::HasStart(unproject(at));
            }
            Stage::HasStart(start) => {
                self.compute(src, start, unproject(at));
                self.stage = Stage::Done;
            }
            Stage::Done => self.clear(),
        }
        true
    }

    fn compute(&mut self, src: &dyn RoutingSource, from: LonLat, to: LonLat) {
        let t0 = Instant::now();
        let result = route_choices(src, from, to, true, &mut self.scratch);
        eprintln!(
            "route choices: {} searches in {} ms",
            RouteType::ALL.len(),
            t0.elapsed().as_millis()
        );
        self.selected = 0;
        match result {
            Ok(cards) => {
                self.cards = cards;
                self.message = None;
            }
            Err(e) => {
                self.cards.clear();
                self.message = Some(error_text(e).to_string());
            }
        }
    }

    /// Returns true when the screen changed.
    pub fn on_key(&mut self, key: UiKey) -> bool {
        match key {
            UiKey::Tolls => {
                self.tolls_allowed = !self.tolls_allowed;
                self.selected = 0;
                true
            }
            UiKey::Digit(n) => {
                let i = usize::from(n).wrapping_sub(1);
                let count = visible_cards(&self.cards, self.tolls_allowed).0.len();
                if i < count && i != self.selected {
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
        let mut out = Vec::new();
        if let Stage::HasStart(_) = self.stage {
            out.push(CardView {
                text: "Start set: right-click the end".to_string(),
                swatch: None,
                selected: false,
            });
        }
        if let Some(m) = &self.message {
            out.push(CardView {
                text: m.clone(),
                swatch: None,
                selected: false,
            });
        }
        let (shown, hidden) = visible_cards(&self.cards, self.tolls_allowed);
        for (i, c) in shown.iter().enumerate() {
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
        if hidden > 0 {
            out.push(CardView {
                text: format!("{hidden} route(s) hidden: they use tolls"),
                swatch: None,
                selected: false,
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
        let (shown, _) = visible_cards(&self.cards, self.tolls_allowed);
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
        assert!(text[0].starts_with("1 "), "first card is numbered 1");
        assert!(text[0].contains(" min · "));
        assert!(text[0].contains(" km"));
        assert!(!ui.lines().is_empty());
        assert_eq!(ui.lines().len(), text.len());
    }

    #[test]
    fn third_click_clears() {
        let (pack, mut ui) = fixture_ui();
        let src = pack.routing().expect("routing");
        click(&mut ui, &src, JAUDE);
        click(&mut ui, &src, STATION);
        click(&mut ui, &src, JAUDE);
        assert!(ui.cards_text().is_empty());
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

    /// A fast toll road and a slow free detour (as in core's route tests).
    fn toll_graph() -> Vec<u8> {
        let mut t = TestGraph::new();
        let o = t.node_at(at(0.0, 0.0));
        let a = t.node_at(at(200.0, 0.0));
        let b = t.node_at(at(2200.0, 0.0));
        let e = t.node_at(at(2400.0, 0.0));
        let c = t.node_at(at(200.0, 400.0));
        let d = t.node_at(at(2200.0, 400.0));
        t.way(o, a);
        let toll = t.way_class(a, b, RoadClass::Primary);
        t.edge_mut(toll).toll = true;
        t.edge_mut(toll).speed_kmh = [110, 110];
        t.way(a, c);
        t.way(c, d);
        t.way(d, b);
        t.way(b, e);
        t.build()
    }

    #[test]
    fn toll_toggle_hides_and_explains() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 5.0));
        let text = ui.cards_text();
        assert_eq!(text.len(), 2);
        assert!(text[0].contains("Fastest") && text[0].contains("tolls"));
        assert!(text[1].contains("No tolls") && !text[1].contains(" · tolls"));

        assert!(ui.on_key(UiKey::Tolls));
        let text = ui.cards_text();
        assert_eq!(text.len(), 2);
        assert!(text[0].contains("No tolls"));
        assert_eq!(text[1], "1 route(s) hidden: they use tolls");
        assert_eq!(ui.lines().len(), 1);

        ui.on_key(UiKey::Tolls);
        assert_eq!(ui.cards_text().len(), 2);
        assert!(!ui.cards_text().join("|").contains("hidden"));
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

        assert!(ui.on_key(UiKey::Digit(2)));
        let lines = ui.lines();
        assert_eq!(lines[0].color, fastest);
        assert_eq!(lines[0].width_px, 5.0);
        assert_eq!(lines[1].color, no_tolls);
        assert_eq!(lines[1].width_px, 8.0);
        // Keys past the last card do nothing.
        assert!(!ui.on_key(UiKey::Digit(6)));
        assert!(!ui.on_key(UiKey::Digit(0)));
    }

    #[test]
    fn errors_show_as_a_line() {
        let bytes = toll_graph();
        let src = RoutingSection::open(&bytes).unwrap();
        let mut ui = RouteUi::new();
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(2300.0, 30_000.0));
        assert_eq!(ui.cards_text(), ["No road within 500 m of the end"]);
        // Third click clears, then a far start and a near end.
        click(&mut ui, &src, at(100.0, 5.0));
        click(&mut ui, &src, at(-30_000.0, 5.0));
        click(&mut ui, &src, at(100.0, 5.0));
        assert_eq!(ui.cards_text(), ["No road within 500 m of the start"]);
        assert!(ui.lines().is_empty());
    }
}
