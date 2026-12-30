// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-frame label placement: picks which candidates show, lays them out in
//! screen px and fades them in and out.
//!
//! Every buffer is allocated in [`Placer::new`] (the collision grid's cells
//! on a screen size change) and cleared per frame; the caps in the parent
//! module are never exceeded. Same input, same output. Nothing here prints a
//! position.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use super::grid::Grid;
use super::layout::{Shaped, Sprite, layout_line, layout_point, shape};
use super::{
    Detail, Geom, HOUSENUMBER_BROWSE_MIN_ZOOM, HOUSENUMBER_DEST_RADIUS_M,
    HOUSENUMBER_DRIVE_MIN_ZOOM, LABEL_MATCH_PX, LABEL_PADDING_PX, LABEL_REPEAT_PX, LABEL_SCALE_MAX,
    LABEL_SCALE_MIN, LabelCandidate, LabelKind, MAX_COLLISION_BOXES, MAX_FRAME_CANDIDATES,
    MAX_LABEL_CHARS, MAX_LINE_POINTS, MAX_MARKERS, MAX_PLACED_LABELS, MAX_PLACED_SPRITES,
    MAX_PRICE_CHARS, MAX_PRICE_TAGS, MAX_ROUTE_SEGMENTS, PoiClass, ROUTE_CLEARANCE_PX,
    UNNAMED_PARKING_BROWSE_MIN_ZOOM, poi_max_rank,
};
use crate::atlas::{GlyphAtlas, Rect};
use crate::geo::{WorldPoint, tile_size, unproject};
use crate::style::{LabelPalette, Rgba};
use crate::view::Camera;

/// Route points closer than this (logical px) to the previous kept point
/// are dropped before marking the route.
const ROUTE_SIMPLIFY_PX: f32 = 4.0;
/// Route segments are cut where their depth drops below this (a little in
/// front of the camera's near limit), so a segment running behind the
/// camera still marks its visible part.
const ROUTE_MIN_DEPTH: f64 = 0.1;
/// Sprites one label can push: disc, symbol, three pill pieces, then the
/// price and the name, each at most twice their char cap (uppercasing).
const LABEL_SPRITES_CAP: usize = 5 + 2 * (2 * MAX_LABEL_CHARS);
/// Collision boxes one line label can push (one per shaped glyph).
const LABEL_BOXES_CAP: usize = 2 * MAX_LABEL_CHARS;
/// Line vertices projected on each side of a line label's anchor at most.
const LINE_SIDE_POINTS: usize = MAX_LINE_POINTS / 2;
/// Earth's equator length, m (Web Mercator sphere).
const EARTH_CIRCUMFERENCE_M: f64 = 40_075_016.686;
/// Sprites of place names per frame at most (drawn on top).
const MAX_TOP_SPRITES: usize = 2048;
/// A label already shown is still laid out while its anchor is at most
/// this far off screen (logical px, longer than a long label): it stays
/// while any part of it is on screen.
const EDGE_KEEP_PX: f32 = 512.0;
/// An opacity this close to 0 or 1 snaps there (float steps).
const OPACITY_EPS: f32 = 1e-3;
const NO_PREV: u32 = u32::MAX;
const BLANK: Sprite = Sprite {
    uv: Rect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    },
    center: [0.0; 2],
    size: [0.0; 2],
    rotation_rad: 0.0,
    fill: Rgba([0; 4]),
    halo: Rgba([0; 4]),
    halo_px: 0.0,
    opacity: 0.0,
};

/// A route line labels keep clear of. `half_width_px` is in screen px.
#[derive(Clone, PartialEq)]
pub struct Keepout {
    pub points: Vec<WorldPoint>,
    pub half_width_px: f32,
}

impl fmt::Debug for Keepout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keepout")
            .field("points", &"<hidden>")
            .field("half_width_px", &self.half_width_px)
            .finish()
    }
}

/// Fuel prices by POI feature id, shown in a pill next to the station.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PriceTags {
    /// Sorted by id, ids unique.
    tags: Vec<(u64, String)>,
}

impl PriceTags {
    /// Keeps the first [`MAX_PRICE_TAGS`] tags, each text cut to
    /// [`MAX_PRICE_CHARS`] chars; of tags sharing an id, the smallest text
    /// wins.
    pub fn new(mut tags: Vec<(u64, String)>) -> PriceTags {
        tags.truncate(MAX_PRICE_TAGS);
        for (_, t) in &mut tags {
            if let Some((i, _)) = t.char_indices().nth(MAX_PRICE_CHARS) {
                t.truncate(i);
            }
        }
        tags.sort_unstable();
        tags.dedup_by_key(|t| t.0);
        PriceTags { tags }
    }

    pub fn get(&self, id: u64) -> Option<&str> {
        let i = self.tags.binary_search_by_key(&id, |t| t.0).ok()?;
        Some(self.tags[i].1.as_str())
    }
}

/// One frame's inputs to [`Placer::place`].
pub struct PlaceInput<'a> {
    pub camera: &'a Camera,
    pub atlas: &'a GlyphAtlas,
    pub palette: &'a LabelPalette,
    pub detail: Detail,
    /// Nearest tile first; at most [`MAX_FRAME_CANDIDATES`] candidates that
    /// pass the detail filter with an anchor on screen are kept.
    pub tiles: &'a [&'a [LabelCandidate]],
    pub route: &'a [Keepout],
    /// Screen boxes of the puck and the pin: labels keep clear of them.
    pub markers: &'a [[f32; 4]],
    /// Screen boxes of the UI over the map: labels keep clear of them, and
    /// a label they hide keeps its spot. With `markers`, the first
    /// [`MAX_MARKERS`] are used.
    pub covered: &'a [[f32; 4]],
    pub destination: Option<WorldPoint>,
    pub prices: &'a PriceTags,
    pub dt_s: f32,
    /// 0 snaps opacities.
    pub fade_s: f32,
}

/// A candidate kept for this frame.
#[derive(Clone, Copy)]
struct Cand {
    tile: u32,
    idx: u32,
    /// Screen anchor.
    anchor: [f32; 2],
    world: WorldPoint,
    /// Line segment holding the anchor (`points[seg]..points[seg + 1]`).
    seg: u32,
    /// Matching label of the previous frame, or [`NO_PREV`].
    prev: u32,
    /// Screen distance to that label (bits of a non-negative f32, so they
    /// sort like the distance); `u32::MAX` without one.
    prev_dist: u32,
    /// Placed in the previous frame.
    shown: bool,
}

/// A label drawn in a frame: placed, or fading out.
#[derive(Clone, Copy)]
struct Label {
    key: u64,
    kind: LabelKind,
    /// The anchor on the ground.
    world: WorldPoint,
    anchor: [f32; 2],
    opacity: f32,
    flipped: bool,
    placed: bool,
    /// Range in `Placer::boxes` (empty when fading out).
    boxes: (u32, u32),
    /// Position in the frame's placement order.
    seq: u32,
}

/// A label under a tap (see [`Placer::hit`]).
#[derive(Clone, Copy, PartialEq)]
pub struct LabelHit {
    pub key: u64,
    pub kind: LabelKind,
    /// The label's anchor on the ground.
    pub world: WorldPoint,
}

impl fmt::Debug for LabelHit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LabelHit")
            .field("key", &"<hidden>")
            .field("kind", &self.kind)
            .field("world", &"<hidden>")
            .finish()
    }
}

/// Places labels frame after frame, remembering what it showed.
pub struct Placer {
    /// Collisions per [`Layer`]: place names, street names (with the
    /// route, markers and UI boxes), icons. See [`Layer::checks`].
    grids: [Grid; 3],
    /// Sprites of the place names placed this frame: drawn last, on top.
    top: Vec<Sprite>,
    /// Indices in `cands` of candidates not shown last frame (for the cap).
    unshown: Vec<u32>,
    cands: Vec<Cand>,
    /// Fixed length [`MAX_PLACED_SPRITES`]: placed labels' sprites fill it
    /// from the front, fading labels' from the back; `place` then moves the
    /// fading ones first (drawn under the placed ones).
    sprites: Vec<Sprite>,
    front: usize,
    back: usize,
    /// Sprites drawn this frame, at the start of `sprites`.
    drawn: usize,
    boxes: Vec<[f32; 4]>,
    label_sprites: Vec<Sprite>,
    label_boxes: Vec<[f32; 4]>,
    line_px: Vec<[f32; 2]>,
    shaped: Shaped,
    /// Labels of the last placed frame, sorted by (key, seq).
    labels: Vec<Label>,
    /// Labels being placed this frame.
    next: Vec<Label>,
    /// Which of `labels` a candidate already took over this frame.
    used: Vec<bool>,
    /// Keys and screen anchors of labels placed this frame, sorted by key.
    placed_keys: Vec<(u64, [f32; 2])>,
}

impl Default for Placer {
    fn default() -> Self {
        Self::new()
    }
}

impl Placer {
    pub fn new() -> Placer {
        Placer {
            grids: [Grid::new(), Grid::new(), Grid::new()],
            top: Vec::with_capacity(MAX_TOP_SPRITES),
            unshown: Vec::with_capacity(MAX_FRAME_CANDIDATES),
            cands: Vec::with_capacity(MAX_FRAME_CANDIDATES),
            sprites: vec![BLANK; MAX_PLACED_SPRITES],
            front: 0,
            back: MAX_PLACED_SPRITES,
            drawn: 0,
            boxes: Vec::with_capacity(MAX_COLLISION_BOXES),
            label_sprites: Vec::with_capacity(LABEL_SPRITES_CAP),
            label_boxes: Vec::with_capacity(LABEL_BOXES_CAP),
            line_px: Vec::with_capacity(2 * LINE_SIDE_POINTS + 1),
            shaped: Shaped {
                width: 0.0,
                cap_height: 0.0,
                glyphs: Vec::with_capacity(2 * MAX_LABEL_CHARS),
            },
            labels: Vec::with_capacity(MAX_PLACED_LABELS),
            next: Vec::with_capacity(MAX_PLACED_LABELS),
            used: Vec::with_capacity(MAX_PLACED_LABELS),
            placed_keys: Vec::with_capacity(MAX_PLACED_LABELS),
        }
    }

    /// Places one frame's labels; returns their sprites in draw order with
    /// opacity applied.
    pub fn place(&mut self, input: &PlaceInput) -> &[Sprite] {
        let cam = input.camera;
        self.front = 0;
        self.back = MAX_PLACED_SPRITES;
        self.boxes.clear();
        self.cands.clear();
        self.next.clear();
        self.placed_keys.clear();
        self.used.clear();
        self.used.resize(self.labels.len(), false);
        self.top.clear();
        for g in &mut self.grids {
            g.reset(cam.width, cam.height);
        }
        if cam.width > 0 && cam.height > 0 {
            let ratio = cam.effective_pixel_ratio() as f32;
            // Every layer checks the street grid: the route and the boxes
            // go there once.
            let grid = &mut self.grids[Layer::Streets as usize];
            mark_route(grid, cam, input.route, ratio);
            let finite = |m: &&[f32; 4]| m.iter().all(|v| v.is_finite());
            let markers = input.markers.iter().take(MAX_MARKERS);
            let covered = input.covered.iter().take(MAX_MARKERS - markers.len());
            for m in markers.filter(finite) {
                grid.insert_marker(*m);
            }
            for m in covered.filter(finite) {
                grid.insert_covered(*m);
            }
            self.gather(input, ratio);
            let tiles = input.tiles;
            // Labels shown last frame first: a label on screen keeps its
            // place, whatever comes into view or appears with a new zoom
            // level; it goes only when it leaves the screen, is covered,
            // or two shown labels meet (zooming out). Then priority and
            // rank. Of the candidates matching one shown label, the nearest
            // is tried first, so a candidate that cannot be placed (a
            // repeat of the same name) never takes the label's opacity
            // away.
            self.cands.sort_unstable_by_key(|c| {
                let l = &tiles[c.tile as usize][c.idx as usize];
                (
                    !c.shown,
                    l.priority,
                    l.rank,
                    l.key,
                    c.prev_dist,
                    c.tile,
                    c.idx,
                )
            });
            for i in 0..self.cands.len() {
                if self.next.len() >= MAX_PLACED_LABELS {
                    break;
                }
                self.try_place(input, i, ratio);
            }
        }
        // Fading sprites first, then the placed ones, then the place names,
        // contiguous.
        let fading = MAX_PLACED_SPRITES - self.back;
        self.sprites.copy_within(self.back.., self.front);
        let below = self.front + fading;
        self.sprites[..below].rotate_right(fading);
        self.drawn = below + self.top.len();
        self.sprites[below..self.drawn].copy_from_slice(&self.top);
        core::mem::swap(&mut self.labels, &mut self.next);
        self.labels.sort_unstable_by_key(|l| (l.key, l.seq));
        &self.sprites[..self.drawn]
    }

    /// Keeps the candidates that pass the detail filter and have an anchor
    /// on screen (or, for a label already shown, within [`EDGE_KEEP_PX`]
    /// of it), in tile order, and matches each with the previous frame. At
    /// most [`MAX_FRAME_CANDIDATES`]: past that, a label already shown
    /// takes the place of a new one kept earlier.
    fn gather(&mut self, input: &PlaceInput, ratio: f32) {
        let cam = input.camera;
        let zoom = cam.pose().zoom as f32;
        let dest = input.destination.map(|d| {
            let m_per_unit = EARTH_CIRCUMFERENCE_M * libm::cos(unproject(d).lat.to_radians());
            (d, m_per_unit)
        });
        let (w, h) = (cam.width as f32, cam.height as f32);
        let match_px = LABEL_MATCH_PX * ratio;
        let edge = EDGE_KEEP_PX * ratio;
        self.unshown.clear();
        for (ti, tile) in input.tiles.iter().enumerate() {
            for (ci, c) in tile.iter().enumerate() {
                let full = self.cands.len() >= MAX_FRAME_CANDIDATES;
                if full && self.unshown.is_empty() {
                    return;
                }
                if !wanted(c, input.detail, zoom, dest) {
                    continue;
                }
                let Some((world, seg)) = anchor_world(&c.geom) else {
                    continue;
                };
                let Some(a) = cam.world_to_screen(world) else {
                    continue;
                };
                let on_screen = a[0] >= 0.0 && a[1] >= 0.0 && a[0] <= w && a[1] <= h;
                if !on_screen
                    && !(a[0] >= -edge && a[1] >= -edge && a[0] <= w + edge && a[1] <= h + edge)
                {
                    continue;
                }
                let (prev, prev_dist) = self.find_prev(c.key, a, match_px);
                let shown = prev != NO_PREV && self.labels[prev as usize].placed;
                // Past the edge, only a label already shown goes on.
                if !on_screen && !shown {
                    continue;
                }
                let cand = Cand {
                    tile: ti as u32,
                    idx: ci as u32,
                    anchor: a,
                    world,
                    seg,
                    prev,
                    prev_dist,
                    shown,
                };
                if !full {
                    if !shown {
                        self.unshown.push(self.cands.len() as u32);
                    }
                    self.cands.push(cand);
                } else if shown {
                    // The cap never drops a label on screen: it takes the
                    // slot of the last new candidate kept.
                    if let Some(i) = self.unshown.pop() {
                        self.cands[i as usize] = cand;
                    }
                }
            }
        }
    }

    /// The previous frame's label with this key whose anchor is nearest to
    /// `a`, within `max_px`, and its distance as sortable bits (see
    /// `Cand::prev_dist`).
    fn find_prev(&self, key: u64, a: [f32; 2], max_px: f32) -> (u32, u32) {
        let start = self.labels.partition_point(|l| l.key < key);
        let mut best = (NO_PREV, max_px);
        for (i, l) in self.labels[start..].iter().enumerate() {
            if l.key != key {
                break;
            }
            let d = dist(l.anchor, a);
            if d <= best.1 && (best.0 == NO_PREV || d < best.1) {
                best = ((start + i) as u32, d);
            }
        }
        match best.0 {
            NO_PREV => (NO_PREV, u32::MAX),
            // Finite and non-negative: the bits order like the value.
            i => (i, best.1.to_bits()),
        }
    }

    /// Lays out candidate `i` (in sorted order) and places it, fades it out,
    /// or drops it.
    fn try_place(&mut self, input: &PlaceInput, i: usize, ratio: f32) {
        let cam = input.camera;
        let cand = self.cands[i];
        let c = &input.tiles[cand.tile as usize][cand.idx as usize];
        let prev = (cand.prev != NO_PREV && !self.used[cand.prev as usize])
            .then(|| self.labels[cand.prev as usize]);
        let depth = cam.depth(cand.world) as f32;
        let scale = (1.0 / depth).clamp(LABEL_SCALE_MIN, LABEL_SCALE_MAX) * ratio;
        let mut flipped = prev.is_some_and(|p| p.flipped);
        self.label_sprites.clear();
        self.label_boxes.clear();
        let laid = match &c.geom {
            Geom::Point(_) => {
                let price = match (c.kind, c.feature_id) {
                    (LabelKind::Poi(PoiClass::Fuel), Some(id)) => input.prices.get(id),
                    _ => None,
                };
                let b = layout_point(
                    input.atlas,
                    input.palette,
                    &c.kind,
                    &c.text,
                    price,
                    cand.anchor,
                    scale,
                    &mut self.label_sprites,
                );
                self.label_boxes.push(b);
                true
            }
            Geom::Line { points, .. } => {
                let paint = &input.palette.street;
                shape(input.atlas, paint, &c.text, scale, &mut self.shaped);
                let need = self.shaped.width / 2.0 + 1.0;
                match line_window(
                    cam,
                    points,
                    cand.seg as usize,
                    cand.anchor,
                    need,
                    &mut self.line_px,
                ) {
                    Some(anchor_px) => layout_line(
                        input.atlas,
                        paint,
                        &c.text,
                        &self.line_px,
                        anchor_px,
                        scale,
                        &mut flipped,
                        &mut self.label_sprites,
                        &mut self.label_boxes,
                    ),
                    None => false,
                }
            }
        };
        // Returning here leaves the previous label untaken: if it was
        // shown it disappears at once (nothing to draw a fade from).
        let layer = Layer::of(c.kind);
        let room = self.back - self.front - self.top.len();
        let top_full =
            layer == Layer::Names && self.top.len() + self.label_sprites.len() > MAX_TOP_SPRITES;
        if !laid || self.label_sprites.len() > room || top_full {
            return;
        }

        // Collision hysteresis: a label shown last frame keeps its place
        // while only its padding touches another label.
        let shrink = if prev.is_some_and(|p| p.placed) {
            LABEL_PADDING_PX * scale
        } else {
            0.0
        };
        // A label already shown stays while any part of it is on screen: it
        // slides out with the map instead of fading. A new one shows once it
        // fits on screen, so a cut label never takes the place of a whole
        // one.
        let was_shown = prev.is_some_and(|p| p.placed);
        let (w, h) = (cam.width as f32, cam.height as f32);
        let on_screen = |b: &[f32; 4]| b[2] > 0.0 && b[3] > 0.0 && b[0] < w && b[1] < h;
        let fits = |b: &[f32; 4]| b[0] >= 0.0 && b[1] >= 0.0 && b[2] <= w && b[3] <= h;
        let inside = if was_shown {
            self.label_boxes.iter().any(on_screen)
        } else {
            self.label_boxes.iter().all(fits)
        };
        // House numbers repeat by nature (each street has its 12).
        let repeats = !c.text.is_empty()
            && c.kind != LabelKind::HouseNumber
            && self.repeats(c.key, cand.anchor, LABEL_REPEAT_PX * ratio);
        let checked = layer.checks();
        let grids = &self.grids;
        let hit_by = |covered: bool| {
            self.label_boxes.iter().any(|b| {
                checked.iter().any(|l| {
                    let g = &grids[*l as usize];
                    if covered {
                        g.hits(*b, shrink)
                    } else {
                        g.hits_besides_covered(*b, shrink)
                    }
                })
            })
        };
        let own = &self.grids[layer as usize];
        let free = !repeats
            && self.boxes.len() + self.label_boxes.len() <= MAX_COLLISION_BOXES
            && own.fits(&self.label_boxes)
            && !hit_by(false);
        let place = free && inside && !hit_by(true);
        if free && inside && !place && matches!(c.geom, Geom::Point(_)) {
            // A place or POI hidden only by the UI over the map keeps its
            // spot, so a lesser neighbour does not take it meanwhile and it
            // shows again once uncovered. Street names slide along their
            // road and hold nothing.
            for b in &self.label_boxes {
                self.grids[layer as usize].insert_rect(*b);
            }
        }

        if prev.is_some() {
            self.used[cand.prev as usize] = true;
        }
        let from = prev.map_or(0.0, |p| p.opacity);
        let opacity = step(from, place, input.dt_s, input.fade_s);
        if !place && opacity <= 0.0 {
            return;
        }
        let start = self.boxes.len() as u32;
        if place {
            for b in &self.label_boxes {
                self.grids[layer as usize].insert_rect(*b);
            }
            self.boxes.extend_from_slice(&self.label_boxes);
            if !c.text.is_empty() {
                let at = self.placed_keys.partition_point(|k| k.0 <= c.key);
                self.placed_keys.insert(at, (c.key, cand.anchor));
            }
        }
        for s in &mut self.label_sprites {
            s.opacity = opacity;
        }
        let n = self.label_sprites.len();
        if place && layer == Layer::Names {
            self.top.extend_from_slice(&self.label_sprites);
        } else if place {
            self.sprites[self.front..self.front + n].copy_from_slice(&self.label_sprites);
            self.front += n;
        } else {
            self.back -= n;
            self.sprites[self.back..self.back + n].copy_from_slice(&self.label_sprites);
        }
        let seq = self.next.len() as u32;
        self.next.push(Label {
            key: c.key,
            kind: c.kind,
            world: cand.world,
            anchor: cand.anchor,
            opacity,
            flipped,
            placed: place,
            boxes: (start, self.boxes.len() as u32),
            seq,
        });
    }

    /// A label with this key was placed this frame within `max_px` of `a`.
    fn repeats(&self, key: u64, a: [f32; 2], max_px: f32) -> bool {
        let start = self.placed_keys.partition_point(|k| k.0 < key);
        self.placed_keys[start..]
            .iter()
            .take_while(|k| k.0 == key)
            .any(|k| dist(k.1, a) < max_px)
    }

    /// The place name or POI of the last placed frame under `at` (screen
    /// px), its box grown by `slop_px`: a place name first (drawn on top),
    /// then the nearest box center. Fading labels, street names, road
    /// numbers and house numbers are never hit.
    pub fn hit(&self, at: [f32; 2], slop_px: f32) -> Option<LabelHit> {
        let slop = if slop_px.is_finite() {
            slop_px.max(0.0)
        } else {
            0.0
        };
        let under = |b: &[f32; 4]| {
            at[0] >= b[0] - slop
                && at[0] <= b[2] + slop
                && at[1] >= b[1] - slop
                && at[1] <= b[3] + slop
        };
        // (below the names, distance to the box center, label)
        let mut best: Option<(bool, f32, &Label)> = None;
        for l in self.labels.iter().filter(|l| l.placed) {
            let below = match l.kind {
                LabelKind::Street | LabelKind::RoadRef | LabelKind::HouseNumber => continue,
                k => Layer::of(k) != Layer::Names,
            };
            for b in &self.boxes[l.boxes.0 as usize..l.boxes.1 as usize] {
                if !under(b) {
                    continue;
                }
                let d = dist(at, [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0]);
                if best.is_none_or(|(bb, bd, _)| (below, d) < (bb, bd)) {
                    best = Some((below, d, l));
                }
            }
        }
        best.map(|(_, _, l)| LabelHit {
            key: l.key,
            kind: l.kind,
            world: l.world,
        })
    }

    /// Some label is fading (opacity strictly between 0 and 1).
    pub fn animating(&self) -> bool {
        self.labels
            .iter()
            .any(|l| l.opacity > 0.0 && l.opacity < 1.0)
    }

    /// Key, screen anchor, opacity and "placed" (not fading out) of every
    /// label drawn in the last frame. For tests: never print the anchors.
    #[doc(hidden)]
    pub fn drawn_labels(&self) -> impl Iterator<Item = (u64, [f32; 2], f32, bool)> + '_ {
        self.labels
            .iter()
            .map(|l| (l.key, l.anchor, l.opacity, l.placed))
    }

    /// Collision boxes of the labels placed in the last frame.
    pub fn shown_boxes(&self) -> &[[f32; 4]] {
        &self.boxes
    }
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    libm::hypotf(b[0] - a[0], b[1] - a[1])
}

/// Moves `from` toward 1 (placed) or 0 by `dt_s / fade_s`; a fade of 0
/// snaps.
fn step(from: f32, placed: bool, dt_s: f32, fade_s: f32) -> f32 {
    let target = if placed { 1.0 } else { 0.0 };
    if !(fade_s.is_finite() && fade_s > 0.0) {
        return target;
    }
    let dt = if dt_s.is_finite() { dt_s.max(0.0) } else { 0.0 };
    let d = dt / fade_s;
    let o = if placed { from + d } else { from - d }.clamp(0.0, 1.0);
    if o > 1.0 - OPACITY_EPS {
        1.0
    } else if o < OPACITY_EPS {
        0.0
    } else {
        o
    }
}

/// Emits the dropped last point of a run of route points, if any.
fn flush(
    grid: &mut Grid,
    last: &mut Option<[f32; 2]>,
    pending: &mut Option<[f32; 2]>,
    r: f32,
    left: &mut usize,
) {
    if let (Some(l), Some(p)) = (*last, pending.take())
        && *left > 0
    {
        if grid.insert_capsule(l, p, r) {
            *left -= 1;
        }
        *last = Some(p);
    }
}

/// The part of world segment `a`–`b` whose depth is at least
/// [`ROUTE_MIN_DEPTH`] (depth is affine along a ground segment), with flags
/// telling which end was cut.
fn clip_depth(
    cam: &Camera,
    a: WorldPoint,
    b: WorldPoint,
) -> Option<(WorldPoint, WorldPoint, bool, bool)> {
    let (da, db) = (cam.depth(a), cam.depth(b));
    if !(da.is_finite() && db.is_finite()) || (da < ROUTE_MIN_DEPTH && db < ROUTE_MIN_DEPTH) {
        return None;
    }
    let lerp = |t: f64| WorldPoint {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    };
    let cut = |d0: f64, d1: f64| (ROUTE_MIN_DEPTH - d0) / (d1 - d0);
    if da < ROUTE_MIN_DEPTH {
        Some((lerp(cut(da, db)), b, true, false))
    } else if db < ROUTE_MIN_DEPTH {
        Some((a, lerp(cut(da, db)), false, true))
    } else {
        Some((a, b, false, false))
    }
}

/// Marks the route keep-outs: screen segments (points at least
/// [`ROUTE_SIMPLIFY_PX`] apart) grown by the half width plus
/// [`ROUTE_CLEARANCE_PX`]. At most [`MAX_ROUTE_SEGMENTS`] segments that
/// reach the screen are marked; segments wholly off screen cost nothing
/// but the projection.
fn mark_route(grid: &mut Grid, cam: &Camera, route: &[Keepout], ratio: f32) {
    let min_step = ROUTE_SIMPLIFY_PX * ratio;
    let mut left = MAX_ROUTE_SEGMENTS;
    for k in route {
        let half = if k.half_width_px.is_finite() {
            k.half_width_px.max(0.0)
        } else {
            0.0
        };
        let r = half + ROUTE_CLEARANCE_PX * ratio;
        // Last emitted screen point, and a dropped point to end on.
        let mut last: Option<[f32; 2]> = None;
        let mut pending: Option<[f32; 2]> = None;
        for w in k.points.windows(2) {
            if left == 0 {
                return;
            }
            let Some((a, b, a_cut, b_cut)) = clip_depth(cam, w[0], w[1]) else {
                flush(grid, &mut last, &mut pending, r, &mut left);
                last = None;
                continue;
            };
            let (Some(sa), Some(sb)) = (cam.world_to_screen(a), cam.world_to_screen(b)) else {
                flush(grid, &mut last, &mut pending, r, &mut left);
                last = None;
                continue;
            };
            if a_cut || last.is_none() {
                flush(grid, &mut last, &mut pending, r, &mut left);
                last = Some(sa);
            }
            let from = last.unwrap_or(sa);
            if b_cut || dist(from, sb) >= min_step {
                if left == 0 {
                    return;
                }
                if grid.insert_capsule(from, sb, r) {
                    left -= 1;
                }
                last = Some(sb);
                pending = None;
            } else {
                pending = Some(sb);
            }
            if b_cut {
                last = None;
            }
        }
        flush(grid, &mut last, &mut pending, r, &mut left);
    }
}

/// Collision layers. Place names are drawn on top and hide no icon; street
/// names keep clear of everything; icons (POIs, house numbers) sit under
/// place names but keep clear of street names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    Names = 0,
    Streets = 1,
    Icons = 2,
}

impl Layer {
    fn of(k: LabelKind) -> Layer {
        match k {
            LabelKind::City | LabelKind::Town | LabelKind::Village | LabelKind::Neighbourhood => {
                Layer::Names
            }
            LabelKind::Street | LabelKind::RoadRef => Layer::Streets,
            LabelKind::Poi(_) | LabelKind::HouseNumber => Layer::Icons,
        }
    }

    /// The grids a label of this layer must keep clear of. The street grid
    /// holds the route, markers and UI boxes, so every layer checks it.
    fn checks(self) -> &'static [Layer] {
        match self {
            Layer::Names => &[Layer::Names, Layer::Streets],
            Layer::Streets => &[Layer::Names, Layer::Streets, Layer::Icons],
            Layer::Icons => &[Layer::Streets, Layer::Icons],
        }
    }
}

/// Is `c` shown at this detail level and zoom? `dest`: the destination and
/// metres per world unit there.
fn wanted(c: &LabelCandidate, detail: Detail, zoom: f32, dest: Option<(WorldPoint, f64)>) -> bool {
    match c.kind {
        LabelKind::Poi(_) if c.rank > poi_max_rank(zoom) => false,
        LabelKind::Poi(PoiClass::Other) => detail == Detail::Browsing,
        // Unnamed parkings crowd a browsed street map; while driving the
        // everyday set keeps them.
        LabelKind::Poi(PoiClass::Parking) if c.text.is_empty() => {
            detail == Detail::Driving || zoom >= UNNAMED_PARKING_BROWSE_MIN_ZOOM
        }
        LabelKind::HouseNumber => match detail {
            Detail::Browsing => zoom >= HOUSENUMBER_BROWSE_MIN_ZOOM,
            Detail::Driving => {
                let (Some((d, m_per_unit)), Geom::Point(p)) = (dest, &c.geom) else {
                    return false;
                };
                let m = libm::hypot(p.x - d.x, p.y - d.y) * m_per_unit;
                zoom >= HOUSENUMBER_DRIVE_MIN_ZOOM && m <= f64::from(HOUSENUMBER_DEST_RADIUS_M)
            }
        },
        _ => true,
    }
}

/// The anchor's world point and, for a line, the segment holding it.
/// `None` for a line too short or an anchor that is not finite.
pub(super) fn anchor_world(g: &Geom) -> Option<(WorldPoint, u32)> {
    let (points, anchor_m, z) = match g {
        Geom::Point(p) => return Some((*p, 0)),
        Geom::Line {
            points,
            anchor_m,
            z,
        } => (points, *anchor_m, *z),
    };
    if points.len() < 2 || !anchor_m.is_finite() || anchor_m < 0.0 {
        return None;
    }
    let target = f64::from(anchor_m) * tile_size(z);
    let mut start = 0.0f64;
    let last = points.len() - 2;
    for (i, w) in points.windows(2).enumerate() {
        let len = libm::hypot(w[1].x - w[0].x, w[1].y - w[0].y);
        if !len.is_finite() {
            return None;
        }
        if target <= start + len || i == last {
            let t = if len > 0.0 {
                ((target - start) / len).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let p = WorldPoint {
                x: w[0].x + (w[1].x - w[0].x) * t,
                y: w[0].y + (w[1].y - w[0].y) * t,
            };
            return Some((p, i as u32));
        }
        start += len;
    }
    None
}

/// Projects the line around its anchor into `out`: vertices back from
/// `points[seg]` and on from `points[seg + 1]`, each side until it reaches
/// `need` screen px from the anchor (or [`LINE_SIDE_POINTS`] vertices or
/// the line's end), with the anchor itself in between. Returns the anchor's
/// distance along `out`, or `None` when a vertex is behind the camera.
fn line_window(
    cam: &Camera,
    points: &[WorldPoint],
    seg: usize,
    anchor: [f32; 2],
    need: f32,
    out: &mut Vec<[f32; 2]>,
) -> Option<f32> {
    out.clear();
    if !need.is_finite() || seg + 1 >= points.len() {
        return None;
    }
    let (mut back, mut last) = (0.0f32, anchor);
    for p in points[..=seg].iter().rev().take(LINE_SIDE_POINTS) {
        let s = cam.world_to_screen(*p)?;
        back += dist(last, s);
        out.push(s);
        last = s;
        if back >= need {
            break;
        }
    }
    out.reverse();
    out.push(anchor);
    let (mut fwd, mut last) = (0.0f32, anchor);
    for p in points[seg + 1..].iter().take(LINE_SIDE_POINTS) {
        let s = cam.world_to_screen(*p)?;
        fwd += dist(last, s);
        out.push(s);
        last = s;
        if fwd >= need {
            break;
        }
    }
    Some(back)
}

#[cfg(test)]
mod tests;
