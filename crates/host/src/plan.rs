// SPDX-License-Identifier: GPL-3.0-or-later
//! What the map shows of a set of route cards: one line and one tag each.
//!
//! Nothing here logs, and `Debug` hides every position.

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::sync::{Mutex, MutexGuard, PoisonError};

use brumie_core::geo::{WorldPoint, project};
use brumie_core::labels::tag_box;
use brumie_core::routing::RouteCard;
use brumie_core::style::{Rgba, route_color, route_ink};
use brumie_core::view::Camera;
use brumie_render_wgpu::{Casing, OverlayLine, RouteTag, TAG_TEXT_PX};

use crate::drive::{CLIP_MARGIN, bounds, clip_runs};

/// Widths of the selected line, its casing and the other lines, in px.
const SELECTED_WIDTH_PX: f32 = 10.0;
const SELECTED_CASING_PX: f32 = 15.0;
const OTHER_WIDTH_PX: f32 = 7.0;
/// The casing's color: this share of the line's.
const CASING_SHADE: f32 = 0.4;
/// Points closer to the last kept one are left out, in screen px.
const MIN_STEP_PX: f64 = 1.5;
/// Room around a tag, in logical px: what it needs to stay where it is, and
/// more to come to a place, so that it does not blink at the limit.
const TAG_KEEP_PX: f32 = 2.0;
const TAG_NEW_PX: f32 = 6.0;
/// Sixteenths of a way, the middle first.
const SPREAD: [usize; 15] = [8, 4, 12, 2, 6, 10, 14, 1, 3, 5, 7, 9, 11, 13, 15];

/// Lines and tags of route cards, ready to draw at any zoom.
pub struct PlanView {
    cards: Vec<PlanCard>,
    /// Only the thread that draws takes it.
    placed: Mutex<Placed>,
}

struct PlanCard {
    points: Vec<WorldPoint>,
    /// Where its tag can sit, best first; none for a route without points.
    spots: Vec<WorldPoint>,
    /// This many of `spots`, the first ones, are where no other route goes.
    own: usize,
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

/// Appends points spread over the segments of `points` that `accept` takes:
/// the middle of them all first, then ever finer parts, [`SPREAD`] in all.
/// None without any length.
fn spread(points: &[WorldPoint], accept: impl Fn(SegmentKey) -> bool, out: &mut Vec<WorldPoint>) {
    let taken = || {
        points
            .windows(2)
            .filter(|s| accept(key(s[0], s[1])))
            .map(|s| (s[0], s[1], length(s[0], s[1])))
            .filter(|s| s.2 > 0.0)
    };
    let step = taken().map(|s| s.2).sum::<f64>() / (SPREAD.len() + 1) as f64;
    let mut along = [None; SPREAD.len()];
    let mut before = 0.0;
    let mut next = 0;
    for (a, b, len) in taken() {
        while next < along.len() && (next + 1) as f64 * step <= before + len {
            let t = ((next + 1) as f64 * step - before) / len;
            along[next] = Some(WorldPoint {
                x: a.x + (b.x - a.x) * t,
                y: a.y + (b.y - a.y) * t,
            });
            next += 1;
        }
        before += len;
    }
    out.extend(SPREAD.iter().filter_map(|&k| along[k - 1]));
}

/// The middle of the longest stretch of `points` whose segments `alone`
/// accepts.
fn longest_middle(points: &[WorldPoint], alone: impl Fn(SegmentKey) -> bool) -> Option<WorldPoint> {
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
    let mut left = best.1 / 2.0;
    for s in points[best.0..].windows(2) {
        let len = length(s[0], s[1]);
        if left <= len && len > 0.0 {
            let t = left / len;
            return (best.1 > 0.0).then(|| WorldPoint {
                x: s[0].x + (s[1].x - s[0].x) * t,
                y: s[0].y + (s[1].y - s[0].y) * t,
            });
        }
        left -= len;
    }
    None
}

/// Where the tag of a route can sit, best first, and how many of these are
/// where no other route goes: those come first.
fn tag_spots(
    points: &[WorldPoint],
    alone: impl Fn(SegmentKey) -> bool + Copy,
) -> (Vec<WorldPoint>, usize) {
    let mut spots: Vec<WorldPoint> = longest_middle(points, alone).into_iter().collect();
    spread(points, alone, &mut spots);
    let own = spots.len();
    spread(points, |_| true, &mut spots);
    if spots.is_empty() {
        // Without any length.
        spots.extend(points.last());
    }
    (spots, own)
}

/// The tags of a [`PlanView`] as of the last overlay: they stay where they
/// are as long as they can.
#[derive(Default)]
struct Placed {
    selected: Option<usize>,
    /// See [`PlanView::settle`].
    settle: bool,
    /// Per card the index of its tag's spot; `None`: no room for it.
    spots: Vec<Option<usize>>,
    /// Per card the box of its tag at the current camera.
    boxes: Vec<Option<[f32; 4]>>,
}

impl Placed {
    /// Moves, hides and brings back tags for `camera`. The selected card's
    /// tag always shows, then the first cards' go before the later ones'.
    ///
    /// Work and memory are bounded by the cards (one per route type) and
    /// their spots.
    fn place(&mut self, cards: &[PlanCard], selected: usize, tags: &[String], camera: &Camera) {
        let scale = camera.effective_pixel_ratio() as f32;
        let box_at = |card: usize, spot: usize| {
            let at = camera.world_to_screen(*cards[card].spots.get(spot)?)?;
            Some(tag_box(tags.get(card)?, TAG_TEXT_PX, at, scale))
        };
        let (keep, new) = (TAG_KEEP_PX * scale, TAG_NEW_PX * scale);
        let settle = std::mem::take(&mut self.settle);
        let reselected = self.selected.replace(selected) != Some(selected);
        self.spots.resize(cards.len(), None);
        self.boxes.clear();
        self.boxes
            .extend((0..cards.len()).map(|i| box_at(i, self.spots[i]?)));

        let order = (selected < cards.len())
            .then_some(selected)
            .into_iter()
            .chain((0..cards.len()).filter(|&i| i != selected));
        for i in order {
            // Before `i` in this order.
            let first = |j: usize| i != selected && (j == selected || j < i);
            let boxes = &self.boxes;
            let free = |b: [f32; 4], gap: f32, all: bool| {
                (0..cards.len())
                    .filter(|&j| j != i && (all || first(j)))
                    .filter_map(|j| boxes[j])
                    .all(|other| are_apart(b, other, gap))
            };
            let find = |spots: Range<usize>, all| {
                spots
                    .filter_map(|s| Some((s, box_at(i, s)?)))
                    .find(|&(_, b)| free(b, new, all))
            };
            let card = &cards[i];
            let (had, had_box) = (self.spots[i], boxes[i]);
            let stays = had.filter(|_| had_box.is_none_or(|b| free(b, keep, false)));
            let found = match stays {
                Some(s) if s < card.own || !settle => Some((s, had_box)),
                // To where the route is alone, if there is room now.
                Some(s) => {
                    Some(find(0..card.own, true).map_or((s, had_box), |(s, b)| (s, Some(b))))
                }
                None => find(0..card.spots.len(), true)
                    // Only a tag that was there, or a new selection, takes
                    // the place of a less important one: no tag goes because
                    // another one comes back while the map moves.
                    .or_else(|| {
                        (had.is_some() || reselected)
                            .then(|| find(0..card.spots.len(), false))
                            .flatten()
                    })
                    .map(|(s, b)| (s, Some(b))),
            };
            self.spots[i] = found.map(|f| f.0);
            self.boxes[i] = found.and_then(|f| f.1);
        }
    }
}

fn are_apart(a: [f32; 4], b: [f32; 4], gap: f32) -> bool {
    a[0] >= b[2] + gap || b[0] >= a[2] + gap || a[1] >= b[3] + gap || b[1] >= a[3] + gap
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
    /// Projects the routes of `cards` and finds where their tags can sit.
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
                let (spots, own) = tag_spots(&points, |k| segments.get(&k).is_some_and(|s| !s.1));
                PlanCard {
                    spots,
                    own,
                    points,
                    color: route_color(t),
                    ink: route_ink(t),
                }
            })
            .collect();
        PlanView {
            cards,
            placed: Mutex::default(),
        }
    }

    /// The camera has come to where the app sent it. The next overlay takes
    /// tags from roads routes share to where theirs is alone, if there is
    /// room; no other camera move does that.
    pub fn settle(&self) {
        self.placed().settle = true;
    }

    fn placed(&self) -> MutexGuard<'_, Placed> {
        self.placed.lock().unwrap_or_else(PoisonError::into_inner)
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
    ///
    /// Tags never cover each other. One stays at its place from call to call
    /// while it can; without room for all, the later cards' are left out.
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
        let mut placed = self.placed();
        placed.place(&self.cards, selected, tags, camera);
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
            let spot = placed.spots[i].and_then(|s| card.spots.get(s));
            if let (Some(pos), Some(text)) = (spot, tags.get(i)) {
                out_tags.push(RouteTag {
                    pos: *pos,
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
        // Two equal routes share everything: the selected one's is there.
        let twice = [cards[1].clone(), cards[1].clone()];
        let (_, tags) = PlanView::new(&twice).overlay(0, &texts(2), &cam);
        assert!(near(tags[1].pos, at(1200.0, 0.0)));
        assert_apart(&tags, &cam, "equal routes");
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

    /// The tags' boxes at `cam`, in the order of `tags`.
    fn boxes(tags: &[RouteTag], cam: &Camera) -> Vec<[f32; 4]> {
        let scale = cam.effective_pixel_ratio() as f32;
        tags.iter()
            // Nothing is drawn behind the camera.
            .filter_map(|t| {
                let at = cam.world_to_screen(t.pos)?;
                Some(tag_box(&t.text, TAG_TEXT_PX, at, scale))
            })
            .collect()
    }

    fn assert_apart(tags: &[RouteTag], cam: &Camera, what: &str) {
        let b = boxes(tags, cam);
        for i in 0..b.len() {
            for j in 0..i {
                let apart = b[i][0] >= b[j][2]
                    || b[j][0] >= b[i][2]
                    || b[i][1] >= b[j][3]
                    || b[j][1] >= b[i][3];
                assert!(apart, "{what}: {i} on {j} of {}", b.len());
            }
        }
    }

    fn positions(tags: &[RouteTag]) -> Vec<(String, WorldPoint)> {
        let mut all: Vec<_> = tags.iter().map(|t| (t.text.clone(), t.pos)).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }

    /// Cards over given lines (m east and north of a start).
    fn line_cards(lines: &[&[(f64, f64)]]) -> Vec<RouteCard> {
        let types = [
            RouteType::Fastest,
            RouteType::Eco,
            RouteType::Shortest,
            RouteType::Simplest,
        ];
        let route = jaude_route(&fixture());
        lines
            .iter()
            .zip(types)
            .map(|(line, t)| {
                let mut route = route.clone();
                route.shape = line.iter().map(|&(e, n)| at(e, n)).collect();
                RouteCard {
                    types: vec![t],
                    route,
                }
            })
            .collect()
    }

    /// As from Lempdes to Le Cendre: two routes along one road, which part
    /// for a short way, and a third one apart.
    fn mostly_shared() -> Vec<RouteCard> {
        line_cards(&[
            &[(0.0, 0.0), (-3000.0, -4000.0), (0.0, -8000.0)],
            &[
                (0.0, 0.0),
                (0.0, -5000.0),
                (150.0, -5300.0),
                (0.0, -5600.0),
                (0.0, -8000.0),
            ],
            &[
                (0.0, 0.0),
                (0.0, -5000.0),
                (-150.0, -5300.0),
                (0.0, -5600.0),
                (0.0, -8000.0),
            ],
        ])
    }

    #[test]
    fn tags_of_routes_sharing_a_road_do_not_overlap() {
        let cards = mostly_shared();
        let cam = camera(project(at(0.0, -4000.0)), 12.0);
        for selected in 0..3 {
            let (_, tags) = PlanView::new(&cards).overlay(selected, &texts(3), &cam);
            assert_eq!(tags.len(), 3, "there is room for all");
            assert_apart(&tags, &cam, "fitted");
            assert_eq!(tags[2].text, format!("{selected} min"), "selected on top");
        }
    }

    #[test]
    fn without_room_the_less_important_tag_goes() {
        let cards = mostly_shared();
        // All of the routes within a few px.
        let cam = camera(project(at(0.0, -4000.0)), 5.0);
        for selected in 0..3 {
            let (lines, tags) = PlanView::new(&cards).overlay(selected, &texts(3), &cam);
            assert_eq!(lines.len(), 3);
            assert_eq!(positions(&tags).len(), 1);
            assert_eq!(tags[0].text, format!("{selected} min"));
        }
        // Room for three.
        let same: &[(f64, f64)] = &[(0.0, 0.0), (1500.0, 0.0)];
        let cards = line_cards(&[same, same, same, same]);
        let view = PlanView::new(&cards);
        let cam = camera(project(at(750.0, 0.0)), 13.6);
        let shown =
            |tags: &[RouteTag]| -> Vec<String> { tags.iter().map(|t| t.text.clone()).collect() };
        let (_, tags) = view.overlay(2, &texts(4), &cam);
        assert_eq!(shown(&tags), ["0 min", "1 min", "2 min"]);
        assert_apart(&tags, &cam, "three");
        // The tag of a card just selected shows, whatever was there.
        let (_, tags) = view.overlay(3, &texts(4), &cam);
        assert_eq!(shown(&tags), ["0 min", "1 min", "3 min"]);
        assert_apart(&tags, &cam, "another selected");
    }

    #[test]
    fn tags_never_overlap_at_any_camera() {
        for cards in [mostly_shared(), bypass_cards()] {
            let n = cards.len();
            let view = PlanView::new(&cards);
            let middle = {
                let (min, max) = view.bounds().unwrap();
                WorldPoint {
                    x: (min.x + max.x) / 2.0,
                    y: (min.y + max.y) / 2.0,
                }
            };
            // One view all along: tags are where the last camera left them.
            for step in 0..400_usize {
                let t = step as f64 / 400.0;
                let mut cam = camera(middle, 12.0 + 4.0 * (t * 25.0).sin());
                cam.pixel_ratio = 2.75;
                cam.bearing_deg = 360.0 * t;
                cam.pitch_deg = 50.0 * t;
                let selected = step / 50 % n;
                let (_, tags) = view.overlay(selected, &texts(n), &cam);
                assert_apart(&tags, &cam, &format!("step {step}"));
                assert_eq!(tags.last().unwrap().text, format!("{selected} min"));
            }
        }
    }

    #[test]
    fn tags_stay_put_while_panning_and_zooming_in() {
        let view = PlanView::new(&mostly_shared());
        let center = project(at(0.0, -4000.0));
        let see = |center, zoom| {
            let (_, tags) = view.overlay(0, &texts(3), &camera(center, zoom));
            positions(&tags)
        };
        let first = see(center, 12.0);
        for i in 0..100 {
            let mut c = center;
            c.x += f64::from(i) * 1e-5;
            c.y -= f64::from(i) * 1e-5;
            assert_eq!(see(c, 12.0), first, "panned");
        }
        for i in 0..100 {
            let now = see(center, 12.0 + f64::from(i) / 25.0);
            assert_eq!(now, first, "zoomed in");
        }
    }

    /// A zoom that trembles about the point where a tag loses its place
    /// neither moves nor blinks tags.
    #[test]
    fn a_trembling_zoom_changes_tags_once() {
        for cards in [mostly_shared(), bypass_cards()] {
            let n = cards.len();
            let view = PlanView::new(&cards);
            let center = view.bounds().unwrap().0;
            for base in 0..160 {
                let base = 15.0 - f64::from(base) / 16.0;
                let mut changes = 0;
                let mut last = None;
                for i in 0..20 {
                    let zoom = base + if i % 2 == 0 { 0.0 } else { 0.05 };
                    let (_, tags) = view.overlay(0, &texts(n), &camera(center, zoom));
                    let now = positions(&tags);
                    changes += u32::from(last.as_ref().is_some_and(|l| *l != now));
                    last = Some(now);
                }
                assert!(changes <= 1, "{changes} changes at zoom {base}");
            }
        }
    }

    #[test]
    fn settled_tags_sit_where_their_route_is_alone() {
        let view = PlanView::new(&mostly_shared());
        let center = project(at(0.0, -5300.0));
        for zoom in [5.0, 9.0, 12.0, 14.0, 16.0] {
            let _ = view.overlay(0, &texts(3), &camera(center, zoom));
        }
        view.settle();
        let (_, tags) = view.overlay(0, &texts(3), &camera(center, 16.0));
        let tags = positions(&tags);
        assert_eq!(tags.len(), 3);
        for (tag, side) in [(&tags[1], 1.0), (&tags[2], -1.0)] {
            let east = (tag.1.x - center.x) * side;
            assert!(east > 0.0, "{} is on a shared stretch", tag.0);
        }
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
