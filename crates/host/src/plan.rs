// SPDX-License-Identifier: GPL-3.0-or-later
//! What the map shows of a set of route cards: one line and one tag each.
//!
//! Nothing here logs, and `Debug` hides every position.

use std::collections::HashMap;
use std::fmt;

use brumie_core::geo::{WorldPoint, project};
use brumie_core::routing::RouteCard;
use brumie_core::style::{Rgba, route_color, route_ink};
use brumie_core::view::Camera;
use brumie_render_wgpu::{Casing, OverlayLine, RouteTag};

use crate::drive::{CLIP_MARGIN, bounds, clip_runs};

/// Widths of the selected line, its casing and the other lines, in px.
const SELECTED_WIDTH_PX: f32 = 10.0;
const SELECTED_CASING_PX: f32 = 15.0;
const OTHER_WIDTH_PX: f32 = 7.0;
/// The casing's color: this share of the line's.
const CASING_SHADE: f32 = 0.4;
/// Points closer to the last kept one are left out, in screen px.
const MIN_STEP_PX: f64 = 1.5;

/// Lines and tags of route cards, ready to draw at any zoom.
pub struct PlanView {
    cards: Vec<PlanCard>,
}

struct PlanCard {
    points: Vec<WorldPoint>,
    /// `None` for a route without points.
    tag: Option<WorldPoint>,
    color: Rgba,
    ink: Rgba,
}

/// A segment's two ends as bits, in either direction the same.
type SegmentKey = [(u64, u64); 2];

fn key(a: WorldPoint, b: WorldPoint) -> SegmentKey {
    let bits = |p: WorldPoint| (p.x.to_bits(), p.y.to_bits());
    let mut ends = [bits(a), bits(b)];
    ends.sort_unstable();
    ends
}

fn length(a: WorldPoint, b: WorldPoint) -> f64 {
    (b.x - a.x).hypot(b.y - a.y)
}

fn path_length(points: &[WorldPoint]) -> f64 {
    points.windows(2).map(|s| length(s[0], s[1])).sum()
}

/// The point `left` along `points`, or the last one.
fn point_at(points: &[WorldPoint], mut left: f64) -> Option<WorldPoint> {
    for s in points.windows(2) {
        let len = length(s[0], s[1]);
        if left <= len && len > 0.0 {
            let t = left / len;
            return Some(WorldPoint {
                x: s[0].x + (s[1].x - s[0].x) * t,
                y: s[0].y + (s[1].y - s[0].y) * t,
            });
        }
        left -= len;
    }
    points.last().copied()
}

/// The middle of the longest stretch of `points` whose segments `alone`
/// accepts, else the middle of the whole line.
fn tag_point(points: &[WorldPoint], alone: impl Fn(SegmentKey) -> bool) -> Option<WorldPoint> {
    // (first point, length) of the longest stretch and of the current one.
    let mut best = (0, 0.0);
    let mut run = (0, 0.0);
    for (i, s) in points.windows(2).enumerate() {
        if alone(key(s[0], s[1])) {
            run.1 += length(s[0], s[1]);
            if run.1 > best.1 {
                best = run;
            }
        } else {
            run = (i + 1, 0.0);
        }
    }
    if best.1 > 0.0 {
        point_at(&points[best.0..], best.1 / 2.0)
    } else {
        point_at(points, path_length(points) / 2.0)
    }
}

/// `run` without the points closer than [`MIN_STEP_PX`] to the last kept
/// one; both ends stay.
fn thinned(run: &[WorldPoint], camera: &Camera) -> Vec<WorldPoint> {
    let mut out = Vec::new();
    let mut last = [f64::NAN; 2];
    for (i, &p) in run.iter().enumerate() {
        let at = camera.world_to_local(p);
        let near = (at[0] - last[0]).hypot(at[1] - last[1]) < MIN_STEP_PX;
        if !near || i + 1 == run.len() {
            out.push(p);
            last = at;
        }
    }
    out
}

fn shaded(c: Rgba) -> Rgba {
    let [r, g, b, a] = c.0;
    let shade = |v: u8| (f32::from(v) * CASING_SHADE).round() as u8;
    Rgba([shade(r), shade(g), shade(b), a])
}

impl PlanView {
    /// Projects the routes of `cards` and places their tags.
    #[must_use]
    pub fn new(cards: &[RouteCard]) -> PlanView {
        let shapes: Vec<Vec<WorldPoint>> = cards
            .iter()
            .map(|c| c.route.shape.iter().map(|&p| project(p)).collect())
            .collect();
        // Per segment: the first card with it, and whether another has it.
        let mut segments: HashMap<SegmentKey, (usize, bool)> = HashMap::new();
        for (i, shape) in shapes.iter().enumerate() {
            for s in shape.windows(2) {
                let entry = segments.entry(key(s[0], s[1])).or_insert((i, false));
                entry.1 |= entry.0 != i;
            }
        }
        let cards = cards
            .iter()
            .zip(shapes)
            .map(|(card, points)| {
                let t = card.types.first().copied().unwrap_or(card.route.route_type);
                PlanCard {
                    tag: tag_point(&points, |k| segments.get(&k).is_some_and(|s| !s.1)),
                    points,
                    color: route_color(t),
                    ink: route_ink(t),
                }
            })
            .collect();
        PlanView { cards }
    }

    /// The box around every route (min, max); `None` without points.
    #[must_use]
    pub fn bounds(&self) -> Option<(WorldPoint, WorldPoint)> {
        let mut points = self.cards.iter().flat_map(|c| &c.points);
        let first = *points.next()?;
        Some(points.fold((first, first), |(min, max), p| {
            (
                WorldPoint {
                    x: min.x.min(p.x),
                    y: min.y.min(p.y),
                },
                WorldPoint {
                    x: max.x.max(p.x),
                    y: max.y.max(p.y),
                },
            )
        }))
    }

    /// The lines where they come near the camera's view, thinned for its
    /// zoom, and the tags: `tags[i]` is the text of card `i`. The `selected`
    /// card comes last (on top), wider and with a casing.
    #[must_use]
    pub fn overlay(
        &self,
        selected: usize,
        tags: &[String],
        camera: &Camera,
    ) -> (Vec<OverlayLine>, Vec<RouteTag>) {
        let (min, max) = bounds(&camera.footprint());
        let margin = CLIP_MARGIN * (max.x - min.x).max(max.y - min.y);
        let order = (0..self.cards.len())
            .filter(|&i| i != selected)
            .chain((selected < self.cards.len()).then_some(selected));
        let mut lines = Vec::new();
        let mut out_tags = Vec::new();
        for i in order {
            let card = &self.cards[i];
            let top = i == selected;
            for run in clip_runs(&card.points, min, max, margin) {
                lines.push(OverlayLine {
                    points: thinned(&card.points[run], camera),
                    color: card.color,
                    width_px: if top {
                        SELECTED_WIDTH_PX
                    } else {
                        OTHER_WIDTH_PX
                    },
                    casing: top.then(|| Casing {
                        color: shaded(card.color),
                        width_px: SELECTED_CASING_PX,
                    }),
                    avoid_labels: true,
                });
            }
            if let (Some(pos), Some(text)) = (card.tag, tags.get(i)) {
                out_tags.push(RouteTag {
                    pos,
                    text: text.clone(),
                    fill: card.color,
                    ink: card.ink,
                });
            }
        }
        (lines, out_tags)
    }
}

impl fmt::Debug for PlanView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlanView")
            .field("cards", &format_args!("<{} hidden>", self.cards.len()))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::tests::{fixture, jaude_route};
    use brumie_core::geo::{LonLat, WorldPoint, project};
    use brumie_core::routing::testgraph::{TestGraph, offset};
    use brumie_core::routing::{
        RoadClass, RouteCard, RouteOptions, RouteType, RoutingSection, SearchScratch, route_choices,
    };
    use brumie_core::style::{route_color, route_ink};
    use brumie_core::view::Camera;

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

    /// A short slow road and a fast bypass, sharing their first and last
    /// 200 m: Fastest takes the bypass, the other types the road.
    fn bypass_cards() -> Vec<RouteCard> {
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
            let fast = t.way_class(from, to, RoadClass::Primary);
            t.edge_mut(fast).speed_kmh = [110, 110];
        }
        t.way(b, e);
        let bytes = t.build();
        let src = RoutingSection::open(&bytes).unwrap();
        route_choices(
            &src,
            at(0.0, 5.0),
            at(2400.0, 5.0),
            RouteOptions::ALLOW_ALL,
            &mut SearchScratch::new(),
        )
        .expect("choices")
    }

    /// A north-up camera over `center`, 800 × 600 px.
    fn camera(center: WorldPoint, zoom: f64) -> Camera {
        Camera {
            center,
            zoom,
            width: 800,
            height: 600,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        }
    }

    fn texts(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("{i} min")).collect()
    }

    fn near(a: WorldPoint, b: LonLat) -> bool {
        let b = project(b);
        // About 5 m at this latitude.
        (a.x - b.x).hypot(a.y - b.y) < 2e-7
    }

    #[test]
    fn tag_sits_where_the_route_is_alone() {
        let cards = bypass_cards();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].types, [RouteType::Fastest]);
        let view = PlanView::new(&cards);
        let cam = camera(project(at(1200.0, 200.0)), 13.0);
        let (_, tags) = view.overlay(1, &texts(2), &cam);
        // The selected card's tag comes last.
        assert_eq!(tags.len(), 2);
        assert_eq!(
            (tags[0].text.as_str(), tags[1].text.as_str()),
            ("0 min", "1 min")
        );
        assert!(near(tags[0].pos, at(1200.0, 400.0)), "the bypass");
        assert!(near(tags[1].pos, at(1200.0, 0.0)), "the road");
        assert_eq!(tags[0].fill, route_color(RouteType::Fastest));
        assert_eq!(tags[0].ink, route_ink(RouteType::Fastest));
        assert_eq!(tags[1].fill, route_color(cards[1].types[0]));

        // Alone, a route's tag is at its middle.
        let one = PlanView::new(&cards[1..]);
        let (_, tags) = one.overlay(0, &texts(1), &cam);
        assert!(near(tags[0].pos, at(1200.0, 0.0)));
        // Two equal routes share everything: the middle too.
        let twice = [cards[1].clone(), cards[1].clone()];
        let (_, tags) = PlanView::new(&twice).overlay(0, &texts(2), &cam);
        assert!(near(tags[0].pos, at(1200.0, 0.0)) && tags[0].pos == tags[1].pos);
    }

    #[test]
    fn selected_line_last_wider_and_cased() {
        let cards = bypass_cards();
        let view = PlanView::new(&cards);
        let cam = camera(project(at(1200.0, 200.0)), 13.0);
        for selected in [0, 1] {
            let (lines, _) = view.overlay(selected, &texts(2), &cam);
            assert_eq!(lines.len(), 2);
            let (other, top) = (&lines[0], &lines[1]);
            assert_eq!(top.color, route_color(cards[selected].types[0]));
            assert_eq!(other.color, route_color(cards[1 - selected].types[0]));
            assert_eq!((other.width_px, top.width_px), (7.0, 10.0));
            assert!(other.casing.is_none());
            let casing = top.casing.expect("a casing");
            assert_eq!(casing.width_px, 15.0);
            for i in 0..3 {
                let want = (f32::from(top.color.0[i]) * 0.4).round() as u8;
                assert_eq!(casing.color.0[i], want);
            }
            assert_eq!(casing.color.0[3], 0xFF);
            assert!(lines.iter().all(|l| l.avoid_labels));
        }
    }

    #[test]
    fn plan_bounds_and_clipping() {
        assert_eq!(PlanView::new(&[]).bounds(), None);
        let cards = bypass_cards();
        let view = PlanView::new(&cards);
        let (min, max) = view.bounds().expect("bounds");
        let (sw, ne) = (project(at(0.0, 0.0)), project(at(2400.0, 400.0)));
        assert!((min.x - sw.x).abs() < 1e-7 && (max.x - ne.x).abs() < 1e-7);
        assert!((min.y - ne.y).abs() < 1e-7 && (max.y - sw.y).abs() < 1e-7);
        // Far from the view, no line is sent.
        let cam = camera(project(at(100_000.0, 0.0)), 14.0);
        let (lines, _) = view.overlay(0, &texts(2), &cam);
        assert!(lines.is_empty());
    }

    #[test]
    fn plan_overlay_is_thinned_when_zoomed_out() {
        let cam = camera(WorldPoint { x: 0.5, y: 0.35 }, 10.0);
        let px = 1.0 / (256.0 * 1024.0);
        let start = WorldPoint {
            x: cam.center.x - 100.0 * px,
            y: cam.center.y,
        };
        let mut route = jaude_route(&fixture());
        route.shape = (0..20_000)
            .map(|i| {
                brumie_core::geo::unproject(WorldPoint {
                    x: start.x + f64::from(i) * 200.0 * px / 19_999.0,
                    y: start.y,
                })
            })
            .collect();
        let end = project(*route.shape.last().unwrap());
        let view = PlanView::new(&[RouteCard {
            types: vec![RouteType::Fastest],
            route,
        }]);
        let (lines, _) = view.overlay(0, &texts(1), &cam);
        assert_eq!(lines.len(), 1);
        let points = &lines[0].points;
        assert!(points.len() < 400, "{} points", points.len());
        assert!(points.len() > 100, "{} points", points.len());
        // Both ends stay.
        assert!((points[0].x - start.x).abs() < px / 100.0);
        assert_eq!(*points.last().unwrap(), end);
    }

    #[test]
    fn plan_debug_hides_positions() {
        let cards = bypass_cards();
        let view = PlanView::new(&cards);
        let text = format!("{view:?}");
        assert!(text.contains("hidden"), "{text}");
        assert!(!text.contains("0."), "a position leaked: {text}");
    }
}
