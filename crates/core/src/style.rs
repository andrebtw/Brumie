// SPDX-License-Identifier: GPL-3.0-or-later
//! Default day and night base-map styles for Planetiler's OpenMapTiles layers.
//!
//! The style is a Rust table for now; the style source format and per-tier
//! compilation come in a later plan. Navigation blue, hazard orange and
//! closure red are reserved and never used by base-map rules.

use crate::mvt::{Feature, Layer, Value};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba(pub [u8; 4]);

#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub background: Rgba,
    pub rules: Vec<Rule>,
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
    Line { color: Rgba, width_px: f32 },
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    Rgba([r, g, b, 0xff])
}

/// Reserved colors: must not appear in base-map rules.
pub const NAV_BLUE: Rgba = rgb(0x2F, 0x6B, 0xFF);
pub const HAZARD_ORANGE: Rgba = rgb(0xFF, 0x7A, 0x2F);
pub const CLOSURE_RED: Rgba = rgb(0xE5, 0x33, 0x2A);

/// Fixed color of each route type (docs/design/README.md).
pub fn route_color(t: crate::routing::RouteType) -> Rgba {
    use crate::routing::RouteType as T;
    match t {
        T::Fastest => rgb(0x8B, 0x5C, 0xF6),
        T::Eco => rgb(0x1F, 0xA4, 0x63),
        T::Shortest => rgb(0x0F, 0xB5, 0xC9),
        T::NoTolls => rgb(0xE3, 0xB5, 0x05),
        T::NoHighways => rgb(0xE8, 0x43, 0x93),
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
}

const DAY: Palette = Palette {
    background: rgb(0xF2, 0xF0, 0xEB),
    water: rgb(0xB8, 0xD4, 0xE3),
    landcover: rgb(0xDD, 0xE8, 0xD0),
    landuse: rgb(0xE8, 0xE5, 0xDC),
    park: rgb(0xCF, 0xE3, 0xC4),
    building: rgb(0xDA, 0xD6, 0xCE),
    boundary: rgb(0x9A, 0x94, 0x9E),
    motorway: rgb(0xF2, 0xB8, 0x4B),
    trunk: rgb(0xF5, 0xCB, 0x6E),
    primary: rgb(0xFF, 0xFF, 0xFF),
    secondary: rgb(0xFB, 0xFB, 0xF8),
    tertiary: rgb(0xF7, 0xF6, 0xF2),
    minor: rgb(0xFA, 0xF9, 0xF6),
};

const NIGHT: Palette = Palette {
    background: rgb(0x11, 0x14, 0x18),
    water: rgb(0x1A, 0x26, 0x33),
    landcover: rgb(0x16, 0x1D, 0x1B),
    landuse: rgb(0x15, 0x18, 0x1C),
    park: rgb(0x17, 0x21, 0x1D),
    building: rgb(0x1E, 0x22, 0x28),
    boundary: rgb(0x5A, 0x5F, 0x68),
    motorway: rgb(0x6B, 0x5A, 0x3A),
    trunk: rgb(0x5C, 0x50, 0x3A),
    primary: rgb(0x4A, 0x4F, 0x58),
    secondary: rgb(0x3E, 0x43, 0x4B),
    tertiary: rgb(0x36, 0x3A, 0x42),
    minor: rgb(0x2E, 0x32, 0x39),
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
    Paint::Line { color, width_px }
}

fn build(p: &Palette) -> Style {
    use Filter::{Any, Eq, In};
    use Paint::Fill;
    let rules = alloc::vec![
        rule("landcover", Any, Fill(p.landcover), 0, 0),
        rule("landuse", Any, Fill(p.landuse), 1, 0),
        rule("park", Any, Fill(p.park), 2, 0),
        rule("water", Any, Fill(p.water), 3, 0),
        rule("building", Any, Fill(p.building), 4, 14),
        rule("boundary", Any, line(p.boundary, 1.0), 5, 0),
        rule(
            "transportation",
            In("class", &["minor", "service", "track", "path"]),
            line(p.minor, 2.0),
            10,
            12
        ),
        rule(
            "transportation",
            Eq("class", "tertiary"),
            line(p.tertiary, 3.0),
            11,
            9
        ),
        rule(
            "transportation",
            Eq("class", "secondary"),
            line(p.secondary, 3.5),
            12,
            8
        ),
        rule(
            "transportation",
            Eq("class", "primary"),
            line(p.primary, 4.0),
            13,
            6
        ),
        rule(
            "transportation",
            Eq("class", "trunk"),
            line(p.trunk, 4.5),
            14,
            5
        ),
        rule(
            "transportation",
            Eq("class", "motorway"),
            line(p.motorway, 5.0),
            15,
            4
        ),
    ];
    Style {
        background: p.background,
        rules,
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
    use super::*;
    use crate::mvt::GeomType;
    use alloc::string::String;
    use alloc::vec;

    #[test]
    fn route_colors_exact() {
        use crate::routing::RouteType as T;
        let want = [
            (T::Fastest, 0x8B5CF6),
            (T::Eco, 0x1FA463),
            (T::Shortest, 0x0FB5C9),
            (T::NoTolls, 0xE3B505),
            (T::NoHighways, 0xE84393),
            (T::Simplest, 0x8C97A6),
        ];
        let police = rgb(0x33, 0x46, 0xC9);
        for (t, hex) in want {
            let c = route_color(t);
            assert_eq!(c, rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8));
            for reserved in [NAV_BLUE, HAZARD_ORANGE, CLOSURE_RED, police] {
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
        assert_eq!(s.matching(&l, &f, 12).count(), 1);
        let b = Layer {
            name: "building".into(),
            ..l.clone()
        };
        assert_eq!(s.matching(&b, &f, 13).count(), 0);
        assert_eq!(s.matching(&b, &f, 14).count(), 1);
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
            for c in all {
                assert!(c != NAV_BLUE && c != HAZARD_ORANGE && c != CLOSURE_RED);
            }
        }
    }
}
