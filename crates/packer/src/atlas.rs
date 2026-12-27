// SPDX-License-Identifier: GPL-3.0-or-later
//! Builds the glyph atlas section: Figtree SemiBold and Bold glyphs as signed
//! distance fields, with advances and kerning, plus the POI icon sprites.
//!
//! Glyph boxes are measured at [`GLYPH_EM_PX`] and padded by
//! [`SDF_SPREAD_PX`] on every side. Icon rects hold the icon (32 px, the
//! fallback box 20 × 26 px) plus the same padding on every side.

use std::collections::BTreeSet;

use brumie_core::atlas::{
    AtlasParts, FontWeight, GLYPH_EM_PX, GlyphAtlas, GlyphInfo, IconKind, MAX_ATLAS_SIDE,
    MAX_GLYPHS, MAX_KERN_PAIRS, Rect, SDF_SPREAD_PX, write_atlas,
};
use brumie_core::geo::{LonLat, TileId, project, tile_containing};
use brumie_core::mvt::{self, Value};
use brumie_core::pmtiles::PmTiles;
use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder, Tag};
use rustybuzz::{Face, Feature, UnicodeBuffer, Variation};
use svgtypes::{SimplePathSegment, SimplifyingPathParser};

use crate::sdf::{self, Contour, Flattener};

/// Figtree variable font (SIL OFL 1.1, `android/licenses/Figtree-OFL.txt`).
const FIGTREE: &[u8] = include_bytes!("../../../android/app/src/main/res/font/figtree.ttf");

/// Maki 8.2.0 icons (CC0-1.0, `icons/LICENSE.md`).
const ICON_SVGS: [(IconKind, &str); 6] = [
    (IconKind::Pharmacy, include_str!("../icons/pharmacy.svg")),
    (IconKind::Grocery, include_str!("../icons/grocery.svg")),
    (IconKind::Bakery, include_str!("../icons/bakery.svg")),
    (
        IconKind::Restaurant,
        include_str!("../icons/restaurant.svg"),
    ),
    (IconKind::Fuel, include_str!("../icons/fuel.svg")),
    (IconKind::Parking, include_str!("../icons/parking.svg")),
];

const WEIGHTS: [(FontWeight, f32); 2] = [(FontWeight::SemiBold, 600.0), (FontWeight::Bold, 700.0)];

/// Always in the atlas besides printable ASCII: price, separators, quotes
/// and the French letters (their uppercase is added too).
const FIXED_EXTRA: &str = "€·’«»àâæçéèêëîïôœùûüÿ";

/// Bézier flattening tolerance, pixels at [`GLYPH_EM_PX`].
const FLATTEN_TOLERANCE_PX: f32 = 0.05;
/// Kerning pairs smaller than this fraction of the em are dropped.
const MIN_KERN_EM: f32 = 0.01;
/// Icon size (square), pixels.
const ICON_PX: f32 = 32.0;
const FALLBACK_W: usize = 20;
const FALLBACK_H: usize = 26;
const FALLBACK_STROKE: f32 = 3.0;

const PACK_WIDTH: u16 = 1024;
const HEIGHT_STEP: u16 = 64;
/// Empty pixels between packed boxes, so linear filtering never reads a
/// neighbour.
const GAP: u16 = 1;

/// Layer and tag pairs whose values are drawn as labels.
const LABEL_TAGS: [(&str, &str); 5] = [
    ("transportation_name", "name"),
    ("transportation_name", "ref"),
    ("place", "name"),
    ("poi", "name"),
    ("housenumber", "housenumber"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasStats {
    pub glyphs: usize,
    pub kern_pairs: usize,
    /// Requested characters Figtree has no glyph for, sorted.
    pub missing: Vec<char>,
    pub width: u16,
    pub height: u16,
}

/// Every character of label text in the pack's tiles, plus each one's
/// uppercase. Tiles that fail to decode are skipped.
pub fn label_chars(tiles: &PmTiles) -> BTreeSet<char> {
    let h = tiles.header();
    let (min, max) = h.bounds;
    let nw = project(LonLat {
        lon: min.lon,
        lat: max.lat,
    });
    let se = project(LonLat {
        lon: max.lon,
        lat: min.lat,
    });
    let mut chars = BTreeSet::new();
    for z in h.min_zoom..=h.max_zoom.min(31) {
        let a = tile_containing(nw, z);
        let b = tile_containing(se, z);
        for x in a.x..=b.x {
            for y in a.y..=b.y {
                let Ok(Some(bytes)) = tiles.tile(TileId { z, x, y }) else {
                    continue;
                };
                let Ok(tile) = mvt::decode(&bytes) else {
                    continue;
                };
                for layer in &tile.layers {
                    for f in &layer.features {
                        for (l, key) in LABEL_TAGS {
                            if layer.name != l {
                                continue;
                            }
                            if let Some(Value::String(s)) = layer.tag(f, key) {
                                for c in s.chars() {
                                    chars.insert(c);
                                    chars.extend(c.to_uppercase());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    chars
}

/// The fixed glyph set every atlas holds.
fn fixed_chars() -> BTreeSet<char> {
    let mut set: BTreeSet<char> = (' '..='~').collect();
    for c in FIXED_EXTRA.chars() {
        set.insert(c);
        set.extend(c.to_uppercase());
    }
    set
}

fn face(weight: f32) -> Result<Face<'static>, String> {
    let mut face = Face::from_slice(FIGTREE, 0).ok_or("cannot parse the Figtree font")?;
    face.set_variations(&[Variation {
        tag: Tag::from_bytes(b"wght"),
        value: weight,
    }]);
    Ok(face)
}

/// Shaping features turned off so only kerning changes a pair.
fn shaping_features() -> Vec<Feature> {
    ["liga", "clig", "dlig", "calt"]
        .iter()
        .map(|t| Feature::new(Tag::from_bytes(t.as_bytes().try_into().unwrap()), 0, ..))
        .collect()
}

/// Shapes `text` and returns (glyph count, total advance in font units).
fn shape(
    face: &Face,
    features: &[Feature],
    buf: &mut Option<UnicodeBuffer>,
    text: &str,
) -> (usize, i32) {
    let mut b = buf.take().unwrap_or_default();
    b.push_str(text);
    let out = rustybuzz::shape(face, features, b);
    let n = out.len();
    let adv = out.glyph_positions().iter().map(|p| p.x_advance).sum();
    *buf = Some(out.clear());
    (n, adv)
}

/// A glyph's distance field, `width × height` bytes, and its box origin from
/// the pen (x right) and the baseline (y up), in pixels.
pub(crate) struct GlyphBitmap {
    pub width: usize,
    pub height: usize,
    pub left: i32,
    pub top: i32,
    pub pixels: Vec<u8>,
}

/// Collects a glyph outline scaled to pixels at [`GLYPH_EM_PX`], y up.
struct Outline {
    scale: f32,
    flat: Flattener,
}

impl Outline {
    fn p(&self, x: f32, y: f32) -> [f32; 2] {
        [x * self.scale, y * self.scale]
    }
}

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.flat.move_to(p);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.flat.line_to(p);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (c, p) = (self.p(x1, y1), self.p(x, y));
        self.flat.quad_to(c, p);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (c1, c2, p) = (self.p(x1, y1), self.p(x2, y2), self.p(x, y));
        self.flat.cubic_to(c1, c2, p);
    }
    fn close(&mut self) {
        self.flat.close();
    }
}

/// Rasterizes glyph `gid` of `face`. A glyph without an outline (a space)
/// gives an empty bitmap.
fn glyph_bitmap(face: &Face, gid: GlyphId) -> GlyphBitmap {
    let mut o = Outline {
        scale: f32::from(GLYPH_EM_PX) / face.units_per_em() as f32,
        flat: Flattener::new(FLATTEN_TOLERANCE_PX),
    };
    let _ = face.outline_glyph(gid, &mut o);
    let contours = o.flat.finish();
    let pts = || contours.iter().flatten();
    if pts().next().is_none() {
        return GlyphBitmap {
            width: 0,
            height: 0,
            left: 0,
            top: 0,
            pixels: Vec::new(),
        };
    }
    let fold = |init: f32, f: fn(f32, f32) -> f32, i: usize| pts().fold(init, |a, p| f(a, p[i]));
    let spread = i32::from(SDF_SPREAD_PX);
    let left = fold(f32::INFINITY, f32::min, 0).floor() as i32 - spread;
    let right = fold(f32::NEG_INFINITY, f32::max, 0).ceil() as i32 + spread;
    let bottom = fold(f32::INFINITY, f32::min, 1).floor() as i32 - spread;
    let top = fold(f32::NEG_INFINITY, f32::max, 1).ceil() as i32 + spread;
    // To pixel coordinates: origin at the box's top-left corner, y down.
    let px: Vec<Contour> = contours
        .iter()
        .map(|c| {
            c.iter()
                .map(|p| [p[0] - left as f32, top as f32 - p[1]])
                .collect()
        })
        .collect();
    let (width, height) = ((right - left) as usize, (top - bottom) as usize);
    GlyphBitmap {
        width,
        height,
        left,
        top,
        pixels: sdf::render(&px, width, height),
    }
}

/// The distance field of `c` in `weight`, or `None` when Figtree lacks it.
#[cfg(test)]
pub(crate) fn render_glyph(weight: FontWeight, c: char) -> Option<GlyphBitmap> {
    let w = WEIGHTS.iter().find(|(fw, _)| *fw == weight)?.1;
    let face = face(w).ok()?;
    Some(glyph_bitmap(&face, face.glyph_index(c)?))
}

/// Decodes the numeric character references (`&#xA;`, `&#9;`) an SVG
/// attribute may hold.
fn decode_entities(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail.find(';').ok_or("unterminated entity in SVG")?;
        let ent = &tail[1..end];
        let cp = if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
            u32::from_str_radix(hex, 16).ok()
        } else if let Some(dec) = ent.strip_prefix('#') {
            dec.parse().ok()
        } else {
            None
        };
        out.push(
            cp.and_then(char::from_u32)
                .ok_or("unsupported entity in SVG")?,
        );
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Value of attribute `name` in an element's text (the attribute must
/// follow whitespace).
fn attr<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    let pat = format!("{name}=\"");
    let mut from = 0;
    while let Some(i) = element[from..].find(&pat) {
        let at = from + i;
        if element[..at].ends_with(char::is_whitespace) {
            let v = &element[at + pat.len()..];
            return v.find('"').map(|e| &v[..e]);
        }
        from = at + pat.len();
    }
    None
}

/// Every `d` attribute of the `<path>` elements and the `viewBox` of an SVG
/// file.
fn svg_paths(svg: &str) -> Result<([f32; 4], Vec<String>), String> {
    let root = svg.find("<svg").ok_or("no <svg> element")?;
    let root_el = &svg[root..root + svg[root..].find('>').ok_or("bad <svg> element")?];
    let vb: Vec<f32> = attr(root_el, "viewBox")
        .ok_or("no viewBox")?
        .split([' ', ','])
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<f32>().map_err(|_| "bad viewBox".to_string()))
        .collect::<Result<_, _>>()?;
    let vb: [f32; 4] = vb.try_into().map_err(|_| "bad viewBox")?;
    if vb[2] <= 0.0 || vb[3] <= 0.0 {
        return Err("bad viewBox".into());
    }
    let mut paths = Vec::new();
    let mut rest = svg;
    while let Some(i) = rest.find("<path") {
        let el = &rest[i..];
        let end = el.find('>').ok_or("bad <path> element")?;
        if let Some(d) = attr(&el[..end], "d") {
            paths.push(decode_entities(d)?);
        }
        rest = &el[end..];
    }
    Ok((vb, paths))
}

/// Side of the padded box an icon of `content` pixels is drawn in.
fn padded(content: usize) -> usize {
    content + 2 * usize::from(SDF_SPREAD_PX)
}

/// Rasterizes a Maki SVG, its viewBox fitted and centered in a 32 px square.
fn svg_icon(svg: &str) -> Result<(usize, usize, Vec<u8>), String> {
    let (vb, paths) = svg_paths(svg)?;
    if paths.is_empty() {
        return Err("SVG has no path".into());
    }
    let scale = ICON_PX / vb[2].max(vb[3]);
    let pad = f32::from(SDF_SPREAD_PX);
    let ox = pad + (ICON_PX - vb[2] * scale) / 2.0;
    let oy = pad + (ICON_PX - vb[3] * scale) / 2.0;
    let tf = |x: f64, y: f64| {
        [
            ox + (x as f32 - vb[0]) * scale,
            oy + (y as f32 - vb[1]) * scale,
        ]
    };
    let mut flat = Flattener::new(FLATTEN_TOLERANCE_PX);
    for d in &paths {
        for seg in SimplifyingPathParser::from(d.as_str()) {
            match seg.map_err(|e| format!("bad SVG path: {e}"))? {
                SimplePathSegment::MoveTo { x, y } => flat.move_to(tf(x, y)),
                SimplePathSegment::LineTo { x, y } => flat.line_to(tf(x, y)),
                SimplePathSegment::Quadratic { x1, y1, x, y } => flat.quad_to(tf(x1, y1), tf(x, y)),
                SimplePathSegment::CurveTo {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                } => flat.cubic_to(tf(x1, y1), tf(x2, y2), tf(x, y)),
                SimplePathSegment::ClosePath => flat.close(),
            }
        }
        flat.close();
    }
    let side = padded(ICON_PX as usize);
    Ok((side, side, sdf::render(&flat.finish(), side, side)))
}

/// A filled disc of diameter 32 px.
fn disc_icon() -> (usize, usize, Vec<u8>) {
    let side = padded(ICON_PX as usize);
    let c = side as f32 / 2.0;
    let r = ICON_PX / 2.0;
    let mut px = Vec::with_capacity(side * side);
    for j in 0..side {
        for i in 0..side {
            let d = (i as f32 + 0.5 - c).hypot(j as f32 + 0.5 - c);
            px.push(sdf::encode(r - d));
        }
    }
    (side, side, px)
}

/// The box drawn for a character the atlas lacks: a 20 × 26 px rectangle
/// outline, 3 px thick.
fn fallback_icon() -> (usize, usize, Vec<u8>) {
    let (w, h) = (padded(FALLBACK_W), padded(FALLBACK_H));
    let p = f32::from(SDF_SPREAD_PX);
    let (x0, y0) = (p, p);
    let (x1, y1) = (p + FALLBACK_W as f32, p + FALLBACK_H as f32);
    let s = FALLBACK_STROKE;
    let outer = vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
    // Opposite direction: a hole under the nonzero rule.
    let inner = vec![
        [x0 + s, y0 + s],
        [x0 + s, y1 - s],
        [x1 - s, y1 - s],
        [x1 - s, y0 + s],
    ];
    (w, h, sdf::render(&[outer, inner], w, h))
}

#[derive(Clone, Copy)]
enum Key {
    Glyph(FontWeight, char),
    Icon(IconKind),
}

impl Key {
    /// Glyphs by weight and codepoint, then icons by kind.
    fn rank(self) -> (u8, u8, u32) {
        match self {
            Key::Glyph(w, c) => (0, w as u8, c as u32),
            Key::Icon(k) => (1, k as u8, 0),
        }
    }
}

struct Item {
    key: Key,
    w: u16,
    h: u16,
    pixels: Vec<u8>,
}

/// Shelf-packs `items` (tallest first) into rows of `width` pixels and
/// returns each item's position and the total height.
fn shelf_pack(items: &[&Item], width: u16) -> (Vec<(u16, u16)>, u32) {
    let (mut x, mut y, mut row_h) = (0u32, 0u32, 0u32);
    let mut pos = Vec::with_capacity(items.len());
    for it in items {
        let (w, h) = (u32::from(it.w), u32::from(it.h));
        if x > 0 && x + w > u32::from(width) {
            y += row_h + u32::from(GAP);
            x = 0;
            row_h = 0;
        }
        pos.push((x as u16, y.min(u32::from(u16::MAX)) as u16));
        x += w + u32::from(GAP);
        row_h = row_h.max(h);
    }
    (pos, y + row_h)
}

/// Builds the atlas section for `chars` plus the fixed set. Characters
/// Figtree has no glyph for are left out and listed in the stats.
pub fn build_atlas(chars: &BTreeSet<char>) -> Result<(Vec<u8>, AtlasStats), String> {
    let mut all = fixed_chars();
    all.extend(chars.iter().copied());

    let features = shaping_features();
    let mut buf = None;
    let mut items: Vec<Item> = Vec::new();
    let mut glyphs: Vec<(FontWeight, char, GlyphInfo)> = Vec::new();
    let mut kerning: Vec<(FontWeight, char, char, f32)> = Vec::new();
    let mut missing = Vec::new();
    let mut present = Vec::new();

    for (wi, &(weight, wght)) in WEIGHTS.iter().enumerate() {
        let face = face(wght)?;
        let upem = face.units_per_em() as f32;
        let to_px = f32::from(GLYPH_EM_PX) / upem;
        let mut advances = Vec::new();
        if wi == 0 {
            for &c in &all {
                match face.glyph_index(c) {
                    Some(g) if g.0 != 0 => present.push((c, g)),
                    _ => missing.push(c),
                }
            }
        }
        for &(c, gid) in &present {
            let (_, adv) = shape(&face, &features, &mut buf, c.encode_utf8(&mut [0; 4]));
            advances.push(adv);
            let bm = glyph_bitmap(&face, gid);
            let (w, h) = (u8::try_from(bm.width), u8::try_from(bm.height));
            let (left, top) = (i8::try_from(bm.left), i8::try_from(bm.top));
            let (Ok(w), Ok(h), Ok(left), Ok(top)) = (w, h, left, top) else {
                return Err(format!("glyph U+{:04X} is too large", c as u32));
            };
            let advance = adv as f32 * to_px;
            if !(0.0..1023.0).contains(&advance) {
                return Err(format!("glyph U+{:04X} has an odd advance", c as u32));
            }
            glyphs.push((
                weight,
                c,
                GlyphInfo {
                    rect: Rect {
                        x: 0,
                        y: 0,
                        w: w.into(),
                        h: h.into(),
                    },
                    left,
                    top,
                    advance,
                },
            ));
            if w > 0 && h > 0 {
                items.push(Item {
                    key: Key::Glyph(weight, c),
                    w: w.into(),
                    h: h.into(),
                    pixels: bm.pixels,
                });
            }
        }
        let min_kern = (MIN_KERN_EM * upem).ceil() as i32;
        let mut pair = String::with_capacity(8);
        for (i, &(a, _)) in present.iter().enumerate() {
            for (j, &(b, _)) in present.iter().enumerate() {
                pair.clear();
                pair.push(a);
                pair.push(b);
                let (n, adv) = shape(&face, &features, &mut buf, &pair);
                let diff = adv - advances[i] - advances[j];
                if n == 2 && diff.abs() >= min_kern {
                    kerning.push((weight, a, b, diff as f32 * to_px));
                }
            }
        }
    }

    if glyphs.len() > MAX_GLYPHS as usize {
        return Err(format!(
            "{} glyphs, over the cap of {MAX_GLYPHS}",
            glyphs.len()
        ));
    }
    if kerning.len() > MAX_KERN_PAIRS as usize {
        return Err(format!(
            "{} kerning pairs, over the cap of {MAX_KERN_PAIRS}",
            kerning.len()
        ));
    }

    let mut icon_list = vec![
        (IconKind::Fallback, fallback_icon()),
        (IconKind::Disc, disc_icon()),
    ];
    for (kind, svg) in ICON_SVGS {
        let icon = svg_icon(svg).map_err(|e| format!("icon {kind:?}: {e}"))?;
        icon_list.push((kind, icon));
    }
    for (kind, (w, h, pixels)) in icon_list {
        items.push(Item {
            key: Key::Icon(kind),
            w: w as u16,
            h: h as u16,
            pixels,
        });
    }

    // Tallest first, ties in key order, so the layout is deterministic.
    let mut order: Vec<&Item> = items.iter().collect();
    order.sort_by_key(|it| (core::cmp::Reverse(it.h), it.key.rank()));
    let mut packed = None;
    for width in [PACK_WIDTH, MAX_ATLAS_SIDE] {
        let (pos, used) = shelf_pack(&order, width);
        let height = used.div_ceil(u32::from(HEIGHT_STEP)).max(1) * u32::from(HEIGHT_STEP);
        if height <= u32::from(MAX_ATLAS_SIDE) {
            packed = Some((width, height as u16, pos));
            break;
        }
    }
    let (width, height, pos) = packed.ok_or("glyphs and icons do not fit a 2048 × 2048 atlas")?;

    glyphs.sort_by_key(|(w, c, _)| (*w as u8, *c));
    kerning.sort_by_key(|(w, a, b, _)| (*w as u8, *a, *b));

    let mut pixels = vec![0u8; usize::from(width) * usize::from(height)];
    let mut icons = Vec::new();
    for (it, &(x, y)) in order.iter().zip(&pos) {
        for row in 0..usize::from(it.h) {
            let src = &it.pixels[row * usize::from(it.w)..][..usize::from(it.w)];
            let at = (usize::from(y) + row) * usize::from(width) + usize::from(x);
            pixels[at..at + src.len()].copy_from_slice(src);
        }
        let rect = Rect {
            x,
            y,
            w: it.w,
            h: it.h,
        };
        match it.key {
            Key::Glyph(w, c) => {
                let i = glyphs
                    .binary_search_by_key(&(w as u8, c), |(gw, gc, _)| (*gw as u8, *gc))
                    .expect("packed glyph is in the table");
                glyphs[i].2.rect = rect;
            }
            Key::Icon(kind) => icons.push((kind, rect)),
        }
    }

    icons.sort_by_key(|(k, _)| *k as u8);

    let stats = AtlasStats {
        glyphs: glyphs.len(),
        kern_pairs: kerning.len(),
        missing,
        width,
        height,
    };
    let bytes = write_atlas(&AtlasParts {
        width,
        height,
        pixels,
        glyphs,
        kerning,
        icons,
    });
    GlyphAtlas::parse(&bytes).map_err(|e| format!("self-check failed: {e}"))?;
    Ok((bytes, stats))
}
