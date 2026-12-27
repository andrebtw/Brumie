// SPDX-License-Identifier: GPL-3.0-or-later
//! Signed distance fields of filled outlines: Bézier flattening and an exact
//! distance-to-segment field, signed by the nonzero winding rule.
//!
//! Coordinates are pixels, x right and y down; pixel `(i, j)` covers
//! `i..i + 1` × `j..j + 1` and is sampled at its center.

use brumie_core::atlas::SDF_SPREAD_PX;

/// A closed polyline (the last point joins the first).
pub type Contour = Vec<[f32; 2]>;

/// Most segments one Bézier curve is split into.
const MAX_CURVE_STEPS: u32 = 256;

/// Turns move/line/curve commands into closed polylines. Points are given in
/// pixel coordinates; curves are split so no point strays more than
/// `tolerance` pixels from the true curve.
pub struct Flattener {
    tolerance: f32,
    contours: Vec<Contour>,
    current: Contour,
    /// Start of the current subpath: the current point after a close, and
    /// where a line with no current point starts (SVG semantics).
    start: [f32; 2],
}

fn sub(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn len(v: [f32; 2]) -> f32 {
    v[0].hypot(v[1])
}

impl Flattener {
    pub fn new(tolerance: f32) -> Flattener {
        Flattener {
            tolerance,
            contours: Vec::new(),
            current: Vec::new(),
            start: [0.0, 0.0],
        }
    }

    fn last(&self) -> [f32; 2] {
        self.current.last().copied().unwrap_or(self.start)
    }

    pub fn move_to(&mut self, p: [f32; 2]) {
        self.close();
        self.start = p;
        self.current.push(p);
    }

    pub fn line_to(&mut self, p: [f32; 2]) {
        if self.current.is_empty() {
            self.current.push(self.start);
        }
        self.current.push(p);
    }

    pub fn quad_to(&mut self, c: [f32; 2], p: [f32; 2]) {
        let p0 = self.last();
        // Max distance of a quadratic from its n-segment chord polyline is
        // |p0 - 2c + p| / (8 n²).
        let dd = len([p0[0] - 2.0 * c[0] + p[0], p0[1] - 2.0 * c[1] + p[1]]);
        let n = self.steps(dd / 8.0);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            self.line_to([
                u * u * p0[0] + 2.0 * u * t * c[0] + t * t * p[0],
                u * u * p0[1] + 2.0 * u * t * c[1] + t * t * p[1],
            ]);
        }
    }

    pub fn cubic_to(&mut self, c1: [f32; 2], c2: [f32; 2], p: [f32; 2]) {
        let p0 = self.last();
        // Bound from the largest second difference of the control polygon:
        // error <= 3/4 · max|Δ²| / n².
        let d1 = len([p0[0] - 2.0 * c1[0] + c2[0], p0[1] - 2.0 * c1[1] + c2[1]]);
        let d2 = len([c1[0] - 2.0 * c2[0] + p[0], c1[1] - 2.0 * c2[1] + p[1]]);
        let n = self.steps(0.75 * d1.max(d2));
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let (a, b, cc, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line_to([
                a * p0[0] + b * c1[0] + cc * c2[0] + d * p[0],
                a * p0[1] + b * c1[1] + cc * c2[1] + d * p[1],
            ]);
        }
    }

    /// Steps so that `k / n² <= tolerance`.
    fn steps(&self, k: f32) -> u32 {
        let n = (k / self.tolerance).sqrt().ceil();
        if n.is_finite() {
            (n as u32).clamp(1, MAX_CURVE_STEPS)
        } else {
            1
        }
    }

    /// Ends the current contour; the current point goes back to the subpath
    /// start. Contours of fewer than 3 points are dropped.
    pub fn close(&mut self) {
        let mut c = core::mem::take(&mut self.current);
        if c.len() > 1 && c.first() == c.last() {
            c.pop();
        }
        if c.len() >= 3 {
            self.contours.push(c);
        }
    }

    pub fn finish(mut self) -> Vec<Contour> {
        self.close();
        self.contours
    }
}

/// Squared distance from `p` to segment `a`–`b`.
fn dist2_to_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let ab = sub(b, a);
    let ap = sub(p, a);
    let l2 = ab[0] * ab[0] + ab[1] * ab[1];
    let t = if l2 > 0.0 {
        ((ap[0] * ab[0] + ap[1] * ab[1]) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let d = [ap[0] - t * ab[0], ap[1] - t * ab[1]];
    d[0] * d[0] + d[1] * d[1]
}

/// Winding contribution of segment `a`–`b` around `p` (crossing test on the
/// horizontal ray to the right of `p`).
fn winding(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> i32 {
    let cross = (b[0] - a[0]) * (p[1] - a[1]) - (p[0] - a[0]) * (b[1] - a[1]);
    if a[1] <= p[1] {
        if b[1] > p[1] && cross > 0.0 {
            return 1;
        }
    } else if b[1] <= p[1] && cross < 0.0 {
        return -1;
    }
    0
}

/// Maps a signed distance in pixels (positive inside) to a byte: 128 on the
/// edge, `128 ± 127` at [`SDF_SPREAD_PX`].
pub fn encode(d: f32) -> u8 {
    (128.0 + d * 127.0 / f32::from(SDF_SPREAD_PX))
        .round()
        .clamp(0.0, 255.0) as u8
}

/// The distance field of the filled `contours` (nonzero rule) on a
/// `width × height` grid, row by row.
pub fn render(contours: &[Contour], width: usize, height: usize) -> Vec<u8> {
    let segments: Vec<([f32; 2], [f32; 2])> = contours
        .iter()
        .flat_map(|c| (0..c.len()).map(move |i| (c[i], c[(i + 1) % c.len()])))
        .collect();
    let mut out = Vec::with_capacity(width * height);
    for j in 0..height {
        for i in 0..width {
            let p = [i as f32 + 0.5, j as f32 + 0.5];
            let mut d2 = f32::INFINITY;
            let mut wind = 0;
            for &(a, b) in &segments {
                d2 = d2.min(dist2_to_segment(p, a, b));
                wind += winding(p, a, b);
            }
            let d = d2.sqrt();
            out.push(encode(if wind != 0 { d } else { -d }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atlas::render_glyph;
    use brumie_core::atlas::FontWeight;

    #[test]
    fn square_sdf_signs() {
        let square = vec![[5.0, 5.0], [15.0, 5.0], [15.0, 15.0], [5.0, 15.0]];
        let px = render(&[square], 20, 20);
        let at = |x: usize, y: usize| px[y * 20 + x];
        assert!(at(10, 10) > 128, "center {}", at(10, 10));
        // Pixel 17 is centered 2.5 px right of the edge at x = 15.
        assert!(at(17, 10) < 128 && at(10, 2) < 128);
        assert!(at(5, 10).abs_diff(128) <= 16, "edge {}", at(5, 10));
        assert!(at(14, 10).abs_diff(128) <= 16, "edge {}", at(14, 10));
        assert_eq!(at(0, 0), 0, "far outside is clamped");
    }

    #[test]
    fn line_after_close_starts_at_the_subpath_start() {
        let mut f = Flattener::new(0.05);
        f.move_to([5.0, 5.0]);
        f.line_to([15.0, 5.0]);
        f.line_to([15.0, 15.0]);
        f.close();
        // No move_to: SVG continues from the previous subpath's start.
        f.line_to([5.0, 15.0]);
        f.line_to([2.0, 10.0]);
        let c = f.finish();
        assert_eq!(c.len(), 2);
        assert_eq!(c[1], vec![[5.0, 5.0], [5.0, 15.0], [2.0, 10.0]]);
    }

    /// Ink pixels (inside the outline) of `c`.
    fn ink(w: FontWeight, c: char) -> usize {
        let g = render_glyph(w, c).unwrap();
        g.pixels.iter().filter(|&&v| v > 128).count()
    }

    #[test]
    fn outlines_follow_the_weight() {
        let (bold, semi) = (ink(FontWeight::Bold, 'm'), ink(FontWeight::SemiBold, 'm'));
        assert!(bold > semi, "'m' ink: Bold {bold}, SemiBold {semi}");
        // A 3.x px stem covers the same whole pixels in both weights, but
        // the field is sub-pixel: the middle row of 'l' sums higher in Bold.
        let stem = |w| {
            let g = render_glyph(w, 'l').unwrap();
            let row = g.height / 2;
            g.pixels[row * g.width..][..g.width]
                .iter()
                .map(|&v| u32::from(v))
                .sum::<u32>()
        };
        assert!(stem(FontWeight::Bold) > stem(FontWeight::SemiBold));
    }

    #[test]
    fn ring_has_a_hole() {
        let g = render_glyph(FontWeight::SemiBold, 'O').expect("Figtree has 'O'");
        let at = |x: usize, y: usize| g.pixels[y * g.width + x];
        let (cx, cy) = (g.width / 2, g.height / 2);
        assert!(at(cx, cy) < 128, "counter {}", at(cx, cy));
        // Walk left from the center: the stroke is the first inside pixel.
        let stroke = (0..cx).rev().map(|x| at(x, cy)).max().unwrap();
        assert!(stroke > 128, "stroke {stroke}");
        assert!(at(0, cy) < 128, "left padding is outside");
    }
}
