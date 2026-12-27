// SPDX-License-Identifier: GPL-3.0-or-later
//! Turns decoded MVT tiles into triangle meshes with lyon.

use brumie_core::geo::WorldPoint;
use brumie_core::mvt::{Feature, Geometry, Layer, Tile, decode_geometry};
use brumie_core::style::{Paint, Rgba, Style};
use brumie_core::view::{Camera, MAX_PIXEL_RATIO, MIN_DEPTH, MIN_PIXEL_RATIO};
use core::ops::Range;
use lyon_tessellation::geom::point;
use lyon_tessellation::path::Path;
use lyon_tessellation::{
    BuffersBuilder, FillGeometryBuilder, FillOptions, FillRule, FillTessellator, FillVertex,
    GeometryBuilder, GeometryBuilderError, LineCap, LineJoin, StrokeGeometryBuilder, StrokeOptions,
    StrokeTessellator, StrokeVertex, VertexBuffers, VertexId,
};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Mesh coordinate space: every layer is rescaled to this extent, so one
/// tile transform fits all layers.
pub const MESH_EXTENT: f32 = 4096.0;

/// Coordinates are clamped to `[-CLAMP_MARGIN, MESH_EXTENT + CLAMP_MARGIN]`.
/// Real tiles stay within a small buffer around the extent; anything further
/// out is garbage we only need to survive.
const CLAMP_MARGIN: f32 = 4.0 * MESH_EXTENT;

/// Curve flattening tolerance, in device pixels.
const TOLERANCE_PX: f32 = 0.25;

/// Most vertices lyon may emit while tessellating one tile, counting the
/// vertices of features that fail and are dropped. It bounds the mesh size.
///
/// The densest real tile (puy-de-dome pack) has 112,629 vertices when drawn
/// one zoom past its own (76 k at its own zoom), so this leaves 4.6x
/// headroom. A full budget is 6 MiB of vertices (12 bytes each); fill and
/// stroke emit only a few triangles per vertex, so the index buffer stays in
/// the tens of MiB, far below wgpu's default 256 MiB `max_buffer_size`, and
/// indices stay far below `u32::MAX`.
pub const TILE_VERTEX_BUDGET: usize = 1 << 19;

/// Most fill sweep work one tile may cost, in units of "one active edge
/// scanned at one event". Each emitted fill vertex is charged the path's
/// [`sweep_width`], each stroke vertex 1. It bounds the time spent on the
/// render thread, which vertices alone don't: lyon's fill sweep costs
/// vertices x active edges, so a 3,000-point self-intersecting star or a
/// comb of long thin teeth takes seconds while emitting few vertices per
/// point.
///
/// The busiest real tile (puy-de-dome pack, 11,970 tile/zoom pairs) costs
/// 6.56 M units, so this leaves 5.1x headroom. A spent budget is roughly a
/// quarter of a second of release-build work on a desktop CPU.
pub const TILE_WORK_BUDGET: u64 = 1 << 25;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    /// Position in mesh units: tile units (`0..MESH_EXTENT` inside the
    /// tile), local px (ground overlays) or screen px (screen overlays).
    pub pos: [f32; 2],
    /// sRGB color, straight alpha.
    pub color: [u8; 4],
}

/// The indices drawn for one style `order`, in draw order.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawRange {
    pub order: i16,
    pub indices: Range<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TileMesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Contiguous, sorted by `order`, covering all of `indices`.
    pub draws: Vec<DrawRange>,
}

/// One feature painted by one rule.
struct Job<'a> {
    order: i16,
    paint: Paint,
    layer: &'a Layer,
    feature: &'a Feature,
}

/// Tessellates `tile` for `style`.
///
/// `style_zoom` selects rules (`Rule::min_zoom`) and sets line widths;
/// `tile_zoom` is the zoom of the tile's own data. When the tile is drawn
/// overzoomed (`style_zoom > tile_zoom`), lines are thinner in tile units so
/// they keep their pixel width on screen.
///
/// Degenerate geometry (rings with fewer than 3 points, zero-area rings,
/// zero-length lines) is skipped, coordinates are clamped, and a feature that
/// fails to tessellate (lyon error or panic) is dropped without affecting the
/// rest of the tile.
///
/// Work and size are bounded by [`TILE_VERTEX_BUDGET`] and
/// [`TILE_WORK_BUDGET`], enforced inside lyon so it stops early. The feature
/// that runs a budget out is dropped, and every feature after it in draw
/// order is skipped: the tile keeps the complete features that came before.
/// Dropped vertices still count, so a tile full of hostile features costs at
/// most one budget of work, not one per feature.
pub fn tessellate_tile(
    tile: &Tile,
    style: &Style,
    style_zoom: u8,
    tile_zoom: u8,
    pixel_ratio: f32,
) -> TileMesh {
    let mut budget = Budget::TILE;
    tessellate_budgeted(tile, style, style_zoom, tile_zoom, pixel_ratio, &mut budget)
}

/// Work and size limits for one tile. Both only go down.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Budget {
    /// Vertices lyon may still emit.
    vertices: usize,
    /// Sweep work units left (see [`TILE_WORK_BUDGET`]).
    work: u64,
}

impl Budget {
    const TILE: Budget = Budget {
        vertices: TILE_VERTEX_BUDGET,
        work: TILE_WORK_BUDGET,
    };

    fn spent(&self) -> bool {
        self.vertices == 0 || self.work == 0
    }
}

fn tessellate_budgeted(
    tile: &Tile,
    style: &Style,
    style_zoom: u8,
    tile_zoom: u8,
    pixel_ratio: f32,
    budget: &mut Budget,
) -> TileMesh {
    let mut jobs = Vec::new();
    for layer in &tile.layers {
        for feature in &layer.features {
            for rule in style.matching(layer, feature, style_zoom) {
                jobs.push(Job {
                    order: rule.order,
                    paint: rule.paint,
                    layer,
                    feature,
                });
            }
        }
    }
    // Stable: features keep their tile order within one style order.
    jobs.sort_by_key(|j| j.order);

    // Tile units per screen pixel when the tile is drawn at `style_zoom`.
    let units_per_px = MESH_EXTENT / (256.0 * exp2i(i32::from(style_zoom) - i32::from(tile_zoom)));
    // The tolerance is in device pixels, so it shrinks with the pixel ratio
    // (a bad ratio counts as 1, like `Camera::effective_pixel_ratio`).
    let ratio = if pixel_ratio.is_finite() && pixel_ratio > 0.0 {
        pixel_ratio.clamp(MIN_PIXEL_RATIO as f32, MAX_PIXEL_RATIO as f32)
    } else {
        1.0
    };
    let tolerance = TOLERANCE_PX / ratio * units_per_px;

    let mut buf: VertexBuffers<Vertex, u32> = VertexBuffers::new();
    let mut draws: Vec<DrawRange> = Vec::new();
    let mut fill = FillTessellator::new();
    let mut stroke = StrokeTessellator::new();
    for job in &jobs {
        if budget.spent() {
            break;
        }
        let Ok(geometry) = decode_geometry(job.feature.kind, &job.feature.geometry) else {
            continue;
        };
        if job.layer.extent == 0 {
            continue;
        }
        let scale = MESH_EXTENT / job.layer.extent as f32;
        let Some((path, cost)) = build_path(&geometry, scale, matches!(job.paint, Paint::Fill(_)))
        else {
            continue;
        };
        let (v0, i0) = (buf.vertices.len(), buf.indices.len());
        let ok = match job.paint {
            Paint::Fill(color) => {
                let opts = FillOptions::tolerance(tolerance).with_fill_rule(FillRule::NonZero);
                let c = color.0;
                let run = catch_unwind(AssertUnwindSafe(|| {
                    let mut out = Budgeted {
                        inner: BuffersBuilder::new(&mut buf, |v: FillVertex| {
                            vertex(v.position(), c)
                        }),
                        budget: &mut *budget,
                        // The path's sweep width: each fill event scans at
                        // most that many active edges.
                        cost,
                    };
                    fill.tessellate_path(&path, &opts, &mut out).is_ok()
                }));
                run.unwrap_or_else(|_| {
                    // Internal state is unknown after a panic: start afresh.
                    fill = FillTessellator::new();
                    false
                })
            }
            Paint::Line { color, width } => {
                let width = width.at(style_zoom) * units_per_px;
                if !(width.is_finite() && width > 0.0) {
                    continue;
                }
                let opts = StrokeOptions::tolerance(tolerance)
                    .with_line_width(width)
                    .with_line_join(LineJoin::Round)
                    .with_line_cap(LineCap::Round);
                let c = color.0;
                let run = catch_unwind(AssertUnwindSafe(|| {
                    let mut out = Budgeted {
                        inner: BuffersBuilder::new(&mut buf, |v: StrokeVertex| {
                            vertex(v.position(), c)
                        }),
                        budget: &mut *budget,
                        // 1 from `build_path`: stroking has no sweep.
                        cost,
                    };
                    stroke.tessellate_path(&path, &opts, &mut out).is_ok()
                }));
                run.unwrap_or_else(|_| {
                    stroke = StrokeTessellator::new();
                    false
                })
            }
        };
        if !ok {
            // Drop whatever the failed feature emitted.
            buf.vertices.truncate(v0);
            buf.indices.truncate(i0);
            continue;
        }
        let end = buf.indices.len() as u32;
        if end as usize == i0 {
            continue;
        }
        match draws.last_mut() {
            Some(d) if d.order == job.order => d.indices.end = end,
            _ => draws.push(DrawRange {
                order: job.order,
                indices: i0 as u32..end,
            }),
        }
    }
    TileMesh {
        vertices: buf.vertices,
        indices: buf.indices,
        draws,
    }
}

/// Most visible points kept across all overlay lines in one frame.
pub const MAX_OVERLAY_POINTS: usize = 65_536;

/// Vertices lyon may emit per kept point (round joins of the widest lines).
const OVERLAY_VERTICES_PER_POINT: usize = 16;

/// Extra vertices per visible run (its two round caps).
const OVERLAY_VERTICES_PER_RUN: usize = 64;

/// Most visible runs (separately stroked pieces of lines) across all overlay
/// lines in one frame.
pub const MAX_OVERLAY_RUNS: usize = 1024;

/// Most vertices lyon may emit for the overlay lines of one frame
/// (about 1.1 million, 13 MiB of vertices). The overlay GPU buffers never
/// grow past what this implies.
pub const OVERLAY_VERTEX_BUDGET: usize =
    MAX_OVERLAY_POINTS * OVERLAY_VERTICES_PER_POINT + MAX_OVERLAY_RUNS * OVERLAY_VERTICES_PER_RUN;

/// Overlay points closer than this to the previous kept point are dropped.
const OVERLAY_MIN_STEP_PX: f64 = 1.0;

/// Widest overlay line, in pixels.
const OVERLAY_MAX_WIDTH_PX: f32 = 256.0;

/// Margin added to half the line width when clipping, in pixels.
const OVERLAY_CLIP_MARGIN_PX: f64 = 2.0;

/// Ground overlay points must keep at least this projective depth, line
/// width included, so no vertex reaches [`MIN_DEPTH`] whatever the bearing
/// and pitch. Every on-screen point is much deeper (at least about 0.63 at
/// the steepest pitch), so the limit never cuts anything visible.
const NEAR_DEPTH: f64 = 2.0 * MIN_DEPTH;

/// A polyline drawn on the ground above the map (for example a route), in
/// world coordinates. Tessellated in local px every frame, so it tilts and
/// turns with the map.
#[derive(Clone, PartialEq)]
pub struct OverlayLine {
    pub points: Vec<WorldPoint>,
    pub color: Rgba,
    pub width_px: f32,
    pub casing: Option<Casing>,
    /// Labels keep clear of this line (the active route and route choices;
    /// not the driven trail).
    pub avoid_labels: bool,
}

impl core::fmt::Debug for OverlayLine {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OverlayLine")
            .field("points", &format_args!("<{} hidden>", self.points.len()))
            .field("color", &self.color)
            .field("width_px", &self.width_px)
            .field("casing", &self.casing)
            .field("avoid_labels", &self.avoid_labels)
            .finish()
    }
}

/// The outline of an [`OverlayLine`], drawn just under it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Casing {
    pub color: Rgba,
    /// Total width, line included, so it must be wider than the line.
    pub width_px: f32,
}

/// One stroked polyline: an overlay line or its casing.
struct Stroke<'a> {
    points: &'a [WorldPoint],
    color: Rgba,
    width_px: f32,
}

/// The strokes of `lines` in drawing order: each casing right before its
/// line, so it lies under it and under every later line.
fn strokes(lines: &[OverlayLine]) -> Vec<Stroke<'_>> {
    let mut out = Vec::with_capacity(lines.len());
    for l in lines {
        if let Some(c) = l.casing {
            out.push(Stroke {
                points: &l.points,
                color: c.color,
                width_px: c.width_px,
            });
        }
        out.push(Stroke {
            points: &l.points,
            color: l.color,
            width_px: l.width_px,
        });
    }
    out
}

/// Liang-Barsky: the parameter range `(t0, t1)` of the part of segment `a-b`
/// inside `rect = [x0, y0, x1, y1]`, or `None` if it is fully outside.
fn clip_segment(a: [f64; 2], b: [f64; 2], rect: [f64; 4]) -> Option<(f64, f64)> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [
        (-dx, a[0] - rect[0]),
        (dx, rect[2] - a[0]),
        (-dy, a[1] - rect[1]),
        (dy, rect[3] - a[1]),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                t0 = t0.max(r);
            } else {
                t1 = t1.min(r);
            }
        }
    }
    (t0 <= t1).then_some((t0, t1))
}

/// Clips the parameter range `(t0, t1)` of segment `a-b` to the half-plane
/// `n[0] x + n[1] y >= k`; `None` if nothing is left.
fn clip_half_plane(
    a: [f64; 2],
    b: [f64; 2],
    (mut t0, mut t1): (f64, f64),
    n: [f64; 2],
    k: f64,
) -> Option<(f64, f64)> {
    let fa = n[0] * a[0] + n[1] * a[1] - k;
    let fb = n[0] * b[0] + n[1] * b[1] - k;
    if fa < 0.0 && fb < 0.0 {
        return None;
    }
    if fa < 0.0 {
        t0 = t0.max(fa / (fa - fb));
    } else if fb < 0.0 {
        t1 = t1.min(fa / (fa - fb));
    }
    (t0 <= t1).then_some((t0, t1))
}

/// The area where ground overlays are kept, in local px
/// ([`Camera::world_to_local`], the input of [`Camera::local_to_clip`]).
pub(crate) struct GroundFrame<'a> {
    camera: &'a Camera,
    /// Bounding box of [`Camera::footprint`] in local px.
    bbox: [f64; 4],
    /// Depth `w = depth[0] x + depth[1] y + depth[2]` of a local px point.
    depth: [f64; 3],
}

impl<'a> GroundFrame<'a> {
    pub(crate) fn new(camera: &'a Camera) -> Self {
        let mut f = GroundFrame {
            camera,
            bbox: [f64::MAX, f64::MAX, f64::MIN, f64::MIN],
            depth: [0.0; 3],
        };
        for p in camera.footprint() {
            let [x, y] = f.local(p);
            f.bbox = [
                f.bbox[0].min(x),
                f.bbox[1].min(y),
                f.bbox[2].max(x),
                f.bbox[3].max(y),
            ];
        }
        let m = camera.local_to_clip();
        f.depth = [m[0][2], m[1][2], m[2][2]];
        f
    }

    /// Local px of a ground point.
    pub(crate) fn local(&self, p: WorldPoint) -> [f64; 2] {
        self.camera.world_to_local(p)
    }
}

/// Converts one line to local px and clips it to the footprint's bounding
/// box expanded by half the line width plus a margin, and to the side of the
/// near line (depth [`NEAR_DEPTH`], moved away by the same amount) facing
/// the view. Returns the visible runs, each with at least two points. Points
/// closer than 1 px to the previous kept point and non-finite points are
/// dropped before clipping.
///
/// Stops as soon as `left_points` or `left_runs` is used up, and subtracts
/// what it keeps from both, so the scratch it holds is bounded by them.
fn overlay_runs(
    line: &Stroke,
    camera: &Camera,
    frame: &GroundFrame,
    left_points: &mut usize,
    left_runs: &mut usize,
) -> Vec<Vec<[f32; 2]>> {
    let mut runs = Vec::new();
    if !(line.width_px.is_finite() && line.width_px > 0.0) {
        return runs;
    }
    let width = f64::from(line.width_px.min(OVERLAY_MAX_WIDTH_PX)) * camera.effective_pixel_ratio();
    let m = width / 2.0 + OVERLAY_CLIP_MARGIN_PX;
    let b = frame.bbox;
    let rect = [b[0] - m, b[1] - m, b[2] + m, b[3] + m];
    let [da, db, dc] = frame.depth;
    let near_k = NEAR_DEPTH - dc + da.hypot(db) * m;
    let mut cur: Vec<[f32; 2]> = Vec::new();
    // Ends `cur` as a run; returns true once no more can be kept.
    let flush = |cur: &mut Vec<[f32; 2]>,
                 runs: &mut Vec<Vec<[f32; 2]>>,
                 left_points: &mut usize,
                 left_runs: &mut usize|
     -> bool {
        if *left_runs > 0 {
            cur.truncate(*left_points);
            if cur.len() >= 2 {
                *left_points -= cur.len();
                *left_runs -= 1;
                runs.push(core::mem::take(cur));
            }
        }
        cur.clear();
        *left_runs == 0 || *left_points < 2
    };
    if *left_runs == 0 || *left_points < 2 {
        return runs;
    }
    let mut prev: Option<[f64; 2]> = None;
    for &w in line.points {
        let q = frame.local(w);
        if !(q[0].is_finite() && q[1].is_finite()) {
            continue;
        }
        if let Some(a) = prev {
            let (dx, dy) = (q[0] - a[0], q[1] - a[1]);
            if dx * dx + dy * dy < OVERLAY_MIN_STEP_PX * OVERLAY_MIN_STEP_PX {
                continue;
            }
            let mut full = false;
            match clip_segment(a, q, rect).and_then(|r| clip_half_plane(a, q, r, [da, db], near_k))
            {
                Some((t0, t1)) => {
                    let at = |t: f64| [(a[0] + dx * t) as f32, (a[1] + dy * t) as f32];
                    if t0 > 0.0 || cur.is_empty() {
                        full = flush(&mut cur, &mut runs, left_points, left_runs);
                        cur.push(at(t0));
                    }
                    cur.push(at(t1));
                    if t1 < 1.0 && !full {
                        full = flush(&mut cur, &mut runs, left_points, left_runs);
                    }
                }
                None => full = flush(&mut cur, &mut runs, left_points, left_runs),
            }
            // `cur` alone may already exceed what is left.
            if full || cur.len() > *left_points {
                if cur.len() > *left_points {
                    flush(&mut cur, &mut runs, left_points, left_runs);
                }
                return runs;
            }
        }
        prev = Some(q);
    }
    flush(&mut cur, &mut runs, left_points, left_runs);
    runs
}

/// Clipped runs of every line, with the point and run caps handed out from
/// the last line backwards, so the last line (the selected route) keeps its
/// geometry and earlier lines are cut first. Only visible (clipped) points
/// count. Lines with a NaN, non-positive or infinite width are skipped
/// without using any of the caps.
#[cfg(test)]
fn overlay_ground_points(lines: &[OverlayLine], camera: &Camera) -> Vec<Vec<Vec<[f32; 2]>>> {
    ground_runs(&strokes(lines), camera)
}

fn ground_runs(strokes: &[Stroke], camera: &Camera) -> Vec<Vec<Vec<[f32; 2]>>> {
    let frame = GroundFrame::new(camera);
    let mut left_points = MAX_OVERLAY_POINTS;
    let mut left_runs = MAX_OVERLAY_RUNS;
    let mut out: Vec<Vec<Vec<[f32; 2]>>> = strokes
        .iter()
        .rev()
        .map(|l| overlay_runs(l, camera, &frame, &mut left_points, &mut left_runs))
        .collect();
    out.reverse();
    out
}

/// Tessellates overlay lines into one mesh in local px (draw it with
/// [`Camera::local_to_clip`]), in the order given, with round joins and
/// caps. Segments are clipped to the footprint and the near line first (see
/// `overlay_runs`). At most [`MAX_OVERLAY_POINTS`] visible points and
/// [`OVERLAY_VERTEX_BUDGET`] vertices are used, handed out from the last line
/// backwards; `draws` is empty.
pub fn tessellate_overlay(lines: &[OverlayLine], camera: &Camera) -> TileMesh {
    let strokes = strokes(lines);
    let ground = ground_runs(&strokes, camera);
    let mut buf: VertexBuffers<Vertex, u32> = VertexBuffers::new();
    let mut stroke = StrokeTessellator::new();
    for (line, runs) in strokes.iter().zip(&ground) {
        let width =
            line.width_px.clamp(0.0, OVERLAY_MAX_WIDTH_PX) * camera.effective_pixel_ratio() as f32;
        if runs.is_empty() || !(width.is_finite() && width > 0.0) {
            continue;
        }
        // Each line has its own budget, so one running out never affects
        // another line.
        let points: usize = runs.iter().map(Vec::len).sum();
        let mut budget = Budget {
            vertices: points * OVERLAY_VERTICES_PER_POINT + runs.len() * OVERLAY_VERTICES_PER_RUN,
            work: u64::MAX,
        };
        let mut b = Path::builder();
        for run in runs {
            add_polyline(&mut b, run, false);
        }
        let path = b.build();
        let opts = StrokeOptions::tolerance(TOLERANCE_PX)
            .with_line_width(width)
            .with_line_join(LineJoin::Round)
            .with_line_cap(LineCap::Round);
        let (v0, i0) = (buf.vertices.len(), buf.indices.len());
        let c = line.color.0;
        let ok = catch_unwind(AssertUnwindSafe(|| {
            let mut out = Budgeted {
                inner: BuffersBuilder::new(&mut buf, |v: StrokeVertex| vertex(v.position(), c)),
                budget: &mut budget,
                cost: 1,
            };
            stroke.tessellate_path(&path, &opts, &mut out).is_ok()
        }))
        .unwrap_or_else(|_| {
            stroke = StrokeTessellator::new();
            false
        });
        if !ok {
            buf.vertices.truncate(v0);
            buf.indices.truncate(i0);
        }
    }
    TileMesh {
        vertices: buf.vertices,
        indices: buf.indices,
        draws: Vec::new(),
    }
}

/// Wraps a geometry builder and refuses vertices once the shared budget is
/// spent. lyon then aborts the path with `TooManyVertices` instead of doing
/// the rest of the work.
struct Budgeted<'b, B> {
    inner: B,
    budget: &'b mut Budget,
    /// Work units charged per vertex.
    cost: u64,
}

impl<B> Budgeted<'_, B> {
    fn spend(&mut self) -> Result<(), GeometryBuilderError> {
        let b = &mut *self.budget;
        if b.vertices == 0 || b.work < self.cost {
            // Leave nothing behind, so the tile loop stops here.
            b.vertices = 0;
            b.work = 0;
            return Err(GeometryBuilderError::TooManyVertices);
        }
        b.vertices -= 1;
        b.work -= self.cost;
        Ok(())
    }
}

impl<B: GeometryBuilder> GeometryBuilder for Budgeted<'_, B> {
    fn begin_geometry(&mut self) {
        self.inner.begin_geometry();
    }
    fn end_geometry(&mut self) {
        self.inner.end_geometry();
    }
    fn add_triangle(&mut self, a: VertexId, b: VertexId, c: VertexId) {
        self.inner.add_triangle(a, b, c);
    }
    fn abort_geometry(&mut self) {
        self.inner.abort_geometry();
    }
}

impl<B: FillGeometryBuilder> FillGeometryBuilder for Budgeted<'_, B> {
    fn add_fill_vertex(&mut self, v: FillVertex) -> Result<VertexId, GeometryBuilderError> {
        self.spend()?;
        self.inner.add_fill_vertex(v)
    }
}

impl<B: StrokeGeometryBuilder> StrokeGeometryBuilder for Budgeted<'_, B> {
    fn add_stroke_vertex(&mut self, v: StrokeVertex) -> Result<VertexId, GeometryBuilderError> {
        self.spend()?;
        self.inner.add_stroke_vertex(v)
    }
}

fn vertex(p: lyon_tessellation::math::Point, color: [u8; 4]) -> Vertex {
    Vertex {
        pos: [p.x, p.y],
        color,
    }
}

/// `2^e` for a small signed exponent.
fn exp2i(e: i32) -> f32 {
    2f32.powi(e.clamp(-32, 32))
}

fn clamp_point(p: [i32; 2], scale: f32) -> [f32; 2] {
    let c = |v: i32| (v as f32 * scale).clamp(-CLAMP_MARGIN, MESH_EXTENT + CLAMP_MARGIN);
    [c(p[0]), c(p[1])]
}

/// Clamped points with consecutive duplicates removed.
fn clean(points: &[[i32; 2]], scale: f32) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = Vec::with_capacity(points.len());
    for &p in points {
        let q = clamp_point(p, scale);
        if out.last() != Some(&q) {
            out.push(q);
        }
    }
    out
}

/// Twice the signed area of a closed ring.
fn ring_area2(r: &[[f32; 2]]) -> f64 {
    let n = r.len();
    (0..n)
        .map(|i| {
            let (a, b) = (r[i], r[(i + 1) % n]);
            f64::from(a[0]) * f64::from(b[1]) - f64::from(b[0]) * f64::from(a[1])
        })
        .sum()
}

fn usable_ring(points: &[[i32; 2]], scale: f32) -> Option<Vec<[f32; 2]>> {
    let mut r = clean(points, scale);
    if r.len() > 1 && r.first() == r.last() {
        r.pop();
    }
    (r.len() >= 3 && ring_area2(&r) != 0.0).then_some(r)
}

fn add_polyline(b: &mut lyon_tessellation::path::path::Builder, pts: &[[f32; 2]], close: bool) {
    let (first, rest) = pts.split_first().expect("caller checks length");
    b.begin(point(first[0], first[1]));
    for p in rest {
        b.line_to(point(p[0], p[1]));
    }
    b.end(close);
}

/// Builds the lyon path for `g`, or `None` if nothing drawable is left.
/// With `fill`, only polygons count; otherwise lines and polygon outlines are
/// stroked.
///
/// Also returns the work charged per emitted vertex: for a fill, the sweep
/// width (see [`sweep_width`]); for a stroke, 1.
fn build_path(g: &Geometry, scale: f32, fill: bool) -> Option<(Path, u64)> {
    let mut b = Path::builder();
    let mut any = false;
    // Edge y-ranges of the closed rings, for the sweep width.
    let mut spans: Vec<(f32, f32)> = Vec::new();
    let mut add_ring = |b: &mut lyon_tessellation::path::path::Builder, r: &[[f32; 2]]| {
        add_polyline(b, r, true);
        for (i, p) in r.iter().enumerate() {
            let q = r[(i + 1) % r.len()];
            spans.push((p[1].min(q[1]), p[1].max(q[1])));
        }
    };
    match g {
        Geometry::Points(_) => return None,
        Geometry::Lines(lines) => {
            if fill {
                return None;
            }
            for l in lines {
                let pts = clean(l, scale);
                if pts.len() >= 2 {
                    add_polyline(&mut b, &pts, false);
                    any = true;
                }
            }
        }
        Geometry::Polygons(polys) => {
            for poly in polys {
                // A polygon whose exterior is unusable is skipped with its holes.
                let Some(ext) = usable_ring(&poly.exterior, scale) else {
                    continue;
                };
                add_ring(&mut b, &ext);
                any = true;
                for h in &poly.holes {
                    if let Some(h) = usable_ring(h, scale) {
                        add_ring(&mut b, &h);
                    }
                }
            }
        }
    }
    let cost = if fill { sweep_width(&mut spans) } else { 1 };
    any.then(|| (b.build(), cost))
}

/// The most edges any horizontal line crosses (touching counts), at least 1.
///
/// lyon's fill tessellator sweeps a horizontal line down the path, and at
/// every event (each emitted vertex) it scans its active edges, which are
/// never more than this. So `vertices * sweep_width` bounds the fill work.
/// Self-intersections do not raise it: lyon splits an edge at a crossing and
/// keeps one piece active. Sorting the spans costs `O(E log E)`, once.
fn sweep_width(spans: &mut [(f32, f32)]) -> u64 {
    let mut events: Vec<(f32, i32)> = Vec::with_capacity(spans.len() * 2);
    for &(lo, hi) in spans.iter() {
        events.push((lo, 1));
        events.push((hi, -1));
    }
    // Starts before ends at the same y, so touching edges overlap.
    events.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
    let (mut cur, mut max) = (0i64, 1i64);
    for (_, d) in events {
        cur += i64::from(d);
        max = max.max(cur);
    }
    max as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::mvt::{Feature, GeomType, Geometry, Layer, Polygon, Value, encode_geometry};

    fn feature(kind: GeomType, tags: Vec<u32>, g: &Geometry) -> Feature {
        Feature {
            id: None,
            kind,
            tags,
            geometry: encode_geometry(g),
        }
    }

    fn poly(ring: &[[i32; 2]]) -> Geometry {
        Geometry::Polygons(vec![Polygon {
            exterior: ring.to_vec(),
            holes: vec![],
        }])
    }

    #[test]
    fn tessellate_skips_degenerate_geometry() {
        let water = Layer {
            name: "water".into(),
            extent: 4096,
            keys: vec![],
            values: vec![],
            features: vec![
                // Two-point ring.
                feature(GeomType::Polygon, vec![], &poly(&[[0, 0], [100, 100]])),
                // Zero-area polygon (collinear points).
                feature(
                    GeomType::Polygon,
                    vec![],
                    &poly(&[[0, 0], [100, 100], [200, 200]]),
                ),
            ],
        };
        let roads = Layer {
            name: "transportation".into(),
            extent: 4096,
            keys: vec!["class".into()],
            values: vec![Value::String("motorway".into())],
            features: vec![
                // Zero-length line.
                feature(
                    GeomType::LineString,
                    vec![0, 0],
                    &Geometry::Lines(vec![vec![[50, 50], [50, 50], [50, 50]]]),
                ),
                // Coordinates far outside the extent.
                feature(
                    GeomType::LineString,
                    vec![0, 0],
                    &Geometry::Lines(vec![vec![[-100_000, -100_000], [100_000, 100_000]]]),
                ),
            ],
        };
        let degenerate = Tile {
            layers: vec![water.clone(), roads.clone()],
        };
        let style = Style::day();
        let mesh = tessellate_tile(&degenerate, &style, 14, 14, 1.0);
        // Water (order 3) had only degenerate rings: nothing drawn for it.
        assert!(mesh.draws.iter().all(|d| d.order != 3));
        for &i in &mesh.indices {
            assert!((i as usize) < mesh.vertices.len());
        }
        for v in &mesh.vertices {
            assert!(v.pos[0].is_finite() && v.pos[1].is_finite());
            assert!(v.pos[0].abs() <= 8.0 * MESH_EXTENT && v.pos[1].abs() <= 8.0 * MESH_EXTENT);
        }

        // A valid square in the same tile still produces triangles.
        let mut water_ok = water;
        water_ok.features.push(feature(
            GeomType::Polygon,
            vec![],
            &poly(&[[0, 0], [1000, 0], [1000, 1000], [0, 1000]]),
        ));
        let tile = Tile {
            layers: vec![water_ok, roads],
        };
        let mesh = tessellate_tile(&tile, &style, 14, 14, 1.0);
        assert!(mesh.indices.len() >= 6, "valid square lost");
        assert_eq!(mesh.indices.len() % 3, 0);
        assert!(!mesh.draws.is_empty());
    }

    /// A `{n/k}` star: every edge crosses most others, so an unbounded fill
    /// tessellation emits millions of vertices.
    fn star(n: usize, k: usize) -> Vec<[i32; 2]> {
        (0..n)
            .map(|i| {
                let a = ((i * k) % n) as f64 * core::f64::consts::TAU / n as f64;
                [
                    2048 + (2000.0 * a.cos()) as i32,
                    2048 + (2000.0 * a.sin()) as i32,
                ]
            })
            .collect()
    }

    /// A valid (simple) polygon whose `teeth` tall spikes are all crossed by
    /// one horizontal line: every edge is active at once in lyon's sweep.
    fn comb(teeth: i32) -> Vec<[i32; 2]> {
        let mut ring = vec![[0, 0]];
        for t in 0..teeth {
            ring.push([2 * t + 1, 4000]);
            ring.push([2 * t + 2, 0]);
        }
        ring.push([2 * teeth + 2, -10]);
        ring.push([0, -10]);
        // MVT exteriors wind clockwise in tile space (positive area, y down).
        ring.reverse();
        ring
    }

    fn one_feature_layer(name: &str, extent: u32, g: &Geometry, kind: GeomType) -> Layer {
        Layer {
            name: name.into(),
            extent,
            keys: vec!["class".into()],
            values: vec![Value::String("motorway".into())],
            features: vec![feature(kind, vec![0, 0], g)],
        }
    }

    /// Generous because debug builds of lyon are slow. Unbounded, the star
    /// below takes minutes in a debug build and the comb about 13 s in
    /// release.
    const HOSTILE_TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

    fn assert_hostile_dropped(hostile: Layer) {
        let square = poly(&[[0, 0], [1000, 0], [1000, 1000], [0, 1000]]);
        let road = Geometry::Lines(vec![vec![[0, 2048], [4096, 2048]]]);
        let tile = Tile {
            layers: vec![
                hostile,
                // Landcover (order 0) is drawn before water (order 3)...
                one_feature_layer("landcover", 4096, &square, GeomType::Polygon),
                // ...and roads (order 15) after it.
                one_feature_layer("transportation", 4096, &road, GeomType::LineString),
            ],
        };
        let start = std::time::Instant::now();
        let mesh = tessellate_tile(&tile, &Style::day(), 14, 14, 1.0);
        let elapsed = start.elapsed();
        assert!(elapsed < HOSTILE_TIME_LIMIT, "{elapsed:?}");
        assert!(mesh.vertices.len() <= TILE_VERTEX_BUDGET);
        // The hostile feature ran a budget out and was dropped with
        // everything after it; the landcover square before it survives whole.
        let orders: Vec<i16> = mesh.draws.iter().map(|d| d.order).collect();
        assert_eq!(orders, vec![0]);
        assert!(mesh.indices.len() >= 6);
        for &i in &mesh.indices {
            assert!((i as usize) < mesh.vertices.len());
        }
    }

    #[test]
    fn self_intersecting_star_is_bounded() {
        let star = poly(&star(3001, 1499));
        assert_hostile_dropped(one_feature_layer("water", 4096, &star, GeomType::Polygon));
    }

    #[test]
    fn comb_is_bounded() {
        // 60,000 teeth, scaled down into the tile.
        let comb = poly(&comb(60_000));
        assert_hostile_dropped(one_feature_layer(
            "water",
            4096 * 32,
            &comb,
            GeomType::Polygon,
        ));
    }

    #[test]
    fn sweep_width_counts_overlapping_spans() {
        assert_eq!(sweep_width(&mut []), 1);
        // Touching spans overlap; disjoint ones don't.
        assert_eq!(sweep_width(&mut [(0.0, 1.0), (1.0, 2.0)]), 2);
        assert_eq!(sweep_width(&mut [(0.0, 1.0), (2.0, 3.0)]), 1);
        assert_eq!(
            sweep_width(&mut [(0.0, 10.0), (1.0, 2.0), (3.0, 4.0), (1.5, 3.5)]),
            3
        );
    }

    /// Checks the budgets keep at least 4x headroom over the real data they
    /// were tuned on. Needs the (untracked) `data/puy-de-dome.brumiepack`,
    /// built with `scripts/build-puy-de-dome.sh` and the dev key. Run with
    /// `cargo test --release -p brumie-render-wgpu -- --ignored`.
    #[test]
    #[ignore]
    fn budgets_have_headroom_on_real_data() {
        use brumie_core::geo::{TileId, project, tile_containing};
        use brumie_core::pack::{Pack, PublicKey, SectionKind};
        use brumie_core::pmtiles::PmTiles;
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../");
        let bytes = std::fs::read(format!("{root}data/puy-de-dome.brumiepack")).unwrap();
        let dev: [u8; 32] = std::fs::read(format!("{root}testdata/dev.pub"))
            .unwrap()
            .try_into()
            .unwrap();
        let pack = Pack::open(&bytes, &[(0, PublicKey(dev))]).unwrap();
        let pm = PmTiles::open(pack.section(SectionKind::MapTiles).unwrap()).unwrap();
        let h = pm.header().clone();
        let style = Style::day();
        let (mut max_vertices, mut max_work) = (0usize, 0u64);
        for z in h.min_zoom..=h.max_zoom {
            let a = tile_containing(project(h.bounds.0), z);
            let b = tile_containing(project(h.bounds.1), z);
            for x in a.x.min(b.x)..=a.x.max(b.x) {
                for y in a.y.min(b.y)..=a.y.max(b.y) {
                    let Ok(Some(raw)) = pm.tile(TileId { z, x, y }) else {
                        continue;
                    };
                    let tile = brumie_core::mvt::decode(&raw).unwrap();
                    // At its own zoom and one past it (overzoom adds detail).
                    for zs in [z, z + 1] {
                        let mut budget = Budget {
                            vertices: usize::MAX,
                            work: u64::MAX,
                        };
                        let mesh = tessellate_budgeted(&tile, &style, zs, z, 1.0, &mut budget);
                        max_vertices = max_vertices.max(mesh.vertices.len());
                        max_work = max_work.max(u64::MAX - budget.work);
                    }
                }
            }
        }
        eprintln!("densest tile: {max_vertices} vertices, {max_work} work units");
        assert!(max_vertices * 4 <= TILE_VERTEX_BUDGET);
        assert!(max_work * 4 <= TILE_WORK_BUDGET);
    }

    #[test]
    fn draws_sorted_by_order() {
        let mk = |name: &str, g: Geometry, kind| Layer {
            name: name.into(),
            extent: 4096,
            keys: vec!["class".into()],
            values: vec![Value::String("motorway".into())],
            features: vec![feature(kind, vec![0, 0], &g)],
        };
        let square = poly(&[[0, 0], [1000, 0], [1000, 1000], [0, 1000]]);
        let tile = Tile {
            layers: vec![
                mk(
                    "transportation",
                    Geometry::Lines(vec![vec![[0, 0], [4096, 4096]]]),
                    GeomType::LineString,
                ),
                mk("water", square.clone(), GeomType::Polygon),
                mk("landcover", square, GeomType::Polygon),
            ],
        };
        let mesh = tessellate_tile(&tile, &Style::day(), 14, 14, 1.0);
        let orders: Vec<i16> = mesh.draws.iter().map(|d| d.order).collect();
        // Motorway: casing 25 under fill 35.
        assert_eq!(orders, vec![0, 3, 25, 35]);
        for w in mesh.draws.windows(2) {
            assert_eq!(w[0].indices.end, w[1].indices.start);
        }
    }

    #[test]
    fn tolerance_is_in_device_px() {
        // Round joins and caps are flattened to the tolerance.
        let tile = Tile {
            layers: vec![Layer {
                name: "transportation".into(),
                extent: 4096,
                keys: vec!["class".into()],
                values: vec![Value::String("motorway".into())],
                features: vec![feature(
                    GeomType::LineString,
                    vec![0, 0],
                    &Geometry::Lines(vec![vec![[0, 500], [2000, 1500], [500, 3000]]]),
                )],
            }],
        };
        let at = |ratio| {
            tessellate_tile(&tile, &Style::day(), 14, 14, ratio)
                .vertices
                .len()
        };
        let (one, three) = (at(1.0), at(3.0));
        assert!(three > one, "{three} vertices at 3 vs {one} at 1");
        // Bad ratios count as 1.
        assert_eq!(at(f32::NAN), one);
        assert_eq!(at(-2.0), one);
        assert_eq!(at(0.0), one);
    }

    #[test]
    fn line_width_keeps_pixels_when_overzoomed() {
        let line = |len| Tile {
            layers: vec![Layer {
                name: "transportation".into(),
                extent: 4096,
                keys: vec!["class".into()],
                values: vec![Value::String("motorway".into())],
                features: vec![feature(
                    GeomType::LineString,
                    vec![0, 0],
                    &Geometry::Lines(vec![vec![[0, 2048], [len, 2048]]]),
                )],
            }],
        };
        let half_width = |m: &TileMesh| {
            m.vertices
                .iter()
                .map(|v| (v.pos[1] - 2048.0).abs())
                .fold(0.0f32, f32::max)
        };
        // The widest stroke is the motorway casing: 8.5 px at style zoom 14,
        // 8.5 * 4096 / 256 = 136 units wide at the tile's zoom.
        let same = tessellate_tile(&line(4096), &Style::day(), 14, 14, 1.0);
        assert!(
            (half_width(&same) - 68.0).abs() < 0.5,
            "{}",
            half_width(&same)
        );
        // Style zoom 15 is two levels past the tile: casing 10 px, so 40 units
        // wide (4 units per px).
        let over = tessellate_tile(&line(4096), &Style::day(), 15, 13, 1.0);
        assert!(
            (half_width(&over) - 20.0).abs() < 0.5,
            "{}",
            half_width(&over)
        );
    }

    fn cam256() -> Camera {
        Camera {
            center: WorldPoint { x: 0.5, y: 0.5 },
            zoom: 12.0,
            width: 256,
            height: 256,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        }
    }

    #[test]
    fn overlay_width_follows_pixel_ratio() {
        let spread = |ratio: f64| {
            let camera = Camera {
                pixel_ratio: ratio,
                ..cam256()
            };
            let l = line_px(&camera, &[[20.0, 100.0], [200.0, 100.0]], 6.0);
            let m = tessellate_overlay(&[l], &camera);
            let ys = m.vertices.iter().map(|v| v.pos[1]);
            ys.clone().fold(f32::MIN, f32::max) - ys.fold(f32::MAX, f32::min)
        };
        assert!((spread(1.0) - 6.0).abs() < 0.2, "{}", spread(1.0));
        assert!((spread(2.0) - 12.0).abs() < 0.2, "{}", spread(2.0));
        assert_eq!(spread(f64::NAN), spread(1.0));
    }

    fn line_px(camera: &Camera, pts: &[[f32; 2]], width_px: f32) -> OverlayLine {
        OverlayLine {
            points: pts
                .iter()
                .map(|&p| camera.screen_to_world(p).unwrap())
                .collect(),
            color: Rgba([139, 92, 246, 255]),
            width_px,
            casing: None,
            avoid_labels: false,
        }
    }

    /// `n` points alternating between two on-screen spots.
    fn zigzag(camera: &Camera, n: usize, width_px: f32) -> OverlayLine {
        let pts: Vec<[f32; 2]> = (0..n)
            .map(|i| {
                if i % 2 == 0 {
                    [10.0, 10.0]
                } else {
                    [200.0, 10.0]
                }
            })
            .collect();
        line_px(camera, &pts, width_px)
    }

    fn count(runs: &[Vec<Vec<[f32; 2]>>]) -> Vec<usize> {
        runs.iter().map(|l| l.iter().map(Vec::len).sum()).collect()
    }

    #[test]
    fn overlay_points_capped() {
        let camera = cam256();
        let lines = vec![zigzag(&camera, 200_000, 8.0)];
        assert_eq!(
            count(&overlay_ground_points(&lines, &camera)),
            [MAX_OVERLAY_POINTS]
        );
        let mesh = tessellate_overlay(&lines, &camera);
        assert!(!mesh.indices.is_empty());
        assert!(mesh.vertices.len() <= OVERLAY_VERTEX_BUDGET);
    }

    #[test]
    fn overlay_drops_close_points_and_degenerate_lines() {
        let camera = cam256();
        let line = |pts: &[[f32; 2]]| line_px(&camera, pts, 4.0);
        let mut nan = line(&[[10.0, 10.0], [50.0, 10.0]]);
        nan.points[0].x = f64::NAN;
        let lines = [
            // 0.5 px (dropped) and 2.0 px (kept) from the previous point.
            line(&[[10.0, 10.0], [10.5, 10.0], [12.0, 10.0], [50.0, 10.0]]),
            line(&[[10.0, 10.0], [10.4, 10.0]]),
            nan,
        ];
        let s = overlay_ground_points(&lines, &camera);
        assert_eq!(count(&s), [3, 0, 0]);
    }

    #[test]
    fn overlay_clips_far_segment_keeping_slope() {
        let camera = cam256();
        // y = 128 - 0.25 (x - 128), from far left to far right.
        let y = |x: f32| 128.0 - 0.25 * (x - 128.0);
        let l = line_px(&camera, &[[-2.0e5, y(-2.0e5)], [2.0e5, y(2.0e5)]], 4.0);
        let s = overlay_ground_points(&[l], &camera);
        assert_eq!(s[0].len(), 1);
        let run = &s[0][0];
        assert_eq!(run.len(), 2);
        let slope = (run[1][1] - run[0][1]) / (run[1][0] - run[0][0]);
        assert!((slope + 0.25).abs() < 2e-3, "slope {slope}");
        // Local px: screen px minus the screen center (128, 128).
        let at_center = run[0][1] + slope * (0.0 - run[0][0]);
        assert!(at_center.abs() < 0.5, "y at the center: {at_center}");
        assert!(run[0][0] > -136.0 && run[1][0] < 136.0);
    }

    #[test]
    fn casing_draws_under_its_line() {
        let camera = cam256();
        let mut line = line_px(&camera, &[[40.0, 100.0], [200.0, 100.0]], 8.0);
        line.color = Rgba([10, 20, 30, 255]);
        let plain = tessellate_overlay(core::slice::from_ref(&line), &camera);
        let casing = Casing {
            color: Rgba([200, 210, 220, 255]),
            width_px: 14.0,
        };
        line.casing = Some(casing);
        let mesh = tessellate_overlay(&[line.clone()], &camera);
        let rows = |color: Rgba| {
            let ys: Vec<f32> = mesh
                .vertices
                .iter()
                .filter(|v| v.color == color.0)
                .map(|v| v.pos[1])
                .collect();
            let min = ys.iter().copied().fold(f32::MAX, f32::min);
            let max = ys.iter().copied().fold(f32::MIN, f32::max);
            (
                max - min,
                mesh.vertices.iter().position(|v| v.color == color.0),
            )
        };
        let (casing_w, casing_first) = rows(casing.color);
        let (line_w, line_first) = rows(line.color);
        assert!((casing_w - 14.0).abs() < 0.2, "casing {casing_w}");
        assert!((line_w - 8.0).abs() < 0.2, "line {line_w}");
        assert!(casing_first.unwrap() < line_first.unwrap());
        // The line's own triangles are what they were without a casing.
        let n = plain.vertices.len();
        assert_eq!(
            &mesh.vertices[mesh.vertices.len() - n..],
            &plain.vertices[..]
        );
    }

    #[test]
    fn a_casing_goes_under_the_next_line_too() {
        let camera = cam256();
        let mut a = line_px(&camera, &[[40.0, 100.0], [200.0, 100.0]], 8.0);
        a.casing = Some(Casing {
            color: Rgba([1, 2, 3, 255]),
            width_px: 14.0,
        });
        let mut b = line_px(&camera, &[[40.0, 120.0], [200.0, 120.0]], 8.0);
        b.color = Rgba([9, 9, 9, 255]);
        let mesh = tessellate_overlay(&[a, b], &camera);
        let first_b = mesh.vertices.iter().position(|v| v.color == [9, 9, 9, 255]);
        let casing_a = mesh
            .vertices
            .iter()
            .rposition(|v| v.color == [1, 2, 3, 255]);
        assert!(casing_a.unwrap() < first_b.unwrap());
    }

    #[test]
    fn ground_lines_behind_the_camera_are_clipped() {
        let camera = Camera {
            width: 400,
            height: 800,
            pitch_deg: 60.0,
            bearing_deg: 20.0,
            ..cam256()
        };
        let h = f64::from(camera.height);
        let (cb, sb) = (
            camera.effective_bearing().to_radians().cos(),
            camera.effective_bearing().to_radians().sin(),
        );
        let at0 = camera.world_to_local(camera.center);
        let at1 = camera.world_to_local(WorldPoint {
            x: camera.center.x + 1.0,
            ..camera.center
        });
        let scale = at1[0] - at0[0];
        // Straight along the view direction: `ahead` screen heights up.
        let at = |ahead: f64| WorldPoint {
            x: camera.center.x + (ahead * h * sb) / scale,
            y: camera.center.y - (ahead * h * cb) / scale,
        };
        for casing in [
            None,
            Some(Casing {
                color: Rgba([1, 2, 3, 255]),
                width_px: 40.0,
            }),
        ] {
            let line = OverlayLine {
                points: vec![at(-5.0), at(2.0)],
                color: Rgba([139, 92, 246, 255]),
                width_px: 20.0,
                casing,
                avoid_labels: false,
            };
            let mesh = tessellate_overlay(&[line], &camera);
            assert!(!mesh.vertices.is_empty());
            assert_eq!(
                mesh.vertices.iter().any(|v| v.color == [1, 2, 3, 255]),
                casing.is_some()
            );
            let m = camera.local_to_clip();
            for v in &mesh.vertices {
                let (x, y) = (f64::from(v.pos[0]), f64::from(v.pos[1]));
                let w = m[0][2] * x + m[1][2] * y + m[2][2];
                assert!(w > MIN_DEPTH, "depth {w}");
            }
        }
    }

    #[test]
    fn ground_overlay_stays_in_front_of_the_camera() {
        // Lines reaching 5 screen heights behind the center, at every
        // bearing: no vertex may come near the camera plane, so nothing
        // spikes across the screen.
        for (width, height, ratio) in [(256, 512, 1.0), (1080, 2400, 3.0), (2400, 1080, 2.0)] {
            for pitch in [30.0, 50.0, 60.0] {
                for step in 0..24 {
                    let camera = Camera {
                        width,
                        height,
                        pixel_ratio: ratio,
                        bearing_deg: f64::from(step) * 15.0,
                        pitch_deg: pitch,
                        ..cam256()
                    };
                    let at0 = camera.world_to_local(camera.center);
                    let at1 = camera.world_to_local(WorldPoint {
                        x: camera.center.x + 1.0,
                        ..camera.center
                    });
                    let scale = at1[0] - at0[0];
                    let (cb, sb) = (
                        camera.effective_bearing().to_radians().cos(),
                        camera.effective_bearing().to_radians().sin(),
                    );
                    let h = f64::from(height);
                    // (right, down) in screen heights, turned with the view.
                    let at = |x: f64, y: f64| {
                        let (x, y) = (x * h, y * h);
                        WorldPoint {
                            x: camera.center.x + (x * cb - y * sb) / scale,
                            y: camera.center.y + (x * sb + y * cb) / scale,
                        }
                    };
                    let line = |points, width_px| OverlayLine {
                        points,
                        color: Rgba([139, 92, 246, 255]),
                        width_px,
                        casing: None,
                        avoid_labels: false,
                    };
                    let lines = [
                        line(vec![at(0.0, 5.0), at(0.0, -2.0)], 12.0),
                        line(vec![at(-5.0, 3.0), at(5.0, 3.0), at(0.2, -1.0)], 64.0),
                        line(vec![at(-4.0, -2.0), at(4.0, 5.0)], 256.0),
                    ];
                    let mesh = tessellate_overlay(&lines, &camera);
                    assert!(!mesh.vertices.is_empty(), "pitch {pitch}, step {step}");
                    let m = camera.local_to_clip();
                    let min_w = mesh
                        .vertices
                        .iter()
                        .map(|v| {
                            let (x, y) = (f64::from(v.pos[0]), f64::from(v.pos[1]));
                            m[0][2] * x + m[1][2] * y + m[2][2]
                        })
                        .fold(f64::MAX, f64::min);
                    assert!(
                        min_w > MIN_DEPTH,
                        "pitch {pitch}, bearing step {step}: depth {min_w}"
                    );
                }
            }
        }
    }

    #[test]
    fn overlay_phantom_crossing_is_not_drawn() {
        let camera = cam256();
        // The true crossing of x = 0 is at y ~ -636: off-screen.
        let l = line_px(&camera, &[[-1.0e6, 1000.0], [1.0e5, -800.0]], 4.0);
        let mesh = tessellate_overlay(&[l], &camera);
        assert!(mesh.vertices.is_empty() && mesh.indices.is_empty());
    }

    #[test]
    fn overlay_line_leaving_and_reentering_gives_runs() {
        let camera = cam256();
        let l = line_px(
            &camera,
            &[
                [10.0, 10.0],
                [100.0, 10.0],
                [100.0, -500.0],
                [200.0, -500.0],
                [200.0, 100.0],
            ],
            4.0,
        );
        let s = overlay_ground_points(&[l], &camera);
        assert_eq!(s[0].len(), 2);
    }

    /// A line that leaves and re-enters the viewport `n` times: `n` runs.
    fn many_runs(camera: &Camera, n: usize) -> OverlayLine {
        let mut pts = Vec::new();
        for _ in 0..n {
            pts.extend([[10.0, 10.0], [100.0, 10.0], [100.0, -500.0], [10.0, -500.0]]);
        }
        line_px(camera, &pts, 4.0)
    }

    #[test]
    fn overlay_runs_are_capped_and_later_lines_kept() {
        let camera = cam256();
        let lines = vec![many_runs(&camera, 3000), zigzag(&camera, 5, 8.0)];
        let s = overlay_ground_points(&lines, &camera);
        assert_eq!(s[1].len(), 1);
        assert_eq!(s[1][0].len(), 5);
        assert_eq!(s[0].len(), MAX_OVERLAY_RUNS - 1);
        let mesh = tessellate_overlay(&lines, &camera);
        assert!(mesh.vertices.len() <= OVERLAY_VERTEX_BUDGET);
        let last_only = tessellate_overlay(&lines[1..], &camera);
        let tail = &mesh.vertices[mesh.vertices.len() - last_only.vertices.len()..];
        assert_eq!(tail, &last_only.vertices[..]);
    }

    #[test]
    fn overlay_bad_width_lines_use_no_cap() {
        let camera = cam256();
        let mut lines = vec![zigzag(&camera, 10, 8.0)];
        for w in [f32::NAN, 0.0, -3.0, f32::INFINITY] {
            lines.push(zigzag(&camera, MAX_OVERLAY_POINTS, w));
        }
        let s = overlay_ground_points(&lines, &camera);
        assert_eq!(count(&s), [10, 0, 0, 0, 0]);
    }

    #[test]
    fn overlay_last_line_keeps_its_points_over_the_cap() {
        let camera = cam256();
        let lines = vec![
            zigzag(&camera, MAX_OVERLAY_POINTS, 8.0),
            zigzag(&camera, 3, 8.0),
        ];
        let s = overlay_ground_points(&lines, &camera);
        assert_eq!(count(&s), [MAX_OVERLAY_POINTS - 3, 3]);
        let last_only = tessellate_overlay(&lines[1..], &camera);
        let both = tessellate_overlay(&lines, &camera);
        // The selected route's triangles are the tail of the mesh.
        assert!(both.indices.len() > last_only.indices.len());
        assert!(both.vertices.len() <= OVERLAY_VERTEX_BUDGET);
        let tail = &both.vertices[both.vertices.len() - last_only.vertices.len()..];
        assert_eq!(tail, &last_only.vertices[..]);
    }
}
