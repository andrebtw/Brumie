// SPDX-License-Identifier: GPL-3.0-or-later
//! Default day and night base-map styles for Planetiler's OpenMapTiles layers.
//!
//! The style is a Rust table for now; the style source format and per-tier
//! compilation come in a later plan. Navigation violet, hazard orange and
//! closure red are reserved and never used by base-map rules.

use crate::atlas::FontWeight;
use crate::mvt::{Feature, Layer, Value};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba(pub [u8; 4]);

#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub background: Rgba,
    pub rules: Vec<Rule>,
    pub labels: LabelPalette,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub layer: &'static str,
    pub filter: Filter,
    pub paint: Paint,
    pub order: i16,
    pub min_zoom: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    Any,
    Eq(&'static str, &'static str),
    In(&'static str, &'static [&'static str]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    Fill(Rgba),
    Line { color: Rgba, width: Width },
}

/// Line width in logical px, by style zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Width {
    Fixed(f32),
    /// `(style zoom, px)` ascending; linear between stops, constant outside.
    Stops(&'static [(u8, f32)]),
}

impl Width {
    pub fn at(&self, style_zoom: u8) -> f32 {
        match *self {
            Width::Fixed(w) => w,
            Width::Stops(stops) => {
                let Some(&(z0, w0)) = stops.first() else {
                    return 0.0;
                };
                if style_zoom <= z0 {
                    return w0;
                }
                for pair in stops.windows(2) {
                    let ((za, wa), (zb, wb)) = (pair[0], pair[1]);
                    if style_zoom <= zb {
                        let t = f32::from(style_zoom - za) / f32::from(zb - za);
                        return wa + (wb - wa) * t;
                    }
                }
                stops[stops.len() - 1].1
            }
        }
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    Rgba([r, g, b, 0xff])
}

/// Reserved colors: must not appear in base-map rules.
pub const NAV_VIOLET: Rgba = rgb(0x7C, 0x3A, 0xED);
pub const NAV_VIOLET_NIGHT: Rgba = rgb(0x9B, 0x6B, 0xFF);
pub const HAZARD_ORANGE: Rgba = rgb(0xFF, 0x7A, 0x2F);
pub const CLOSURE_RED: Rgba = rgb(0xE5, 0x33, 0x2A);

/// Reserved: police reports (never used by base-map or label colors).
pub const POLICE_BLUE: Rgba = rgb(0x33, 0x46, 0xC9);

/// Text style of one label role. Size is logical px at depth 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextPaint {
    pub color: Rgba,
    pub halo: Rgba,
    pub size_px: f32,
    pub weight: FontWeight,
    pub uppercase: bool,
    pub letter_spacing_em: f32,
}

/// Label colors and sizes (docs/design/README.md, "Labels").
#[derive(Clone, Debug, PartialEq)]
pub struct LabelPalette {
    pub street: TextPaint,
    pub city: TextPaint,
    pub town: TextPaint,
    pub village: TextPaint,
    pub neighbourhood: TextPaint,
    pub poi: TextPaint,
    pub house_number: TextPaint,
    /// Disc colors in `PoiClass` order: Pharmacy, Grocery, Bakery,
    /// Restaurant, Fuel, Parking, Other.
    pub icon_fill: [Rgba; 7],
    pub icon_symbol: Rgba,
    pub price_fill: Rgba,
    pub price_border: Rgba,
    pub price_text: TextPaint,
}

const fn text(color: Rgba, halo: Rgba, size_px: f32, weight: FontWeight) -> TextPaint {
    TextPaint {
        color,
        halo,
        size_px,
        weight,
        uppercase: false,
        letter_spacing_em: 0.0,
    }
}

const ICON_FILL: [Rgba; 7] = [
    rgb(0x2E, 0x8B, 0x57),
    rgb(0x7A, 0x6A, 0x9E),
    rgb(0x9A, 0x7B, 0x4F),
    rgb(0x9A, 0x7B, 0x4F),
    rgb(0x5B, 0x64, 0x72),
    rgb(0x3D, 0x63, 0xC9),
    rgb(0x7D, 0x85, 0x90),
];

impl LabelPalette {
    pub fn day() -> LabelPalette {
        use FontWeight::{Bold, SemiBold};
        let halo = rgb(0xF2, 0xF0, 0xEB);
        let city = rgb(0x2B, 0x2F, 0x36);
        LabelPalette {
            street: text(rgb(0x3A, 0x3F, 0x47), halo, 12.5, SemiBold),
            city: text(city, halo, 16.0, Bold),
            town: text(city, halo, 14.0, Bold),
            village: text(city, halo, 12.5, SemiBold),
            neighbourhood: TextPaint {
                uppercase: true,
                letter_spacing_em: 0.14,
                ..text(rgb(0x5A, 0x56, 0x6E), halo, 12.0, Bold)
            },
            poi: text(rgb(0x6B, 0x71, 0x7C), halo, 11.5, SemiBold),
            house_number: text(rgb(0x8A, 0x91, 0x9C), halo, 10.0, SemiBold),
            icon_fill: ICON_FILL,
            icon_symbol: rgb(0xFF, 0xFF, 0xFF),
            price_fill: rgb(0xFF, 0xFF, 0xFF),
            price_border: rgb(0xC9, 0xCD, 0xD3),
            price_text: text(rgb(0x22, 0x26, 0x2C), rgb(0xFF, 0xFF, 0xFF), 11.0, Bold),
        }
    }

    pub fn night() -> LabelPalette {
        use FontWeight::{Bold, SemiBold};
        let halo = rgb(0x11, 0x14, 0x18);
        let city = rgb(0xE8, 0xEA, 0xEE);
        LabelPalette {
            street: text(rgb(0xD7, 0xDB, 0xE2), halo, 12.5, SemiBold),
            city: text(city, halo, 16.0, Bold),
            town: text(city, halo, 14.0, Bold),
            village: text(city, halo, 12.5, SemiBold),
            neighbourhood: TextPaint {
                uppercase: true,
                letter_spacing_em: 0.14,
                ..text(rgb(0xA3, 0x9D, 0xC0), halo, 12.0, Bold)
            },
            poi: text(rgb(0xA9, 0xB0, 0xBB), halo, 11.5, SemiBold),
            house_number: text(rgb(0x8A, 0x91, 0x9C), halo, 10.0, SemiBold),
            icon_fill: ICON_FILL,
            icon_symbol: rgb(0xFF, 0xFF, 0xFF),
            price_fill: rgb(0x2A, 0x2F, 0x37),
            price_border: rgb(0x3A, 0x40, 0x4A),
            price_text: text(rgb(0xE8, 0xEA, 0xEE), rgb(0x2A, 0x2F, 0x37), 11.0, Bold),
        }
    }

    /// Every color, for the reserved-color checks.
    pub fn colors(&self) -> Vec<Rgba> {
        let mut v = Vec::new();
        for t in [
            &self.street,
            &self.city,
            &self.town,
            &self.village,
            &self.neighbourhood,
            &self.poi,
            &self.house_number,
            &self.price_text,
        ] {
            v.push(t.color);
            v.push(t.halo);
        }
        v.extend_from_slice(&self.icon_fill);
        v.extend([self.icon_symbol, self.price_fill, self.price_border]);
        v
    }
}

/// Colors of the navigation overlay that depend on day or night.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayColors {
    /// Fill of the route ahead (also the puck and the destination pin).
    pub route: Rgba,
    /// Outline of the route, under its fill.
    pub route_casing: Rgba,
    /// The part of the route already driven.
    pub trail: Rgba,
}

impl OverlayColors {
    pub const DAY: Self = Self {
        route: NAV_VIOLET,
        route_casing: rgb(0x4C, 0x1D, 0x95),
        trail: rgb(0xA9, 0xB0, 0xBB),
    };
    pub const NIGHT: Self = Self {
        route: NAV_VIOLET_NIGHT,
        route_casing: rgb(0x2E, 0x10, 0x65),
        trail: rgb(0x4B, 0x51, 0x5B),
    };
}

/// Text color on a fill of [`route_color`]: dark on gold, white on the
/// others (docs/design/README.md).
pub fn route_ink(t: crate::routing::RouteType) -> Rgba {
    match t {
        crate::routing::RouteType::Fastest => rgb(0x2B, 0x2F, 0x36),
        _ => rgb(0xFF, 0xFF, 0xFF),
    }
}

/// Fixed color of each route type (docs/design/README.md).
pub fn route_color(t: crate::routing::RouteType) -> Rgba {
    use crate::routing::RouteType as T;
    match t {
        T::Fastest => rgb(0xE3, 0xB5, 0x05),
        T::Eco => rgb(0x1F, 0xA4, 0x63),
        T::Shortest => rgb(0x0F, 0xB5, 0xC9),
        T::Simplest => rgb(0x8C, 0x97, 0xA6),
    }
}

struct Palette {
    background: Rgba,
    water: Rgba,
    landcover: Rgba,
    landuse: Rgba,
    park: Rgba,
    building: Rgba,
    boundary: Rgba,
    motorway: Rgba,
    trunk: Rgba,
    primary: Rgba,
    secondary: Rgba,
    tertiary: Rgba,
    minor: Rgba,
    casing: Rgba,
    major_casing: Rgba,
}

const DAY: Palette = Palette {
    background: rgb(0xF2, 0xF0, 0xEB),
    water: rgb(0xB8, 0xD4, 0xE3),
    landcover: rgb(0xDD, 0xE8, 0xD0),
    landuse: rgb(0xE8, 0xE5, 0xDC),
    park: rgb(0xCF, 0xE3, 0xC4),
    building: rgb(0xDA, 0xD6, 0xCE),
    boundary: rgb(0x9A, 0x94, 0x9E),
    motorway: rgb(0xE3, 0xE0, 0xEF),
    trunk: rgb(0xEE, 0xEC, 0xF4),
    primary: rgb(0xFF, 0xFF, 0xFF),
    secondary: rgb(0xFB, 0xFB, 0xF8),
    tertiary: rgb(0xF7, 0xF6, 0xF2),
    minor: rgb(0xFA, 0xF9, 0xF6),
    casing: rgb(0xE4, 0xE0, 0xD8),
    major_casing: rgb(0xBC, 0xB7, 0xD0),
};

const NIGHT: Palette = Palette {
    background: rgb(0x11, 0x14, 0x18),
    water: rgb(0x1A, 0x26, 0x33),
    landcover: rgb(0x16, 0x1D, 0x1B),
    landuse: rgb(0x15, 0x18, 0x1C),
    park: rgb(0x17, 0x21, 0x1D),
    building: rgb(0x1E, 0x22, 0x28),
    boundary: rgb(0x5A, 0x5F, 0x68),
    motorway: rgb(0x5A, 0x56, 0x6E),
    trunk: rgb(0x4A, 0x47, 0x59),
    primary: rgb(0x4A, 0x4F, 0x58),
    secondary: rgb(0x3E, 0x43, 0x4B),
    tertiary: rgb(0x36, 0x3A, 0x42),
    minor: rgb(0x2E, 0x32, 0x39),
    casing: rgb(0x0C, 0x0E, 0x11),
    major_casing: rgb(0x2C, 0x2A, 0x38),
};

fn rule(layer: &'static str, filter: Filter, paint: Paint, order: i16, min_zoom: u8) -> Rule {
    Rule {
        layer,
        filter,
        paint,
        order,
        min_zoom,
    }
}

fn line(color: Rgba, width_px: f32) -> Paint {
    Paint::Line {
        color,
        width: Width::Fixed(width_px),
    }
}

/// One road class: filter, first zoom, fill widths (also the base for the
/// casing widths) and whether it is a major (motorway/trunk) road.
struct Road {
    filter: Filter,
    min_zoom: u8,
    major: bool,
    fill: &'static [(u8, f32)],
    /// Fill stops plus an extra stop at z12, and +2.0 px from z13 (+1.0 below).
    casing: &'static [(u8, f32)],
}

// Casing = fill + 1.0 px below z13, + 2.0 px from z13. Fill is linear between
// its stops, so the casing carries an extra z12 stop (fill(12) + 1.0).
const ROADS: [Road; 6] = [
    Road {
        filter: Filter::In("class", &["minor", "service", "track", "path"]),
        min_zoom: 12,
        major: false,
        fill: &[(10, 1.0), (13, 2.0), (15, 3.5), (17, 8.0)],
        casing: &[(10, 2.0), (12, 2.666_667), (13, 4.0), (15, 5.5), (17, 10.0)],
    },
    Road {
        filter: Filter::Eq("class", "tertiary"),
        min_zoom: 9,
        major: false,
        fill: &[(10, 1.0), (13, 3.0), (15, 5.0), (17, 10.0)],
        casing: &[(10, 2.0), (12, 3.333_333), (13, 5.0), (15, 7.0), (17, 12.0)],
    },
    Road {
        filter: Filter::Eq("class", "secondary"),
        min_zoom: 8,
        major: false,
        fill: &[(10, 1.5), (13, 3.5), (15, 6.0), (17, 11.0)],
        casing: &[(10, 2.5), (12, 3.833_333), (13, 5.5), (15, 8.0), (17, 13.0)],
    },
    Road {
        filter: Filter::Eq("class", "primary"),
        min_zoom: 6,
        major: false,
        fill: &[(10, 2.0), (13, 4.0), (15, 7.0), (17, 12.0)],
        casing: &[(10, 3.0), (12, 4.333_333), (13, 6.0), (15, 9.0), (17, 14.0)],
    },
    Road {
        filter: Filter::Eq("class", "trunk"),
        min_zoom: 5,
        major: true,
        fill: &[(10, 2.5), (13, 4.5), (15, 7.0), (17, 12.0)],
        casing: &[(10, 3.5), (12, 4.833_333), (13, 6.5), (15, 9.0), (17, 14.0)],
    },
    Road {
        filter: Filter::Eq("class", "motorway"),
        min_zoom: 4,
        major: true,
        fill: &[(10, 2.5), (13, 5.0), (15, 8.0), (17, 14.0)],
        casing: &[
            (10, 3.5),
            (12, 5.166_667),
            (13, 7.0),
            (15, 10.0),
            (17, 16.0),
        ],
    },
];

fn road_color(i: usize, p: &Palette) -> Rgba {
    [
        p.minor,
        p.tertiary,
        p.secondary,
        p.primary,
        p.trunk,
        p.motorway,
    ][i]
}

fn casing_rule(i: usize, p: &Palette) -> Rule {
    let r = &ROADS[i];
    let color = if r.major { p.major_casing } else { p.casing };
    let width = Width::Stops(r.casing);
    rule(
        "transportation",
        r.filter.clone(),
        Paint::Line { color, width },
        20 + i as i16,
        r.min_zoom,
    )
}

fn fill_rule(i: usize, p: &Palette) -> Rule {
    let r = &ROADS[i];
    let width = Width::Stops(r.fill);
    rule(
        "transportation",
        r.filter.clone(),
        Paint::Line {
            color: road_color(i, p),
            width,
        },
        30 + i as i16,
        r.min_zoom,
    )
}

fn build(p: &Palette) -> Style {
    use Filter::Any;
    use Paint::Fill;
    let rules = alloc::vec![
        rule("landcover", Any, Fill(p.landcover), 0, 0),
        rule("landuse", Any, Fill(p.landuse), 1, 0),
        rule("park", Any, Fill(p.park), 2, 0),
        rule("water", Any, Fill(p.water), 3, 0),
        rule("building", Any, Fill(p.building), 4, 14),
        rule("boundary", Any, line(p.boundary, 1.0), 5, 0),
        // Casings (orders 20..=25) all draw under fills (30..=35).
        casing_rule(0, p),
        casing_rule(1, p),
        casing_rule(2, p),
        casing_rule(3, p),
        casing_rule(4, p),
        casing_rule(5, p),
        fill_rule(0, p),
        fill_rule(1, p),
        fill_rule(2, p),
        fill_rule(3, p),
        fill_rule(4, p),
        fill_rule(5, p),
    ];
    Style {
        background: p.background,
        rules,
        labels: if p.background == NIGHT.background {
            LabelPalette::night()
        } else {
            LabelPalette::day()
        },
    }
}

impl Style {
    pub fn day() -> Style {
        build(&DAY)
    }

    pub fn night() -> Style {
        build(&NIGHT)
    }

    /// Rules that apply to feature `f` of `layer` at integer zoom `zoom`,
    /// in table order (the renderer sorts by `order`).
    pub fn matching<'s>(
        &'s self,
        layer: &Layer,
        f: &Feature,
        zoom: u8,
    ) -> impl Iterator<Item = &'s Rule> {
        let name_matches = move |r: &&Rule| r.layer == layer.name && zoom >= r.min_zoom;
        self.rules
            .iter()
            .filter(name_matches)
            .filter(move |r| filter_matches(&r.filter, layer, f))
    }
}

fn filter_matches(filter: &Filter, layer: &Layer, f: &Feature) -> bool {
    let is =
        |key: &str, want: &str| matches!(layer.tag(f, key), Some(Value::String(s)) if s == want);
    match filter {
        Filter::Any => true,
        Filter::Eq(k, v) => is(k, v),
        Filter::In(k, vs) => vs.iter().any(|v| is(k, v)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn overlay_colors_are_violet() {
        assert_eq!(OverlayColors::DAY.route.0, [0x7C, 0x3A, 0xED, 0xFF]);
        assert_eq!(OverlayColors::DAY.route_casing.0, [0x4C, 0x1D, 0x95, 0xFF]);
        assert_eq!(OverlayColors::NIGHT.route.0, [0x9B, 0x6B, 0xFF, 0xFF]);
        assert_eq!(
            OverlayColors::NIGHT.route_casing.0,
            [0x2E, 0x10, 0x65, 0xFF]
        );
        assert_eq!(OverlayColors::DAY.trail.0, [0xA9, 0xB0, 0xBB, 0xFF]);
        assert_eq!(OverlayColors::NIGHT.trail.0, [0x4B, 0x51, 0x5B, 0xFF]);
    }

    use super::*;
    use crate::mvt::GeomType;
    use alloc::string::String;
    use alloc::vec;

    #[test]
    fn fastest_is_gold() {
        use crate::routing::RouteType as T;
        assert_eq!(route_color(T::Fastest), rgb(0xE3, 0xB5, 0x05));
        for (i, a) in T::ALL.into_iter().enumerate() {
            for b in T::ALL.into_iter().skip(i + 1) {
                assert_ne!(route_color(a), route_color(b), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn route_ink_is_dark_on_gold_only() {
        use crate::routing::RouteType as T;
        assert_eq!(route_ink(T::Fastest), rgb(0x2B, 0x2F, 0x36));
        for t in [T::Eco, T::Shortest, T::Simplest] {
            assert_eq!(route_ink(t), rgb(0xFF, 0xFF, 0xFF));
        }
    }

    #[test]
    fn route_colors_exact() {
        use crate::routing::RouteType as T;
        let want = [
            (T::Fastest, 0xE3B505),
            (T::Eco, 0x1FA463),
            (T::Shortest, 0x0FB5C9),
            (T::Simplest, 0x8C97A6),
        ];
        let police = rgb(0x33, 0x46, 0xC9);
        for (t, hex) in want {
            let c = route_color(t);
            assert_eq!(c, rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8));
            for reserved in [
                NAV_VIOLET,
                NAV_VIOLET_NIGHT,
                HAZARD_ORANGE,
                CLOSURE_RED,
                police,
            ] {
                assert_ne!(c, reserved);
            }
        }
    }

    fn road_layer(class: &str) -> (Layer, Feature) {
        (
            Layer {
                name: "transportation".into(),
                extent: 4096,
                keys: vec![String::from("class")],
                values: vec![Value::String(class.into())],
                features: vec![],
            },
            Feature {
                id: None,
                kind: GeomType::LineString,
                tags: vec![0, 0],
                geometry: vec![],
            },
        )
    }

    fn road_rules(s: &Style) -> Vec<&Rule> {
        s.rules
            .iter()
            .filter(|r| r.layer == "transportation")
            .collect()
    }

    fn line_parts(r: &Rule) -> (Rgba, Width) {
        match r.paint {
            Paint::Line { color, width } => (color, width),
            Paint::Fill(_) => panic!("road rule is a fill"),
        }
    }

    #[test]
    fn road_colors_exact() {
        let c = |h: u32| rgb((h >> 16) as u8, (h >> 8) as u8, h as u8);
        // (day fill, night fill, day casing, night casing)
        let want = [
            ("motorway", 0xE3E0EF, 0x5A566E, 0xBCB7D0, 0x2C2A38),
            ("trunk", 0xEEECF4, 0x4A4759, 0xBCB7D0, 0x2C2A38),
        ];
        for (class, dfill, nfill, dcase, ncase) in want {
            for (s, fill, case) in [(Style::day(), dfill, dcase), (Style::night(), nfill, ncase)] {
                let rules: Vec<_> = road_rules(&s)
                    .into_iter()
                    .filter(|r| r.filter == Filter::Eq("class", class))
                    .collect();
                assert_eq!(rules.len(), 2);
                let (lo, hi) = if rules[0].order < rules[1].order {
                    (rules[0], rules[1])
                } else {
                    (rules[1], rules[0])
                };
                assert_eq!(line_parts(lo).0, c(case));
                assert_eq!(line_parts(hi).0, c(fill));
            }
        }
    }

    #[test]
    fn every_road_class_has_a_casing() {
        for (s, casing, major) in [
            (Style::day(), rgb(0xE4, 0xE0, 0xD8), rgb(0xBC, 0xB7, 0xD0)),
            (Style::night(), rgb(0x0C, 0x0E, 0x11), rgb(0x2C, 0x2A, 0x38)),
        ] {
            let rules = road_rules(&s);
            assert_eq!(rules.len(), 12);
            let fills: Vec<_> = rules.iter().filter(|r| r.order >= 30).collect();
            let cases: Vec<_> = rules.iter().filter(|r| r.order < 30).collect();
            assert_eq!((fills.len(), cases.len()), (6, 6));
            let max_case = cases.iter().map(|r| r.order).max().unwrap();
            let min_fill = fills.iter().map(|r| r.order).min().unwrap();
            assert!(max_case < min_fill);
            for f in fills {
                let same: Vec<_> = cases
                    .iter()
                    .filter(|c| c.filter == f.filter && c.min_zoom == f.min_zoom)
                    .collect();
                assert_eq!(same.len(), 1);
                let is_major = matches!(f.filter, Filter::Eq("class", "motorway" | "trunk"));
                let want = if is_major { major } else { casing };
                assert_eq!(line_parts(same[0]).0, want);
            }
        }
    }

    #[test]
    fn casing_is_wider_than_fill() {
        let s = Style::day();
        let rules = road_rules(&s);
        for f in rules.iter().filter(|r| r.order >= 30) {
            let c = rules
                .iter()
                .find(|c| c.order < 30 && c.filter == f.filter)
                .unwrap();
            for z in 10..=18u8 {
                let extra = if z >= 13 { 2.0 } else { 1.0 };
                let (cw, fw) = (line_parts(c).1.at(z), line_parts(f).1.at(z));
                assert!((cw - (fw + extra)).abs() < 1e-4, "zoom {z}: {cw} vs {fw}");
            }
        }
    }

    #[test]
    fn width_stops_interpolate() {
        let w = Width::Stops(&[(10, 2.0), (12, 4.0)]);
        assert_eq!(w.at(9), 2.0);
        assert_eq!(w.at(11), 3.0);
        assert_eq!(w.at(14), 4.0);
        assert_eq!(Width::Fixed(3.0).at(5), 3.0);
    }

    #[test]
    fn night_background_is_graphite() {
        assert_eq!(Style::night().background, Rgba([0x11, 0x14, 0x18, 0xff]));
    }

    #[test]
    fn motorway_rule_matches() {
        let (l, f) = road_layer("motorway");
        for s in [Style::day(), Style::night()] {
            let hits: Vec<_> = s.matching(&l, &f, 10).collect();
            assert!(hits.iter().any(|r| matches!(r.paint, Paint::Line { .. })));
        }
        let (l, f) = road_layer("rail");
        assert_eq!(Style::day().matching(&l, &f, 10).count(), 0);
    }

    #[test]
    fn min_zoom_gates_rules() {
        let (l, f) = road_layer("minor");
        let s = Style::day();
        assert_eq!(s.matching(&l, &f, 11).count(), 0);
        assert_eq!(s.matching(&l, &f, 12).count(), 2); // casing + fill
        let b = Layer {
            name: "building".into(),
            ..l.clone()
        };
        assert_eq!(s.matching(&b, &f, 13).count(), 0);
        assert_eq!(s.matching(&b, &f, 14).count(), 1);
    }

    #[test]
    fn navigation_violets_are_reserved() {
        assert_eq!(NAV_VIOLET.0, [0x7C, 0x3A, 0xED, 0xFF]);
        assert_eq!(NAV_VIOLET_NIGHT.0, [0x9B, 0x6B, 0xFF, 0xFF]);
        for s in [Style::day(), Style::night()] {
            let mut all = vec![s.background];
            for r in &s.rules {
                match r.paint {
                    Paint::Fill(c) | Paint::Line { color: c, .. } => all.push(c),
                }
            }
            all.extend(s.labels.colors());
            assert!(
                all.iter()
                    .all(|&c| c != NAV_VIOLET && c != NAV_VIOLET_NIGHT)
            );
        }
    }

    #[test]
    fn reserved_colors_not_in_base_map() {
        for s in [Style::day(), Style::night()] {
            let mut all = vec![s.background];
            for r in &s.rules {
                match r.paint {
                    Paint::Fill(c) | Paint::Line { color: c, .. } => all.push(c),
                }
            }
            all.extend(s.labels.colors());
            for c in all {
                assert!(
                    c != NAV_VIOLET
                        && c != NAV_VIOLET_NIGHT
                        && c != HAZARD_ORANGE
                        && c != CLOSURE_RED
                        && c != POLICE_BLUE
                );
            }
        }
    }

    #[test]
    fn label_palette_exact() {
        use FontWeight::{Bold, SemiBold};
        let c = |r, g, b| rgb(r, g, b);
        let d = Style::day().labels;
        let n = Style::night().labels;
        let tp = |p: &TextPaint| (p.color, p.halo, p.size_px, p.weight, p.uppercase);
        let (dh, nh) = (c(0xF2, 0xF0, 0xEB), c(0x11, 0x14, 0x18));
        assert_eq!(
            tp(&d.street),
            (c(0x3A, 0x3F, 0x47), dh, 12.5, SemiBold, false)
        );
        assert_eq!(
            tp(&n.street),
            (c(0xD7, 0xDB, 0xE2), nh, 12.5, SemiBold, false)
        );
        assert_eq!(
            tp(&d.neighbourhood),
            (c(0x5A, 0x56, 0x6E), dh, 12.0, Bold, true)
        );
        assert_eq!(
            tp(&n.neighbourhood),
            (c(0xA3, 0x9D, 0xC0), nh, 12.0, Bold, true)
        );
        assert_eq!(d.neighbourhood.letter_spacing_em, 0.14);
        assert_eq!(d.street.letter_spacing_em, 0.0);
        assert_eq!(tp(&d.city), (c(0x2B, 0x2F, 0x36), dh, 16.0, Bold, false));
        assert_eq!(tp(&d.town), (c(0x2B, 0x2F, 0x36), dh, 14.0, Bold, false));
        assert_eq!(
            tp(&d.village),
            (c(0x2B, 0x2F, 0x36), dh, 12.5, SemiBold, false)
        );
        assert_eq!(tp(&n.city), (c(0xE8, 0xEA, 0xEE), nh, 16.0, Bold, false));
        assert_eq!(tp(&n.town), (c(0xE8, 0xEA, 0xEE), nh, 14.0, Bold, false));
        assert_eq!(
            tp(&n.village),
            (c(0xE8, 0xEA, 0xEE), nh, 12.5, SemiBold, false)
        );
        assert_eq!(tp(&d.poi), (c(0x6B, 0x71, 0x7C), dh, 11.5, SemiBold, false));
        assert_eq!(tp(&n.poi), (c(0xA9, 0xB0, 0xBB), nh, 11.5, SemiBold, false));
        assert_eq!(
            tp(&d.house_number),
            (c(0x8A, 0x91, 0x9C), dh, 10.0, SemiBold, false)
        );
        assert_eq!(
            tp(&n.house_number),
            (c(0x8A, 0x91, 0x9C), nh, 10.0, SemiBold, false)
        );
        let fills = [
            c(0x2E, 0x8B, 0x57),
            c(0x7A, 0x6A, 0x9E),
            c(0x9A, 0x7B, 0x4F),
            c(0x9A, 0x7B, 0x4F),
            c(0x5B, 0x64, 0x72),
            c(0x3D, 0x63, 0xC9),
            c(0x7D, 0x85, 0x90),
        ];
        assert_eq!(d.icon_fill, fills);
        assert_eq!(n.icon_fill, fills);
        assert_eq!(d.icon_symbol, c(255, 255, 255));
        assert_eq!(d.price_fill, c(0xFF, 0xFF, 0xFF));
        assert_eq!(d.price_border, c(0xC9, 0xCD, 0xD3));
        assert_eq!(d.price_text.color, c(0x22, 0x26, 0x2C));
        assert_eq!(n.price_fill, c(0x2A, 0x2F, 0x37));
        assert_eq!(n.price_border, c(0x3A, 0x40, 0x4A));
        assert_eq!(n.price_text.color, c(0xE8, 0xEA, 0xEE));
        assert_eq!((d.price_text.size_px, d.price_text.weight), (11.0, Bold));
    }
}
