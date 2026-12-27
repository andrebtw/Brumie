// SPDX-License-Identifier: GPL-3.0-or-later
//! Screen-space collision grid for label placement: axis-aligned boxes
//! (labels, markers) and capsules (route segments with a half width).
//!
//! A uniform grid of square cells; each cell heads a singly linked list of
//! entries in one shared pool. Items and entries live in buffers allocated
//! once in [`Grid::new`]; the cell heads are reallocated only when the
//! screen size changes. All coordinates are screen px, y down.

use alloc::vec;
use alloc::vec::Vec;

use super::{MAX_COLLISION_BOXES, MAX_MARKERS, MAX_ROUTE_SEGMENTS};

/// Smallest cell edge, screen px (a little over two glyph heights).
const MIN_CELL_PX: f32 = 64.0;
/// Most cells along either axis; bigger screens get bigger cells.
const MAX_CELLS_PER_AXIS: u32 = 128;
/// Marker boxes (puck, pin) kept at most.
const MAX_ITEMS: usize = MAX_COLLISION_BOXES + MAX_ROUTE_SEGMENTS + MAX_MARKERS;
/// Cell entries in the pool at most.
const MAX_ENTRIES: usize = 8 * MAX_ITEMS;
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
enum Item {
    /// A placed label's box.
    Rect([f32; 4]),
    /// A marker (puck, pin): never shrunk by the hysteresis.
    Marker([f32; 4]),
    /// UI over the map: as a marker, but a label it hides keeps its spot.
    Covered([f32; 4]),
    /// Segment `a`–`b` grown by `r`.
    Capsule { a: [f32; 2], b: [f32; 2], r: f32 },
}

#[derive(Clone, Copy)]
struct Entry {
    item: u32,
    next: u32,
}

pub(crate) struct Grid {
    cell: f32,
    cols: u32,
    rows: u32,
    size: (u32, u32),
    heads: Vec<u32>,
    /// A cell that ran out of entries while marking a keep-out: every box
    /// touching it collides.
    blocked: Vec<bool>,
    entries: Vec<Entry>,
    items: Vec<Item>,
}

/// Strict overlap: boxes that only touch do not collide.
fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

fn point_rect_dist2(p: [f32; 2], r: [f32; 4]) -> f32 {
    let dx = (r[0] - p[0]).max(0.0).max(p[0] - r[2]);
    let dy = (r[1] - p[1]).max(0.0).max(p[1] - r[3]);
    dx * dx + dy * dy
}

fn point_seg_dist2(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (a[0] + dx * t - p[0], a[1] + dy * t - p[1]);
    qx * qx + qy * qy
}

/// Liang–Barsky: the part of segment `a`–`b` inside the closed rect.
fn clip_seg(a: [f32; 2], b: [f32; 2], r: [f32; 4]) -> Option<([f32; 2], [f32; 2])> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [
        (-dx, a[0] - r[0]),
        (dx, r[2] - a[0]),
        (-dy, a[1] - r[1]),
        (dy, r[3] - a[1]),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return None;
            }
        }
    }
    let at = |t: f32| [a[0] + dx * t, a[1] + dy * t];
    Some((at(t0), at(t1)))
}

fn seg_hits_rect(a: [f32; 2], b: [f32; 2], r: [f32; 4]) -> bool {
    clip_seg(a, b, r).is_some()
}

/// Squared distance between segment `a`–`b` and a rect (0 when they meet).
pub(crate) fn seg_rect_dist2(a: [f32; 2], b: [f32; 2], r: [f32; 4]) -> f32 {
    if seg_hits_rect(a, b, r) {
        return 0.0;
    }
    let corners = [[r[0], r[1]], [r[2], r[1]], [r[0], r[3]], [r[2], r[3]]];
    let mut d = point_rect_dist2(a, r).min(point_rect_dist2(b, r));
    for c in corners {
        d = d.min(point_seg_dist2(c, a, b));
    }
    d
}

fn hits(item: &Item, b: [f32; 4], shrink: f32) -> bool {
    match *item {
        Item::Marker(r) | Item::Covered(r) => rects_overlap(r, b),
        Item::Rect(r) => rects_overlap(
            r,
            [b[0] + shrink, b[1] + shrink, b[2] - shrink, b[3] - shrink],
        ),
        Item::Capsule { a, b: e, r } => seg_rect_dist2(a, e, b) < r * r,
    }
}

impl Grid {
    pub(crate) fn new() -> Grid {
        Grid {
            cell: MIN_CELL_PX,
            cols: 0,
            rows: 0,
            size: (0, 0),
            heads: Vec::new(),
            blocked: Vec::new(),
            entries: Vec::with_capacity(MAX_ENTRIES),
            items: Vec::with_capacity(MAX_ITEMS),
        }
    }

    /// Empties the grid for a `width` × `height` screen, reallocating the
    /// cells only when the size changed.
    pub(crate) fn reset(&mut self, width: u32, height: u32) {
        if self.size != (width, height) {
            self.size = (width, height);
            let side = width.max(height) as f32 / MAX_CELLS_PER_AXIS as f32;
            self.cell = MIN_CELL_PX.max(libm::ceilf(side));
            let n =
                |v: u32| (libm::ceilf(v as f32 / self.cell) as u32).clamp(1, MAX_CELLS_PER_AXIS);
            (self.cols, self.rows) = (n(width), n(height));
            let cells = (self.cols * self.rows) as usize;
            self.heads = vec![NONE; cells];
            self.blocked = vec![false; cells];
        } else {
            self.heads.fill(NONE);
            self.blocked.fill(false);
        }
        self.entries.clear();
        self.items.clear();
    }

    /// Cell index range `(c0, r0, c1, r1)` covering `b`, clamped to the grid;
    /// `None` when `b` lies wholly outside or is not finite.
    fn cells(&self, b: [f32; 4]) -> Option<(u32, u32, u32, u32)> {
        if !b.iter().all(|v| v.is_finite()) || self.cols == 0 {
            return None;
        }
        let (w, h) = (self.cols as f32 * self.cell, self.rows as f32 * self.cell);
        if b[2] < 0.0 || b[3] < 0.0 || b[0] >= w || b[1] >= h {
            return None;
        }
        let c = |v: f32, n: u32| ((v / self.cell).max(0.0) as u32).min(n - 1);
        Some((
            c(b[0], self.cols),
            c(b[1], self.rows),
            c(b[2], self.cols),
            c(b[3], self.rows),
        ))
    }

    /// Does `b` collide with anything in the grid? Against label boxes (not
    /// markers or keep-out capsules) `b` counts `shrink` px smaller on every
    /// side.
    pub(crate) fn hits(&self, b: [f32; 4], shrink: f32) -> bool {
        self.hits_if(b, shrink, |_| true)
    }

    /// [`Grid::hits`] ignoring the UI's boxes: does `b` collide with a
    /// label box, a marker, a keep-out capsule (or a cell that ran out of
    /// room)?
    pub(crate) fn hits_besides_covered(&self, b: [f32; 4], shrink: f32) -> bool {
        self.hits_if(b, shrink, |it| !matches!(it, Item::Covered(_)))
    }

    fn hits_if(&self, b: [f32; 4], shrink: f32, counts: impl Fn(&Item) -> bool) -> bool {
        let Some((c0, r0, c1, r1)) = self.cells(b) else {
            return false;
        };
        for row in r0..=r1 {
            for col in c0..=c1 {
                let cell = (row * self.cols + col) as usize;
                if self.blocked[cell] {
                    return true;
                }
                let mut e = self.heads[cell];
                while e != NONE {
                    let entry = self.entries[e as usize];
                    let item = &self.items[entry.item as usize];
                    if counts(item) && hits(item, b, shrink) {
                        return true;
                    }
                    e = entry.next;
                }
            }
        }
        false
    }

    /// Can all of `boxes` be inserted without running out of items or
    /// entries?
    pub(crate) fn fits(&self, boxes: &[[f32; 4]]) -> bool {
        let mut entries = 0usize;
        for b in boxes {
            if let Some((c0, r0, c1, r1)) = self.cells(*b) {
                entries += ((c1 - c0 + 1) * (r1 - r0 + 1)) as usize;
            }
        }
        self.items.len() + boxes.len() <= MAX_ITEMS && self.entries.len() + entries <= MAX_ENTRIES
    }

    fn push_entry(&mut self, cell: usize, item: u32) -> bool {
        if self.entries.len() >= MAX_ENTRIES {
            return false;
        }
        self.entries.push(Entry {
            item,
            next: self.heads[cell],
        });
        self.heads[cell] = (self.entries.len() - 1) as u32;
        true
    }

    /// Inserts a label box; check [`Grid::fits`] first. Returns `false`
    /// (and blocks the cells it could not reach) when the buffers are full.
    pub(crate) fn insert_rect(&mut self, b: [f32; 4]) -> bool {
        self.insert_box(Item::Rect(b), b)
    }

    /// Inserts a marker box (see [`Grid::insert_rect`]).
    pub(crate) fn insert_marker(&mut self, b: [f32; 4]) -> bool {
        self.insert_box(Item::Marker(b), b)
    }

    pub(crate) fn insert_covered(&mut self, b: [f32; 4]) -> bool {
        self.insert_box(Item::Covered(b), b)
    }

    fn insert_box(&mut self, it: Item, b: [f32; 4]) -> bool {
        let Some((c0, r0, c1, r1)) = self.cells(b) else {
            return true;
        };
        if self.items.len() >= MAX_ITEMS {
            self.block(c0, r0, c1, r1);
            return false;
        }
        self.items.push(it);
        let item = (self.items.len() - 1) as u32;
        let mut ok = true;
        for row in r0..=r1 {
            for col in c0..=c1 {
                let cell = (row * self.cols + col) as usize;
                if !self.push_entry(cell, item) {
                    self.blocked[cell] = true;
                    ok = false;
                }
            }
        }
        ok
    }

    fn block(&mut self, c0: u32, r0: u32, c1: u32, r1: u32) {
        for row in r0..=r1 {
            for col in c0..=c1 {
                self.blocked[(row * self.cols + col) as usize] = true;
            }
        }
    }

    /// Marks the capsule around segment `a`–`b` with radius `r`. Cells it
    /// cannot get an entry in are blocked, so a full grid errs on the side
    /// of hiding labels.
    ///
    /// Returns whether the capsule reaches the grid at all (only those take
    /// up room).
    pub(crate) fn insert_capsule(&mut self, a: [f32; 2], b: [f32; 2], r: f32) -> bool {
        if !(a.iter().chain(&b).all(|v| v.is_finite()) && r.is_finite() && r >= 0.0) {
            return false;
        }
        let bbox = [
            a[0].min(b[0]) - r,
            a[1].min(b[1]) - r,
            a[0].max(b[0]) + r,
            a[1].max(b[1]) + r,
        ];
        let Some(all) = self.cells(bbox) else {
            return false;
        };
        if self.items.len() >= MAX_ITEMS {
            self.block(all.0, all.1, all.2, all.3);
            return true;
        }
        self.items.push(Item::Capsule { a, b, r });
        let item = (self.items.len() - 1) as u32;
        // Only the part near the grid matters.
        let m = r + self.cell;
        let (w, h) = (self.cols as f32 * self.cell, self.rows as f32 * self.cell);
        let Some((sa, sb)) = clip_seg(a, b, [-m, -m, w + m, h + m]) else {
            return true;
        };
        // The clipped part is at most the grid's diagonal plus margins long.
        // Samples about one cell apart: every cell within `r` of the
        // segment is within `r + spacing / 2` of a sample. A cell is visited
        // by consecutive samples only, so its head tells whether it already
        // holds this item. When the capsule is wide, walking its bounding
        // box once is cheaper.
        let len = libm::hypotf(sb[0] - sa[0], sb[1] - sa[1]);
        let steps = (libm::ceilf(len / self.cell) as u32).min(4 * MAX_CELLS_PER_AXIS);
        let spacing = if steps == 0 { 0.0 } else { len / steps as f32 };
        let reach = r + spacing / 2.0;
        let per_sample = libm::ceilf(2.0 * reach / self.cell) + 1.0;
        let sampled = (steps + 1) as f32 * per_sample * per_sample;
        let boxed = ((all.2 - all.0 + 1) * (all.3 - all.1 + 1)) as f32;
        if boxed <= sampled {
            for row in all.1..=all.3 {
                for col in all.0..=all.2 {
                    self.mark_cell(col, row, a, b, r, item);
                }
            }
            return true;
        }
        for k in 0..=steps {
            let t = if steps == 0 {
                0.0
            } else {
                k as f32 / steps as f32
            };
            let p = [sa[0] + (sb[0] - sa[0]) * t, sa[1] + (sb[1] - sa[1]) * t];
            let near = [p[0] - reach, p[1] - reach, p[0] + reach, p[1] + reach];
            let Some((c0, r0, c1, r1)) = self.cells(near) else {
                continue;
            };
            for row in r0..=r1 {
                for col in c0..=c1 {
                    self.mark_cell(col, row, a, b, r, item);
                }
            }
        }
        true
    }

    /// Adds capsule `item` to a cell within `r` of its segment, unless the
    /// cell already holds it or is blocked; blocks the cell when the pool is
    /// full.
    fn mark_cell(&mut self, col: u32, row: u32, a: [f32; 2], b: [f32; 2], r: f32, item: u32) {
        let cell = (row * self.cols + col) as usize;
        let head = self.heads[cell];
        if self.blocked[cell] || (head != NONE && self.entries[head as usize].item == item) {
            return;
        }
        let x0 = col as f32 * self.cell;
        let y0 = row as f32 * self.cell;
        if seg_rect_dist2(a, b, [x0, y0, x0 + self.cell, y0 + self.cell]) > r * r {
            return;
        }
        if !self.push_entry(cell, item) {
            self.blocked[cell] = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Grid {
        fn hits_t(&self, b: [f32; 4]) -> bool {
            self.hits(b, 0.0)
        }
    }

    #[test]
    fn shrink_applies_to_boxes_only() {
        let mut g = Grid::new();
        g.reset(1080, 2340);
        g.insert_rect([100.0, 100.0, 200.0, 200.0]);
        g.insert_capsule([500.0, 0.0], [500.0, 2340.0], 10.0);
        let near_box = [195.0, 100.0, 300.0, 200.0];
        assert!(g.hits(near_box, 0.0) && !g.hits(near_box, 6.0));
        let near_route = [505.0, 100.0, 600.0, 200.0];
        assert!(g.hits(near_route, 6.0));
        g.insert_marker([700.0, 100.0, 800.0, 200.0]);
        assert!(
            g.hits([795.0, 100.0, 900.0, 200.0], 6.0),
            "markers never shrink"
        );
        // Off-grid capsules take no room.
        assert!(!g.insert_capsule([-500.0, -500.0], [-400.0, -500.0], 10.0));
    }

    #[test]
    fn rects_collide_only_when_overlapping() {
        let mut g = Grid::new();
        g.reset(1080, 2340);
        assert!(g.insert_rect([100.0, 100.0, 200.0, 150.0]));
        assert!(g.hits_t([150.0, 140.0, 300.0, 300.0]));
        assert!(!g.hits_t([200.0, 100.0, 300.0, 150.0]), "touching is fine");
        assert!(!g.hits_t([500.0, 500.0, 600.0, 600.0]));
        // Spanning many cells.
        assert!(g.hits_t([0.0, 0.0, 1080.0, 2340.0]));
    }

    #[test]
    fn capsule_distance_is_exact() {
        let mut g = Grid::new();
        g.reset(1080, 2340);
        // A diagonal across the screen, radius 20.
        g.insert_capsule([0.0, 0.0], [1080.0, 2340.0], 20.0);
        let on = |x: f32| [x, x * 2340.0 / 1080.0];
        let p = on(500.0);
        assert!(g.hits_t([p[0] - 1.0, p[1] - 1.0, p[0] + 1.0, p[1] + 1.0]));
        // 30 px off the line along its normal: clear.
        let n = {
            let l = libm::hypotf(1080.0, 2340.0);
            [2340.0 / l, -1080.0 / l]
        };
        let q = [p[0] + 30.0 * n[0], p[1] + 30.0 * n[1]];
        assert!(!g.hits_t([q[0] - 5.0, q[1] - 5.0, q[0] + 5.0, q[1] + 5.0]));
        let q = [p[0] + 22.0 * n[0], p[1] + 22.0 * n[1]];
        assert!(g.hits_t([q[0] - 5.0, q[1] - 5.0, q[0] + 5.0, q[1] + 5.0]));
    }

    #[test]
    fn reset_clears_and_resizes() {
        let mut g = Grid::new();
        g.reset(1080, 2340);
        g.insert_rect([0.0, 0.0, 50.0, 50.0]);
        g.reset(1080, 2340);
        assert!(!g.hits_t([0.0, 0.0, 50.0, 50.0]));
        // A huge screen keeps the cell count bounded.
        g.reset(100_000, 100_000);
        assert!(g.cols <= MAX_CELLS_PER_AXIS && g.rows <= MAX_CELLS_PER_AXIS);
        g.reset(0, 0);
        assert!(!g.hits_t([0.0, 0.0, 1.0, 1.0]));
    }

    #[test]
    fn full_grid_blocks_instead_of_dropping() {
        let mut g = Grid::new();
        g.reset(1080, 2340);
        // Whole-screen capsules until the pool runs out.
        for _ in 0..MAX_ITEMS + 10 {
            g.insert_capsule([0.0, 1170.0], [1080.0, 1170.0], 2000.0);
        }
        assert!(g.entries.len() <= MAX_ENTRIES && g.items.len() <= MAX_ITEMS);
        assert!(g.hits_t([10.0, 10.0, 11.0, 11.0]));
        assert!(!g.fits(&[[10.0, 10.0, 11.0, 11.0]]));
    }
}
