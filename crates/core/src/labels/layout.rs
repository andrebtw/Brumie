// SPDX-License-Identifier: GPL-3.0-or-later
//! Label text layout: glyph runs shaped from the pack atlas and laid out as
//! screen-space sprites, either around a point (places, house numbers, POIs
//! with their icon and price pill) or along a projected line (streets).
//!
//! Everything is in screen px, y down. `scale` already holds the pixel ratio
//! and the depth factor; paint sizes and the fixed sizes below are logical px.
//! Nothing allocates beyond pushing into the caller's buffers.
//!
//! Atlas rects (glyphs and icons) include [`SDF_SPREAD_PX`] of padding on
//! every side, so a sprite is the whole rect scaled; the visible ink is
//! smaller. Icons hold 32 px of content.

use crate::atlas::{GLYPH_EM_PX, GlyphAtlas, IconKind, Rect, SDF_SPREAD_PX};
use crate::style::{LabelPalette, Rgba, TextPaint};
use alloc::vec::Vec;
use core::f32::consts::PI;
use core::fmt;

use super::{
    HALO_PX, LABEL_PADDING_PX, LabelKind, MAX_GLYPH_TURN_DEG, MAX_LABEL_CHARS, PoiClass,
    UPRIGHT_HYSTERESIS_DEG,
};

/// Glyphs shaped per text at most (uppercasing can lengthen a label).
const MAX_SHAPED_GLYPHS: usize = 2 * MAX_LABEL_CHARS;
/// Content size of every icon in the atlas, px.
const ICON_CONTENT_PX: f32 = 32.0;
const ICON_DISC_PX: f32 = 20.0;
const ICON_BORDER_PX: f32 = 2.0;
const ICON_SYMBOL_PX: f32 = 13.0;
const PILL_HEIGHT_PX: f32 = 18.0;
const PILL_BORDER_PX: f32 = 1.0;
/// Space between the price text and the pill's ends (designer's call).
const PILL_PAD_PX: f32 = 6.0;
/// A route's time tag: the pill at the mockup's tag size.
const TAG_HEIGHT_PX: f32 = 24.0;
const TAG_PAD_PX: f32 = 7.5;
/// Gap after the icon and after the pill.
const GAP_PX: f32 = 4.0;
/// Cap height when the atlas has no 'H', in em.
const DEFAULT_CAP_EM: f32 = 0.7;

/// One quad to draw: an atlas rect stretched over a rotated screen box.
#[derive(Clone, Copy, PartialEq)]
pub struct Sprite {
    pub uv: Rect,
    /// Screen px, y down.
    pub center: [f32; 2],
    /// Screen px, before rotation.
    pub size: [f32; 2],
    /// Clockwise on screen (y down): +90° turns the right edge to the bottom.
    pub rotation_rad: f32,
    pub fill: Rgba,
    pub halo: Rgba,
    /// Halo width outside the fill edge, screen px (0: none).
    pub halo_px: f32,
    pub opacity: f32,
}

impl fmt::Debug for Sprite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sprite")
            .field("uv", &self.uv)
            .field("geometry", &"<hidden>")
            .field("fill", &self.fill)
            .field("halo", &self.halo)
            .field("opacity", &self.opacity)
            .finish()
    }
}

/// A shaped run. `width`, `cap_height` and pen x are screen px at the paint's
/// size times `scale`; each glyph is (atlas rect, pen x, left, top) with
/// left/top in atlas px at [`GLYPH_EM_PX`], as in [`crate::atlas::GlyphInfo`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shaped {
    pub width: f32,
    pub cap_height: f32,
    pub glyphs: Vec<(Rect, f32, i8, i8)>,
}

/// One shaped glyph, positions in screen px from the start of the run.
#[derive(Clone, Copy)]
struct Glyph {
    rect: Rect,
    pen: f32,
    left: i8,
    top: i8,
    advance: f32,
}

/// Screen px per atlas px for a paint.
fn em_scale(paint: &TextPaint, scale: f32) -> f32 {
    paint.size_px * scale / f32::from(GLYPH_EM_PX)
}

fn cap_height(atlas: &GlyphAtlas, paint: &TextPaint, scale: f32) -> f32 {
    let cap = match atlas.glyph(paint.weight, 'H') {
        Some(g) => (f32::from(g.top) - f32::from(SDF_SPREAD_PX)).max(0.0),
        None => DEFAULT_CAP_EM * f32::from(GLYPH_EM_PX),
    };
    cap * em_scale(paint, scale)
}

/// Walks `text` glyph by glyph (uppercased when the paint says so, control
/// characters dropped, at most [`MAX_SHAPED_GLYPHS`]), calling `f` for each.
/// Returns the run's width.
fn run(
    atlas: &GlyphAtlas,
    paint: &TextPaint,
    text: &str,
    scale: f32,
    mut f: impl FnMut(&Glyph),
) -> f32 {
    let k = em_scale(paint, scale);
    let spacing = paint.letter_spacing_em * paint.size_px * scale;
    let fallback_adv = atlas
        .glyph(paint.weight, '0')
        .map_or(0.6 * f32::from(GLYPH_EM_PX), |g| g.advance);
    let fallback = atlas.icon(IconKind::Fallback);
    let mut pen = 0.0f32;
    let mut prev: Option<char> = None;
    let mut n = 0usize;
    let mut one = |c: char| {
        if n >= MAX_SHAPED_GLYPHS {
            return;
        }
        if let Some(p) = prev {
            pen += spacing + atlas.kerning(paint.weight, p, c) * k;
        }
        let g = match atlas.glyph(paint.weight, c) {
            Some(g) => Glyph {
                rect: g.rect,
                pen,
                left: g.left,
                top: g.top,
                advance: g.advance * k,
            },
            None => {
                // The fallback box sits on the baseline, centered in the
                // advance of '0'. Its rect has the SDF padding too.
                let rect = fallback.unwrap_or(Rect {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                });
                let left = (fallback_adv - f32::from(rect.w)) / 2.0;
                let top = f32::from(rect.h) - f32::from(SDF_SPREAD_PX);
                Glyph {
                    rect,
                    pen,
                    left: clamp_i8(left),
                    top: clamp_i8(top),
                    advance: fallback_adv * k,
                }
            }
        };
        f(&g);
        pen += g.advance;
        prev = Some(c);
        n += 1;
    };
    for c in text.chars() {
        if c.is_control() {
            continue;
        }
        if paint.uppercase {
            c.to_uppercase().for_each(&mut one);
        } else {
            one(c);
        }
    }
    pen
}

fn clamp_i8(v: f32) -> i8 {
    libm::roundf(v).clamp(-128.0, 127.0) as i8
}

/// Shapes `text` with `paint` at `scale` into `out` (cleared first).
/// A character the atlas lacks takes [`IconKind::Fallback`] and the advance
/// of `'0'`.
pub fn shape(atlas: &GlyphAtlas, paint: &TextPaint, text: &str, scale: f32, out: &mut Shaped) {
    out.glyphs.clear();
    let glyphs = &mut out.glyphs;
    out.width = run(atlas, paint, text, scale, |g| {
        glyphs.push((g.rect, g.pen, g.left, g.top));
    });
    out.cap_height = cap_height(atlas, paint, scale);
}

/// Offset of a glyph sprite's center from its pen point on the baseline,
/// screen px, y down.
fn glyph_offset(g: &Glyph, k: f32) -> [f32; 2] {
    [
        (f32::from(g.left) + f32::from(g.rect.w) / 2.0) * k,
        -(f32::from(g.top) - f32::from(g.rect.h) / 2.0) * k,
    ]
}

fn text_sprite(
    g: &Glyph,
    k: f32,
    center: [f32; 2],
    rotation_rad: f32,
    paint: &TextPaint,
    scale: f32,
) -> Sprite {
    Sprite {
        uv: g.rect,
        center,
        size: [f32::from(g.rect.w) * k, f32::from(g.rect.h) * k],
        rotation_rad,
        fill: paint.color,
        halo: paint.halo,
        halo_px: HALO_PX * scale,
        opacity: 1.0,
    }
}

/// Pushes an upright run starting at `x0` on `baseline`.
fn push_text(
    atlas: &GlyphAtlas,
    paint: &TextPaint,
    text: &str,
    scale: f32,
    x0: f32,
    baseline: f32,
    out: &mut Vec<Sprite>,
) {
    let k = em_scale(paint, scale);
    run(atlas, paint, text, scale, |g| {
        if g.rect.w == 0 || g.rect.h == 0 {
            return;
        }
        let o = glyph_offset(g, k);
        out.push(text_sprite(
            g,
            k,
            [x0 + g.pen + o[0], baseline + o[1]],
            0.0,
            paint,
            scale,
        ));
    });
}

/// An icon sprite whose 32 px of content come out `content_px` wide.
fn icon_sprite(
    uv: Rect,
    center: [f32; 2],
    content_px: f32,
    fill: Rgba,
    halo: Rgba,
    halo_px: f32,
) -> Sprite {
    let f = content_px / ICON_CONTENT_PX;
    Sprite {
        uv,
        center,
        size: [f32::from(uv.w) * f, f32::from(uv.h) * f],
        rotation_rad: 0.0,
        fill,
        halo,
        halo_px,
        opacity: 1.0,
    }
}

fn grow(b: &mut [f32; 4], r: [f32; 4]) {
    b[0] = b[0].min(r[0]);
    b[1] = b[1].min(r[1]);
    b[2] = b[2].max(r[2]);
    b[3] = b[3].max(r[3]);
}

fn poi_index(c: PoiClass) -> usize {
    match c {
        PoiClass::Pharmacy => 0,
        PoiClass::Grocery => 1,
        PoiClass::Bakery => 2,
        PoiClass::Restaurant => 3,
        PoiClass::Fuel => 4,
        PoiClass::Parking => 5,
        PoiClass::Other => 6,
    }
}

fn poi_symbol(c: PoiClass) -> Option<IconKind> {
    Some(match c {
        PoiClass::Pharmacy => IconKind::Pharmacy,
        PoiClass::Grocery => IconKind::Grocery,
        PoiClass::Bakery => IconKind::Bakery,
        PoiClass::Restaurant => IconKind::Restaurant,
        PoiClass::Fuel => IconKind::Fuel,
        PoiClass::Parking => IconKind::Parking,
        PoiClass::Other => return None,
    })
}

/// Lays out a point label at `at` and returns its bounding box
/// `[x0, y0, x1, y1]` (screen px, padded by [`LABEL_PADDING_PX`] × `scale`).
///
/// Places and house numbers: the text centered on `at`. POIs: the icon
/// centered on `at` (a class-colored disc whose 2 px border is the SDF halo
/// in the name's halo color, then the white symbol; `Other` has none), then
/// the price pill when `price` is given, then the name, left-aligned, 4 px
/// after the icon or pill. Sprite order: disc, symbol, pill left half, pill
/// middle (left out when it has no width), pill right half, price glyphs,
/// name glyphs.
#[allow(clippy::too_many_arguments)]
pub fn layout_point(
    atlas: &GlyphAtlas,
    palette: &LabelPalette,
    kind: &LabelKind,
    text: &str,
    price: Option<&str>,
    at: [f32; 2],
    scale: f32,
    out: &mut Vec<Sprite>,
) -> [f32; 4] {
    let paint = match kind {
        LabelKind::Street | LabelKind::RoadRef => &palette.street,
        LabelKind::City => &palette.city,
        LabelKind::Town => &palette.town,
        LabelKind::Village => &palette.village,
        LabelKind::Neighbourhood => &palette.neighbourhood,
        LabelKind::Poi(_) => &palette.poi,
        LabelKind::HouseNumber => &palette.house_number,
    };
    let em = paint.size_px * scale;
    let cap = cap_height(atlas, paint, scale);
    let mut b = [at[0], at[1], at[0], at[1]];

    let w = run(atlas, paint, text, scale, |_| {});
    let text_x0 = match kind {
        LabelKind::Poi(class) => {
            let r = (ICON_DISC_PX / 2.0 + ICON_BORDER_PX) * scale;
            grow(&mut b, [at[0] - r, at[1] - r, at[0] + r, at[1] + r]);
            if let Some(disc) = atlas.icon(IconKind::Disc) {
                let fill = palette.icon_fill[poi_index(*class)];
                out.push(icon_sprite(
                    disc,
                    at,
                    ICON_DISC_PX * scale,
                    fill,
                    paint.halo,
                    ICON_BORDER_PX * scale,
                ));
            }
            if let Some(sym) = poi_symbol(*class).and_then(|k| atlas.icon(k)) {
                let c = palette.icon_symbol;
                out.push(icon_sprite(sym, at, ICON_SYMBOL_PX * scale, c, c, 0.0));
            }
            let mut right = at[0] + r;
            if let Some(price) = price {
                right = push_pill(
                    atlas,
                    palette,
                    price,
                    [right + GAP_PX * scale, at[1]],
                    scale,
                    out,
                    &mut b,
                );
            }
            right + GAP_PX * scale
        }
        _ => at[0] - w / 2.0,
    };

    if !text.is_empty() {
        push_text(atlas, paint, text, scale, text_x0, at[1] + cap / 2.0, out);
        grow(
            &mut b,
            [text_x0, at[1] - em / 2.0, text_x0 + w, at[1] + em / 2.0],
        );
    }
    let p = LABEL_PADDING_PX * scale;
    [b[0] - p, b[1] - p, b[2] + p, b[3] + p]
}

/// Pushes the price pill whose outer left edge is at `left[0]`, vertically
/// centered on `left[1]`; returns its outer right edge. The pill is a disc cut
/// in two halves with its center column stretched between them; the 1 px
/// border is the SDF halo.
fn push_pill(
    atlas: &GlyphAtlas,
    palette: &LabelPalette,
    price: &str,
    left: [f32; 2],
    scale: f32,
    out: &mut Vec<Sprite>,
    b: &mut [f32; 4],
) -> f32 {
    let paint = &palette.price_text;
    let tw = run(atlas, paint, price, scale, |_| {});
    let border = PILL_BORDER_PX * scale;
    let d = (PILL_HEIGHT_PX - 2.0 * PILL_BORDER_PX) * scale;
    let r = d / 2.0;
    let fill_len = (tw + 2.0 * PILL_PAD_PX * scale).max(d);
    let middle = fill_len - d;
    let (x0, cy) = (left[0] + border, left[1]);
    let outer_right = x0 + fill_len + border;
    grow(b, [left[0], cy - r - border, outer_right, cy + r + border]);

    push_capsule(
        atlas,
        [x0, cy],
        d,
        middle,
        (palette.price_fill, palette.price_border, border),
        out,
    );
    let cap = cap_height(atlas, paint, scale);
    push_text(
        atlas,
        paint,
        price,
        scale,
        x0 + (fill_len - tw) / 2.0,
        cy + cap / 2.0,
        out,
    );
    outer_right
}

/// Pushes a pill's background: a disc of `d` screen px cut in two halves,
/// `middle` px of its center column stretched between them. `at` is the left
/// end of the fill at the pill's center line; the border is the SDF halo.
fn push_capsule(
    atlas: &GlyphAtlas,
    at: [f32; 2],
    d: f32,
    middle: f32,
    (fill, halo, halo_px): (Rgba, Rgba, f32),
    out: &mut Vec<Sprite>,
) {
    let Some(disc) = atlas.icon(IconKind::Disc) else {
        return;
    };
    let [x0, cy] = at;
    let r = d / 2.0;
    let f = d / ICON_CONTENT_PX;
    // Each half holds the center column (both halves of an odd width).
    let half = disc.w - disc.w / 2;
    let piece = |uv: Rect, center_x: f32, width: f32| Sprite {
        uv,
        center: [center_x, cy],
        size: [width, f32::from(disc.h) * f],
        rotation_rad: 0.0,
        fill,
        halo,
        halo_px,
        opacity: 1.0,
    };
    let wh = f32::from(half) * f;
    let (lc, rc) = (x0 + r, x0 + r + middle);
    out.push(piece(Rect { w: half, ..disc }, lc - wh / 2.0, wh));
    let column = Rect {
        x: disc.x + disc.w / 2,
        w: 1.min(disc.w),
        ..disc
    };
    if middle > 0.0 {
        out.push(piece(column, (lc + rc) / 2.0, middle));
    }
    out.push(piece(
        Rect {
            x: disc.x + disc.w / 2,
            w: half,
            ..disc
        },
        rc + wh / 2.0,
        wh,
    ));
}

/// Lays out a tag centered on `center` (screen px) and returns its outer box
/// `[x0, y0, x1, y1]`: the price pill's construction filled with `fill`,
/// without a border, then `text` in `ink`. `paint` gives the text's size and
/// weight; its colors are not used.
#[allow(clippy::too_many_arguments)]
pub fn layout_tag(
    atlas: &GlyphAtlas,
    paint: &TextPaint,
    text: &str,
    center: [f32; 2],
    scale: f32,
    fill: Rgba,
    ink: Rgba,
    out: &mut Vec<Sprite>,
) -> [f32; 4] {
    let paint = TextPaint {
        color: ink,
        halo: fill,
        ..*paint
    };
    let tw = run(atlas, &paint, text, scale, |_| {});
    let d = TAG_HEIGHT_PX * scale;
    let fill_len = (tw + 2.0 * TAG_PAD_PX * scale).max(d);
    let [cx, cy] = center;
    let x0 = cx - fill_len / 2.0;
    push_capsule(atlas, [x0, cy], d, fill_len - d, (fill, fill, 0.0), out);
    let cap = cap_height(atlas, &paint, scale);
    push_text(
        atlas,
        &paint,
        text,
        scale,
        cx - tw / 2.0,
        cy + cap / 2.0,
        out,
    );
    [x0, cy - d / 2.0, x0 + fill_len, cy + d / 2.0]
}

/// The box [`layout_tag`] gives `text` (a travel time) at `size_px`, without
/// an atlas: never smaller, a little wider.
pub fn tag_box(text: &str, size_px: f32, center: [f32; 2], scale: f32) -> [f32; 4] {
    // Bold advances of the map font, rounded up.
    let em: f32 = text
        .chars()
        .map(|c| match c {
            ' ' | '\u{a0}' => 0.3,
            '1' => 0.45,
            'm' => 0.95,
            _ => 0.68,
        })
        .sum();
    let w = (em * size_px + 2.0 * TAG_PAD_PX).max(TAG_HEIGHT_PX) * scale / 2.0;
    let h = TAG_HEIGHT_PX * scale / 2.0;
    let [x, y] = center;
    [x - w, y - h, x + w, y + h]
}

/// Point and tangent lookups along a polyline by distance, walking from the
/// last position (forward or back), so a label costs O(points + glyphs).
struct Walker<'a> {
    line: &'a [[f32; 2]],
    /// Current segment `line[i]..line[i + 1]` and the distance at its start.
    i: usize,
    start: f32,
}

fn seg_len(a: [f32; 2], b: [f32; 2]) -> f32 {
    libm::hypotf(b[0] - a[0], b[1] - a[1])
}

impl Walker<'_> {
    fn at(&mut self, d: f32) -> [f32; 2] {
        let last = self.line.len() - 2;
        loop {
            let len = seg_len(self.line[self.i], self.line[self.i + 1]);
            if d > self.start + len && self.i < last {
                self.start += len;
                self.i += 1;
            } else if d < self.start && self.i > 0 {
                self.i -= 1;
                self.start -= seg_len(self.line[self.i], self.line[self.i + 1]);
            } else {
                let (a, b) = (self.line[self.i], self.line[self.i + 1]);
                let t = if len > 0.0 {
                    ((d - self.start) / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            }
        }
    }
}

/// Wraps an angle into (-π, π].
fn wrap(a: f32) -> f32 {
    let mut a = a % (2.0 * PI);
    if a > PI {
        a -= 2.0 * PI;
    } else if a <= -PI {
        a += 2.0 * PI;
    }
    a
}

/// Lays out `text` along `screen_line` (screen px), centered on the point
/// `anchor_px` along it, each glyph rotated to the local tangent. Pushes the
/// glyph sprites to `out` and one collision box per glyph to `boxes` (the
/// axis-aligned box of the rotated glyph cell, advance × em, plus
/// [`LABEL_PADDING_PX`] × `scale`).
///
/// Returns `false` with nothing pushed when the text does not fit on the line
/// around the anchor, when two consecutive glyphs turn by more than
/// [`MAX_GLYPH_TURN_DEG`], or when a line point is not finite (not on
/// screen). Checking the screen bounds is left to the placer, which knows the
/// screen.
///
/// Text always reads left to right: `*flipped` (kept per label across
/// frames) says the text runs against the line, and changes only when the
/// mean direction passes 90° ± [`UPRIGHT_HYSTERESIS_DEG`] from screen right.
#[allow(clippy::too_many_arguments)]
pub fn layout_line(
    atlas: &GlyphAtlas,
    paint: &TextPaint,
    text: &str,
    screen_line: &[[f32; 2]],
    anchor_px: f32,
    scale: f32,
    flipped: &mut bool,
    out: &mut Vec<Sprite>,
    boxes: &mut Vec<[f32; 4]>,
) -> bool {
    if screen_line.len() < 2
        || !anchor_px.is_finite()
        || screen_line
            .iter()
            .any(|p| !p[0].is_finite() || !p[1].is_finite())
    {
        return false;
    }
    let total: f32 = screen_line.windows(2).map(|w| seg_len(w[0], w[1])).sum();
    let width = run(atlas, paint, text, scale, |_| {});
    let (s0, s1) = (anchor_px - width / 2.0, anchor_px + width / 2.0);
    if width <= 0.0 || !width.is_finite() || !total.is_finite() || s0 < 0.0 || s1 > total {
        return false;
    }

    let mut walk = Walker {
        line: screen_line,
        i: 0,
        start: 0.0,
    };
    let (a, b) = (walk.at(s0), walk.at(s1));
    let dir_deg = libm::fabsf(libm::atan2f(b[1] - a[1], b[0] - a[0])) * 180.0 / PI;
    let flip = if *flipped {
        dir_deg > 90.0 - UPRIGHT_HYSTERESIS_DEG
    } else {
        dir_deg > 90.0 + UPRIGHT_HYSTERESIS_DEG
    };

    let (out_len, boxes_len) = (out.len(), boxes.len());
    let k = em_scale(paint, scale);
    let em = paint.size_px * scale;
    let baseline = cap_height(atlas, paint, scale) / 2.0;
    let max_turn = MAX_GLYPH_TURN_DEG * PI / 180.0;
    let pad = LABEL_PADDING_PX * scale;
    let mut prev_angle: Option<f32> = None;
    let mut ok = true;
    run(atlas, paint, text, scale, |g| {
        if !ok {
            return;
        }
        let c = g.pen + g.advance / 2.0;
        let d = if flip { s1 - c } else { s0 + c };
        // Tangent: the chord across the glyph's advance.
        let half = (g.advance / 2.0).max(0.5);
        let (pa, pb) = (walk.at((d - half).max(0.0)), walk.at((d + half).min(total)));
        let mut angle = libm::atan2f(pb[1] - pa[1], pb[0] - pa[0]);
        if flip {
            angle = wrap(angle + PI);
        }
        if prev_angle.is_some_and(|p| libm::fabsf(wrap(angle - p)) > max_turn) {
            ok = false;
            return;
        }
        prev_angle = Some(angle);
        let p = walk.at(d);
        let (sin, cos) = (libm::sinf(angle), libm::cosf(angle));
        if g.rect.w > 0 && g.rect.h > 0 {
            let o = glyph_offset(g, k);
            let (ox, oy) = (o[0] - g.advance / 2.0, o[1] + baseline);
            let center = [p[0] + ox * cos - oy * sin, p[1] + ox * sin + oy * cos];
            out.push(text_sprite(g, k, center, angle, paint, scale));
        }
        let (hw, hh) = (g.advance / 2.0, em / 2.0);
        let ex = libm::fabsf(cos) * hw + libm::fabsf(sin) * hh + pad;
        let ey = libm::fabsf(sin) * hw + libm::fabsf(cos) * hh + pad;
        boxes.push([p[0] - ex, p[1] - ey, p[0] + ex, p[1] + ey]);
    });
    if !ok {
        out.truncate(out_len);
        boxes.truncate(boxes_len);
        return false;
    }
    *flipped = flip;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atlas::{AtlasParts, FontWeight, GLYPH_EM_PX, GlyphInfo, IconKind, write_atlas};
    use crate::labels::PoiClass;
    use alloc::vec;
    use core::f32::consts::PI;

    const FALLBACK: Rect = Rect {
        x: 200,
        y: 0,
        w: 2,
        h: 3,
    };

    /// A small real atlas: each char of `chars` in both weights with its own
    /// rect, advance 10 ('0': 12), plus the given kerning and every icon.
    fn atlas(chars: &str, kerning: &[(char, char, f32)]) -> GlyphAtlas {
        let mut cs: Vec<char> = chars.chars().collect();
        cs.sort_unstable();
        cs.dedup();
        let mut glyphs = Vec::new();
        for w in [FontWeight::SemiBold, FontWeight::Bold] {
            for (i, &c) in cs.iter().enumerate() {
                glyphs.push((
                    w,
                    c,
                    GlyphInfo {
                        rect: Rect {
                            x: i as u16,
                            y: 0,
                            w: 1,
                            h: 1,
                        },
                        left: 0,
                        top: if c == 'H' { 26 } else { 20 },
                        advance: if c == '0' { 12.0 } else { 10.0 },
                    },
                ));
            }
        }
        let mut kern: Vec<(FontWeight, char, char, f32)> = Vec::new();
        for w in [FontWeight::SemiBold, FontWeight::Bold] {
            for &(l, r, a) in kerning {
                kern.push((w, l, r, a));
            }
        }
        let icons = [
            (IconKind::Fallback, FALLBACK),
            (
                IconKind::Disc,
                Rect {
                    x: 210,
                    y: 0,
                    w: 44,
                    h: 44,
                },
            ),
        ];
        let bytes = write_atlas(&AtlasParts {
            width: 256,
            height: 48,
            pixels: vec![0; 256 * 48],
            glyphs,
            kerning: kern,
            icons: icons.to_vec(),
        });
        GlyphAtlas::parse(&bytes).unwrap()
    }

    fn k(paint: &TextPaint, scale: f32) -> f32 {
        paint.size_px * scale / f32::from(GLYPH_EM_PX)
    }

    #[test]
    fn shape_uses_advances_and_kerning() {
        let a = atlas("AVH0", &[('A', 'V', -2.0)]);
        let paint = LabelPalette::day().street;
        let mut s = Shaped::default();
        shape(&a, &paint, "AV", 1.0, &mut s);
        assert_eq!(s.glyphs.len(), 2);
        assert!(
            (s.width - 18.0 * k(&paint, 1.0)).abs() < 1e-4,
            "{}",
            s.width
        );
        // Second glyph's pen includes the kerning.
        assert!((s.glyphs[1].1 - 8.0 * k(&paint, 1.0)).abs() < 1e-4);
        // Cap height: top of 'H' minus the SDF spread.
        assert!((s.cap_height - 20.0 * k(&paint, 1.0)).abs() < 1e-4);
        // Scale multiplies everything.
        shape(&a, &paint, "AV", 2.0, &mut s);
        assert!((s.width - 18.0 * k(&paint, 2.0)).abs() < 1e-4);
    }

    #[test]
    fn uppercase_and_spacing() {
        // Only capitals: a lowercase char would come out as the fallback box.
        let a = atlas("LESAIN H0", &[]);
        let paint = LabelPalette::day().neighbourhood;
        let mut s = Shaped::default();
        shape(&a, &paint, "les salins", 1.0, &mut s);
        assert_eq!(s.glyphs.len(), 10);
        assert!(s.glyphs.iter().all(|g| g.0 != FALLBACK));
        let want = 10.0 * 10.0 * k(&paint, 1.0) + 9.0 * 0.14 * paint.size_px;
        assert!((s.width - want).abs() < 1e-3, "{} vs {want}", s.width);
    }

    #[test]
    fn missing_glyph_uses_fallback_box() {
        let a = atlas("AH0", &[]);
        let palette = LabelPalette::day();
        let paint = palette.house_number;
        let mut s = Shaped::default();
        shape(&a, &paint, "中", 1.0, &mut s);
        assert_eq!(s.glyphs.len(), 1);
        assert_eq!(s.glyphs[0].0, FALLBACK);
        assert!((s.width - 12.0 * k(&paint, 1.0)).abs() < 1e-4);

        let mut out = Vec::new();
        layout_point(
            &a,
            &palette,
            &LabelKind::HouseNumber,
            "中",
            None,
            [100.0, 100.0],
            1.0,
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].uv, FALLBACK);
        // Control characters are dropped, not drawn.
        shape(&a, &paint, "A\u{0}\u{7}A", 1.0, &mut s);
        assert_eq!(s.glyphs.len(), 2);
    }

    #[test]
    fn point_text_is_centered() {
        let a = GlyphAtlas::test_monospace(10.0);
        let palette = LabelPalette::day();
        let mut out = Vec::new();
        let b = layout_point(
            &a,
            &palette,
            &LabelKind::City,
            "Clermont",
            None,
            [300.0, 200.0],
            2.0,
            &mut out,
        );
        assert_eq!(out.len(), 8);
        assert!(((b[0] + b[2]) / 2.0 - 300.0).abs() < 1e-3);
        assert!(((b[1] + b[3]) / 2.0 - 200.0).abs() < 1e-3);
        let w = 80.0 * k(&palette.city, 2.0);
        assert!((b[2] - b[0] - w - 2.0 * 2.0 * crate::labels::LABEL_PADDING_PX).abs() < 1e-3);
        assert!(out.windows(2).all(|p| p[0].center[0] < p[1].center[0]));
        assert!(
            out.iter()
                .all(|s| s.fill == palette.city.color && s.opacity == 1.0)
        );
    }

    #[test]
    fn poi_layout_order() {
        let a = GlyphAtlas::test_monospace(10.0);
        let p = LabelPalette::day();
        let at = [300.0, 400.0];
        let mut out = Vec::new();
        let kind = LabelKind::Poi(PoiClass::Fuel);
        let b = layout_point(&a, &p, &kind, "Total", Some("1,79 €"), at, 2.0, &mut out);
        assert_eq!(out.len(), 2 + 3 + 6 + 5);
        assert_eq!(out[0].fill, p.icon_fill[4]);
        assert_eq!(out[0].halo, p.poi.halo);
        assert!(
            (out[0].halo_px - 4.0).abs() < 1e-4,
            "2 px border at scale 2"
        );
        assert_eq!(out[0].center, at);
        assert_eq!(out[1].fill, p.icon_symbol);
        assert_eq!(out[1].center, at);
        for s in &out[2..5] {
            assert_eq!((s.fill, s.halo), (p.price_fill, p.price_border));
            assert!((s.center[1] - at[1]).abs() < 1e-3);
        }
        for s in &out[5..11] {
            assert_eq!(s.fill, p.price_text.color);
        }
        for s in &out[11..] {
            assert_eq!(s.fill, p.poi.color);
        }
        // Left to right: pill pieces, pill text, then the name.
        let ltr = |s: &[Sprite]| s.windows(2).all(|w| w[0].center[0] < w[1].center[0]);
        assert!(ltr(&out[2..5]) && ltr(&out[5..11]) && ltr(&out[11..]));
        assert!(out[2].center[0] > at[0]);
        // (The test atlas's 1 px rects say nothing about the pill's size.)
        assert!(out[11].center[0] > out[4].center[0] && out[11].center[0] > out[10].center[0]);
        assert!(b[0] < at[0] && b[2] > out[15].center[0]);

        out.clear();
        layout_point(&a, &p, &kind, "Total", None, at, 2.0, &mut out);
        assert_eq!(out.len(), 2 + 5);
        assert!(out[2..].iter().all(|s| s.fill == p.poi.color));

        // `Other` has no symbol; an unnamed station is icon only.
        out.clear();
        layout_point(
            &a,
            &p,
            &LabelKind::Poi(PoiClass::Other),
            "X",
            None,
            at,
            1.0,
            &mut out,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].fill, p.icon_fill[6]);
        out.clear();
        layout_point(&a, &p, &kind, "", None, at, 1.0, &mut out);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn icon_and_pill_sizes() {
        // Real icon rects: 32 px of content plus 6 px of SDF padding a side.
        let a = atlas("0H", &[]);
        let p = LabelPalette::day();
        let mut out = Vec::new();
        let kind = LabelKind::Poi(PoiClass::Fuel);
        layout_point(&a, &p, &kind, "", Some("00"), [100.0, 100.0], 2.0, &mut out);
        let visible = |s: &Sprite| s.size[0] * 32.0 / 44.0;
        assert!(
            (visible(&out[0]) - 40.0).abs() < 1e-3,
            "20 px disc at scale 2"
        );
        let (l, m, r) = (out[1], out[2], out[3]);
        // Fill height 16 px plus the 1 px border halo: 18 px high.
        assert!((l.size[1] * 32.0 / 44.0 - 32.0).abs() < 1e-3);
        assert!((l.halo_px - 2.0).abs() < 1e-4);
        assert_eq!(
            (l.uv.x, l.uv.w, m.uv.x, m.uv.w, r.uv.x, r.uv.w),
            (210, 22, 232, 1, 232, 22)
        );
        // The pieces abut; the fill is the text plus 6 px a side.
        assert!((l.center[0] + l.size[0] / 2.0 - (m.center[0] - m.size[0] / 2.0)).abs() < 1e-3);
        assert!((m.center[0] + m.size[0] / 2.0 - (r.center[0] - r.size[0] / 2.0)).abs() < 1e-3);
        let pad = 6.0 * 2.0 * 16.0 / 32.0;
        let fill = (r.center[0] + r.size[0] / 2.0 - pad) - (l.center[0] - l.size[0] / 2.0 + pad);
        let tw = 24.0 * p.price_text.size_px * 2.0 / 32.0;
        assert!((fill - (tw + 24.0)).abs() < 1e-3, "{fill}");
        // Outer left edge 4 px after the icon's border.
        let left_edge = l.center[0] - l.size[0] / 2.0 + pad - 2.0;
        assert!(
            (left_edge - (100.0 + 24.0 + 8.0)).abs() < 1e-3,
            "{left_edge}"
        );
        // A price too short to stretch the pill: no zero-width middle.
        out.clear();
        layout_point(&a, &p, &kind, "", Some(""), [100.0, 100.0], 2.0, &mut out);
        // This atlas has no fuel symbol: the disc, then the two halves.
        assert_eq!(out.len(), 1 + 2);
        assert!(out.iter().all(|s| s.size[0] > 0.0));
    }

    fn tangent_deg(a: f32) -> f32 {
        let mut d = a * 180.0 / PI;
        while d > 180.0 {
            d -= 360.0;
        }
        while d <= -180.0 {
            d += 360.0;
        }
        d
    }

    #[test]
    fn line_label_follows_a_curve() {
        let a = GlyphAtlas::test_monospace(10.0);
        let paint = LabelPalette::day().street;
        let (cx, cy, r) = (500.0f32, 600.0f32, 300.0f32);
        // Upper quarter of the circle, left to right (y down).
        let line: Vec<[f32; 2]> = (0..=90)
            .map(|i| {
                let t = -0.75 * PI + 0.5 * PI * i as f32 / 90.0;
                [cx + r * libm::cosf(t), cy + r * libm::sinf(t)]
            })
            .collect();
        let len = 0.5 * PI * r;
        let (mut out, mut boxes, mut flipped) = (Vec::new(), Vec::new(), false);
        let text = "Avenue de la Republique";
        assert!(layout_line(
            &a,
            &paint,
            text,
            &line,
            len / 2.0,
            2.75,
            &mut flipped,
            &mut out,
            &mut boxes
        ));
        assert!(!flipped);
        assert_eq!(out.len(), 23);
        assert_eq!(boxes.len(), 23);
        for s in &out {
            let t = libm::atan2f(s.center[1] - cy, s.center[0] - cx);
            let tangent = libm::atan2f(libm::cosf(t), -libm::sinf(t));
            let diff = tangent_deg(s.rotation_rad - tangent);
            assert!(diff.abs() < 5.0, "glyph off the tangent by {diff}°");
            let dist = libm::hypotf(s.center[0] - cx, s.center[1] - cy);
            assert!((dist - r).abs() < 6.0, "glyph {} px off the line", dist - r);
        }
        assert!(out.windows(2).all(|w| w[0].center[0] < w[1].center[0]));
        for (s, b) in out.iter().zip(&boxes) {
            assert!(b[0] < s.center[0] && s.center[0] < b[2]);
            assert!(b[1] < s.center[1] && s.center[1] < b[3]);
        }
    }

    #[test]
    fn sharp_bend_hides_line_label() {
        let a = GlyphAtlas::test_monospace(10.0);
        let paint = LabelPalette::day().street;
        // Out along y = 300, 180° back 10 px lower.
        let line = [
            [100.0, 300.0],
            [500.0, 300.0],
            [500.0, 310.0],
            [100.0, 310.0],
        ];
        let (mut out, mut boxes, mut flipped) = (Vec::new(), Vec::new(), false);
        assert!(!layout_line(
            &a,
            &paint,
            "Rue Blatin",
            &line,
            405.0,
            1.0,
            &mut flipped,
            &mut out,
            &mut boxes
        ));
        assert!(out.is_empty() && boxes.is_empty());
        // Both arms alone are fine.
        assert!(layout_line(
            &a,
            &paint,
            "Rue Blatin",
            &line,
            200.0,
            1.0,
            &mut flipped,
            &mut out,
            &mut boxes
        ));
    }

    #[test]
    fn too_short_line_hides_label() {
        let a = GlyphAtlas::test_monospace(10.0);
        let paint = LabelPalette::day().street;
        let line = [[100.0, 300.0], [130.0, 300.0]];
        let (mut out, mut boxes, mut flipped) = (Vec::new(), Vec::new(), false);
        // 10 glyphs × 10 × 12.5 / 32 ≈ 39 px on a 30 px line.
        assert!(!layout_line(
            &a,
            &paint,
            "Rue Blatin",
            &line,
            15.0,
            1.0,
            &mut flipped,
            &mut out,
            &mut boxes
        ));
        assert!(out.is_empty() && boxes.is_empty());
        // Long enough, but the anchor too close to the end to center on it.
        let line = [[100.0, 300.0], [200.0, 300.0]];
        assert!(!layout_line(
            &a,
            &paint,
            "Rue Blatin",
            &line,
            90.0,
            1.0,
            &mut flipped,
            &mut out,
            &mut boxes
        ));
        // A point off the screen projection (NaN) hides the label.
        let line = [[100.0, 300.0], [f32::NAN, 300.0], [500.0, 300.0]];
        assert!(!layout_line(
            &a,
            &paint,
            "Rue",
            &line,
            100.0,
            1.0,
            &mut flipped,
            &mut out,
            &mut boxes
        ));
        assert!(out.is_empty() && boxes.is_empty());
    }

    #[test]
    fn text_never_upside_down() {
        let a = GlyphAtlas::test_monospace(10.0);
        let paint = LabelPalette::day().street;
        let ltr = [[100.0, 500.0], [900.0, 500.0]];
        let rtl = [[900.0, 500.0], [100.0, 500.0]];
        let run = |line: &[[f32; 2]]| {
            let (mut out, mut boxes, mut flipped) = (Vec::new(), Vec::new(), false);
            assert!(layout_line(
                &a,
                &paint,
                "Rue Blatin",
                line,
                400.0,
                2.0,
                &mut flipped,
                &mut out,
                &mut boxes
            ));
            (out, flipped)
        };
        let (fwd, f1) = run(&ltr);
        let (back, f2) = run(&rtl);
        assert!(!f1 && f2);
        for s in fwd.iter().chain(&back) {
            assert!(tangent_deg(s.rotation_rad).abs() <= 90.0);
        }
        // Text order still runs left to right on screen: on the reversed
        // line the glyphs walk the line from its end back.
        assert!(back.windows(2).all(|w| w[0].center[0] < w[1].center[0]));
        for (f, b) in fwd.iter().zip(&back) {
            assert!((f.center[0] - b.center[0]).abs() < 1e-2);
            assert!((f.center[1] - b.center[1]).abs() < 1e-2);
        }
    }

    #[test]
    fn upright_flip_has_hysteresis() {
        let a = GlyphAtlas::test_monospace(10.0);
        let paint = LabelPalette::day().street;
        let line_at = |deg: f32| {
            let t = deg * PI / 180.0;
            let start = [500.0, 200.0];
            [
                start,
                [
                    start[0] + 400.0 * libm::cosf(t),
                    start[1] + 400.0 * libm::sinf(t),
                ],
            ]
        };
        let mut flipped = false;
        let go = |deg: f32, flipped: &mut bool| {
            let (mut out, mut boxes) = (Vec::new(), Vec::new());
            assert!(layout_line(
                &a,
                &paint,
                "Rue",
                &line_at(deg),
                200.0,
                1.0,
                flipped,
                &mut out,
                &mut boxes
            ));
            out[0].rotation_rad
        };
        go(95.0, &mut flipped);
        assert!(!flipped, "95° stays unflipped");
        let r = go(101.0, &mut flipped);
        assert!(flipped, "101° flips");
        assert!((tangent_deg(r) - (101.0 - 180.0)).abs() < 0.5);
        go(95.0, &mut flipped);
        assert!(flipped, "back at 95° stays flipped");
        go(79.0, &mut flipped);
        assert!(!flipped, "below 80° unflips");
        // The other side of vertical behaves the same.
        go(-95.0, &mut flipped);
        assert!(!flipped);
        go(-101.0, &mut flipped);
        assert!(flipped);
    }

    #[test]
    fn tag_is_a_pill_around_its_text() {
        let a = atlas("8 minH0", &[]);
        let paint = TextPaint {
            size_px: 15.0,
            ..LabelPalette::day().price_text
        };
        let (fill, ink) = (Rgba([1, 2, 3, 255]), Rgba([4, 5, 6, 255]));
        let center = [200.0, 100.0];
        let mut out = Vec::new();
        let b = layout_tag(&a, &paint, "8 min", center, 2.0, fill, ink, &mut out);
        assert!(((b[0] + b[2]) / 2.0 - center[0]).abs() < 1e-3);
        assert!(((b[1] + b[3]) / 2.0 - center[1]).abs() < 1e-3);
        let tw = 50.0 * k(&paint, 2.0);
        assert!((b[2] - b[0] - (tw + 2.0 * 7.5 * 2.0)).abs() < 1e-3);
        assert!((b[3] - b[1] - 24.0 * 2.0).abs() < 1e-3);
        // Three pill pieces underneath, then the five glyphs.
        assert_eq!(out.len(), 3 + 5);
        assert!(out[..3].iter().all(|s| s.fill == fill && s.halo_px == 0.0));
        assert!(out[3..].iter().all(|s| s.fill == ink && s.halo == fill));
        for s in &out[3..] {
            assert!(b[0] <= s.center[0] - s.size[0] / 2.0);
            assert!(b[1] <= s.center[1] - s.size[1] / 2.0);
            assert!(b[2] >= s.center[0] + s.size[0] / 2.0);
            assert!(b[3] >= s.center[1] + s.size[1] / 2.0);
        }
    }

    #[test]
    fn sprite_debug_hides_positions() {
        let a = GlyphAtlas::test_monospace(10.0);
        let mut out = Vec::new();
        layout_point(
            &a,
            &LabelPalette::day(),
            &LabelKind::City,
            "A",
            None,
            [123.25, 456.5],
            1.0,
            &mut out,
        );
        let s = alloc::format!("{:?}", out[0]);
        assert!(!s.contains("123") && !s.contains("456"), "{s}");
    }
}
