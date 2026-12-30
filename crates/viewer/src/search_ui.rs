// SPDX-License-Identifier: GPL-3.0-or-later
//! Search box state: the query, the result rows and the selection.
//!
//! No window or GPU here, so it is testable on its own. The only output is
//! the line `search: N results in X ms` on stderr: never the query, a result
//! or a position (project rule 1).

use brumie_core::geo::LonLat;
use brumie_core::search::{
    self, Entry, EntryKind, MAX_QUERY_BYTES, SearchIndex, category, format_house,
};
use std::time::Instant;

/// Most rows shown.
const MAX_ROWS: usize = 8;

/// The name (the category's French label for an unnamed place), then the
/// line built from the entry's fields.
fn row_text(idx: &SearchIndex, e: &Entry) -> String {
    let label = category(e.category).map_or("", |c| c.label);
    let commune = e
        .commune
        .and_then(|id| idx.entry(id))
        .map_or("", |c| c.name);
    let mut street = String::new();
    if let Some((n, s)) = e.house {
        format_house(n, s, &mut street);
        street.push(' ');
    }
    street.push_str(e.street);
    let postcode_commune = format!("{} {commune}", e.detail);
    let (name, parts) = match e.kind {
        EntryKind::Commune => (e.name, vec![e.detail]),
        EntryKind::Street => (e.name, vec![postcode_commune.trim()]),
        EntryKind::Locality => (e.name, vec![commune]),
        EntryKind::Place if e.name.is_empty() => (label, vec![street.as_str(), commune]),
        EntryKind::Place => (e.name, vec![label, street.as_str(), commune]),
    };
    let parts: Vec<&str> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    format!("{name}  {}", parts.join(", "))
}

/// A key the search box reacts to (text goes through `on_text`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchKey {
    Backspace,
    Up,
    Down,
    Enter,
    Escape,
}

/// What a key did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SearchOutcome {
    /// Nothing changed.
    Ignored,
    /// The box changed: redraw.
    Changed,
    /// A result was chosen (the box is now closed).
    Picked(LonLat),
}

/// What the overlay draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchView {
    pub query: String,
    /// Row text and whether the row is selected.
    pub rows: Vec<(String, bool)>,
    pub notice: Option<&'static str>,
}

pub struct SearchUi {
    open: bool,
    query: String,
    rows: Vec<String>,
    positions: Vec<LonLat>,
    selected: usize,
    no_index: bool,
    scratch: search::SearchScratch,
}

impl Default for SearchUi {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchUi {
    pub fn new() -> Self {
        Self {
            open: false,
            query: String::new(),
            rows: Vec::new(),
            positions: Vec::new(),
            selected: 0,
            no_index: false,
            scratch: search::SearchScratch::new(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the box. Without a search index the notice shows at once.
    pub fn open(&mut self, has_index: bool) {
        self.open = true;
        self.no_index = !has_index;
    }

    fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.rows.clear();
        self.positions.clear();
        self.selected = 0;
        self.no_index = false;
    }

    /// Runs the query again and rebuilds the rows. The selection goes back
    /// to the first row.
    fn refresh(&mut self, idx: Option<&SearchIndex>, reference: LonLat) {
        self.rows.clear();
        self.positions.clear();
        self.selected = 0;
        self.no_index = idx.is_none();
        let Some(idx) = idx else { return };
        if self.query.is_empty() {
            return;
        }
        let t0 = Instant::now();
        let results = search::search(idx, &self.query, reference, &mut self.scratch, MAX_ROWS);
        eprintln!(
            "search: {} results in {} ms",
            results.len(),
            t0.elapsed().as_millis()
        );
        for r in results.iter().take(MAX_ROWS) {
            let mut text = String::new();
            if let Some((n, s)) = r.house {
                format_house(n, s, &mut text);
                text.push(' ');
            }
            text.push_str(&row_text(idx, &r.entry));
            if !r.number_found {
                text.push_str(" (n° introuvable)");
            }
            self.rows.push(text);
            self.positions.push(r.pos);
        }
    }

    /// Typed text. Returns true when the visible state changed.
    pub fn on_text(&mut self, idx: Option<&SearchIndex>, text: &str, reference: LonLat) -> bool {
        if !self.open {
            return false;
        }
        let mut changed = false;
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.query.len() + c.len_utf8() > MAX_QUERY_BYTES {
                break;
            }
            self.query.push(c);
            changed = true;
        }
        if changed {
            self.refresh(idx, reference);
        }
        changed
    }

    pub fn on_key(
        &mut self,
        idx: Option<&SearchIndex>,
        key: SearchKey,
        reference: LonLat,
    ) -> SearchOutcome {
        if !self.open {
            return SearchOutcome::Ignored;
        }
        match key {
            SearchKey::Escape => {
                self.close();
                SearchOutcome::Changed
            }
            SearchKey::Backspace => {
                if self.query.pop().is_none() {
                    return SearchOutcome::Ignored;
                }
                self.refresh(idx, reference);
                SearchOutcome::Changed
            }
            SearchKey::Up => {
                if self.selected == 0 {
                    return SearchOutcome::Ignored;
                }
                self.selected -= 1;
                SearchOutcome::Changed
            }
            SearchKey::Down => {
                if self.selected + 1 >= self.rows.len() {
                    return SearchOutcome::Ignored;
                }
                self.selected += 1;
                SearchOutcome::Changed
            }
            SearchKey::Enter => match self.positions.get(self.selected).copied() {
                Some(pos) => {
                    self.close();
                    SearchOutcome::Picked(pos)
                }
                None => SearchOutcome::Ignored,
            },
        }
    }

    pub fn view(&self) -> Option<SearchView> {
        if !self.open {
            return None;
        }
        Some(SearchView {
            query: self.query.clone(),
            rows: self
                .rows
                .iter()
                .enumerate()
                .map(|(i, r)| (r.clone(), i == self.selected))
                .collect(),
            notice: self.no_index.then_some("no search data"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::search::{BuildEntry, EntryKind, HouseNumber, IndexBuilder};

    const REF: LonLat = LonLat {
        lon: 3.08,
        lat: 45.78,
    };

    fn entry(kind: EntryKind, name: &str, detail: &str, lon: f64) -> BuildEntry {
        BuildEntry {
            kind,
            category: 0,
            commune: None,
            pos: LonLat { lon, lat: 45.78 },
            name: name.into(),
            detail: detail.into(),
            street: String::new(),
            house: None,
            features: vec![],
            search_context: vec![],
            numbers: vec![],
        }
    }

    fn index_bytes() -> Vec<u8> {
        let mut b = IndexBuilder::new();
        let commune = b.add(entry(
            EntryKind::Commune,
            "Clermont-Ferrand",
            "Puy-de-Dôme",
            3.08,
        ));
        let street = |name, lon| BuildEntry {
            commune: Some(commune),
            ..entry(EntryKind::Street, name, "63000", lon)
        };
        b.add(street("Rue Blatin", 3.10));
        b.add(street("Rue Blatin Haute", 3.11));
        let mut s = street("Rue Pascal", 3.12);
        s.numbers = vec![
            HouseNumber {
                number: 10,
                suffix: 1,
                pos: LonLat {
                    lon: 3.1201,
                    lat: 45.78,
                },
            },
            HouseNumber {
                number: 12,
                suffix: 0,
                pos: LonLat {
                    lon: 3.1202,
                    lat: 45.78,
                },
            },
        ];
        b.add(s);
        b.finish()
    }

    fn open_ui() -> SearchUi {
        let mut ui = SearchUi::new();
        ui.open(true);
        ui
    }

    #[test]
    fn typing_updates_results() {
        let bytes = index_bytes();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = open_ui();
        assert!(ui.on_text(Some(&idx), "blatin", REF));
        let v = ui.view().unwrap();
        assert_eq!(v.rows.len(), 2);
        assert_eq!(v.rows[0].0, "Rue Blatin  63000 Clermont-Ferrand");
        assert!(v.rows[0].1 && !v.rows[1].1);
        assert_eq!(v.query, "blatin");
    }

    #[test]
    fn typing_while_closed_does_nothing() {
        let bytes = index_bytes();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = SearchUi::new();
        assert!(!ui.on_text(Some(&idx), "blatin", REF));
        assert!(ui.view().is_none());
    }

    #[test]
    fn query_is_capped() {
        let mut ui = open_ui();
        ui.on_text(None, &"é".repeat(MAX_QUERY_BYTES), REF);
        assert!(ui.view().unwrap().query.len() <= MAX_QUERY_BYTES);
        assert!(!ui.on_text(None, "x", REF) || ui.view().unwrap().query.len() <= MAX_QUERY_BYTES);
    }

    #[test]
    fn arrows_move_selection_and_clamp() {
        let bytes = index_bytes();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = open_ui();
        ui.on_text(Some(&idx), "blatin", REF);
        let sel = |ui: &SearchUi| ui.view().unwrap().rows.iter().position(|r| r.1).unwrap();
        assert_eq!(
            ui.on_key(Some(&idx), SearchKey::Up, REF),
            SearchOutcome::Ignored
        );
        assert_eq!(sel(&ui), 0);
        assert_eq!(
            ui.on_key(Some(&idx), SearchKey::Down, REF),
            SearchOutcome::Changed
        );
        assert_eq!(sel(&ui), 1);
        assert_eq!(
            ui.on_key(Some(&idx), SearchKey::Down, REF),
            SearchOutcome::Ignored
        );
        assert_eq!(sel(&ui), 1);
        // New results reset the selection.
        ui.on_text(Some(&idx), " h", REF);
        assert_eq!(sel(&ui), 0);
    }

    #[test]
    fn enter_picks_selected_position() {
        let bytes = index_bytes();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = open_ui();
        ui.on_text(Some(&idx), "blatin", REF);
        ui.on_key(Some(&idx), SearchKey::Down, REF);
        let out = ui.on_key(Some(&idx), SearchKey::Enter, REF);
        assert_eq!(
            out,
            SearchOutcome::Picked(LonLat {
                lon: 3.11,
                lat: 45.78
            })
        );
        assert!(!ui.is_open());
        assert!(ui.view().is_none());
    }

    #[test]
    fn enter_picks_house_number_position() {
        let bytes = index_bytes();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = open_ui();
        ui.on_text(Some(&idx), "10 bis rue pascal", REF);
        let v = ui.view().unwrap();
        assert_eq!(v.rows[0].0, "10 bis Rue Pascal  63000 Clermont-Ferrand");
        let out = ui.on_key(Some(&idx), SearchKey::Enter, REF);
        assert_eq!(
            out,
            SearchOutcome::Picked(LonLat {
                lon: 3.1201,
                lat: 45.78
            })
        );
    }

    #[test]
    fn enter_without_results_ignored() {
        let bytes = index_bytes();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = open_ui();
        assert_eq!(
            ui.on_key(Some(&idx), SearchKey::Enter, REF),
            SearchOutcome::Ignored
        );
        ui.on_text(Some(&idx), "zzzzqqqq", REF);
        assert_eq!(
            ui.on_key(Some(&idx), SearchKey::Enter, REF),
            SearchOutcome::Ignored
        );
        assert!(ui.is_open());
    }

    #[test]
    fn escape_closes() {
        let bytes = index_bytes();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = open_ui();
        ui.on_text(Some(&idx), "blatin", REF);
        assert_eq!(
            ui.on_key(Some(&idx), SearchKey::Escape, REF),
            SearchOutcome::Changed
        );
        assert!(!ui.is_open());
        ui.open(true);
        let v = ui.view().unwrap();
        assert!(v.query.is_empty() && v.rows.is_empty());
    }

    #[test]
    fn backspace_edits() {
        let bytes = index_bytes();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = open_ui();
        assert_eq!(
            ui.on_key(Some(&idx), SearchKey::Backspace, REF),
            SearchOutcome::Ignored
        );
        ui.on_text(Some(&idx), "blatinx", REF);
        ui.on_key(Some(&idx), SearchKey::Backspace, REF);
        let v = ui.view().unwrap();
        assert_eq!(v.query, "blatin");
        assert_eq!(v.rows.len(), 2);
        for _ in 0..6 {
            ui.on_key(Some(&idx), SearchKey::Backspace, REF);
        }
        let v = ui.view().unwrap();
        assert!(v.query.is_empty() && v.rows.is_empty());
    }

    #[test]
    fn no_index_notice() {
        let mut ui = open_ui();
        assert!(ui.on_text(None, "a", REF));
        let v = ui.view().unwrap();
        assert_eq!(v.notice, Some("no search data"));
        assert!(v.rows.is_empty());
        assert_eq!(
            ui.on_key(None, SearchKey::Enter, REF),
            SearchOutcome::Ignored
        );
    }

    #[test]
    fn no_index_notice_shows_on_open() {
        let mut ui = SearchUi::new();
        ui.open(false);
        assert_eq!(ui.view().unwrap().notice, Some("no search data"));
        ui.open(true);
        assert_eq!(ui.view().unwrap().notice, None);
    }

    #[test]
    fn number_missing_label() {
        let bytes = index_bytes();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = open_ui();
        ui.on_text(Some(&idx), "99 rue pascal", REF);
        let v = ui.view().unwrap();
        assert!(
            v.rows[0].0.starts_with("99 Rue Pascal  "),
            "{}",
            v.rows[0].0
        );
        assert!(v.rows[0].0.ends_with(" (n° introuvable)"));
    }

    #[test]
    fn rows_are_built_from_the_fields() {
        let mut b = IndexBuilder::new();
        let commune = b.add(entry(EntryKind::Commune, "Chamalières", "Puy-de-Dôme", 3.0));
        let parking = brumie_core::search::CATEGORIES
            .iter()
            .find(|c| c.words.contains(&"parking"))
            .unwrap()
            .id;
        let place = |name, street: &str, house| BuildEntry {
            category: parking,
            commune: Some(commune),
            street: street.into(),
            house,
            ..entry(EntryKind::Place, name, "", 3.0)
        };
        b.add(place("Jaude", "Rue Blatin", Some((18, 1))));
        b.add(place("", "", None));
        let bytes = b.finish();
        let idx = SearchIndex::open(&bytes).unwrap();
        let row = |id| row_text(&idx, &idx.entry(id).unwrap());
        assert_eq!(row(0), "Chamalières  Puy-de-Dôme");
        assert_eq!(row(1), "Jaude  Parking, 18 bis Rue Blatin, Chamalières");
        assert_eq!(row(2), "Parking  Chamalières");
    }

    #[test]
    fn at_most_eight_rows() {
        let mut b = IndexBuilder::new();
        for i in 0..12 {
            b.add(entry(
                EntryKind::Street,
                &format!("Rue Test {i}"),
                "c",
                3.0 + f64::from(i) / 100.0,
            ));
        }
        let bytes = b.finish();
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut ui = open_ui();
        ui.on_text(Some(&idx), "rue test", REF);
        assert_eq!(ui.view().unwrap().rows.len(), 8);
    }
}
