// SPDX-License-Identifier: GPL-3.0-or-later
//! Turns decoded MVT tiles into triangle meshes with lyon.

use brumie_core::mvt::{Feature, Geometry, Layer, Tile, decode_geometry};
use brumie_core::style::{Paint, Style};
use core::ops::Range;
use lyon_tessellation::geom::point;
use lyon_tessellation::path::Path;
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, LineCap, LineJoin,
    StrokeOptions, StrokeTessellator, StrokeVertex, VertexBuffers,
};

/// Mesh coordinate space: every layer is rescaled to this extent, so one
/// tile transform fits all layers.
pub const MESH_EXTENT: f32 = 4096.0;

/// Coordinates are clamped to `[-CLAMP_MARGIN, MESH_EXTENT + CLAMP_MARGIN]`.
/// Real tiles stay within a small buffer around the extent; anything further
/// out is garbage we only need to survive.
const CLAMP_MARGIN: f32 = 4.0 * MESH_EXTENT;

/// Curve flattening tolerance, in screen pixels.
const TOLERANCE_PX: f32 = 0.25;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    /// Position in tile units, `0..MESH_EXTENT` inside the tile.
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
/// fails to tessellate is dropped without affecting the rest of the tile.
pub fn tessellate_tile(tile: &Tile, style: &Style, style_zoom: u8, tile_zoom: u8) -> TileMesh {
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
    let tolerance = TOLERANCE_PX * units_per_px;

    let mut buf: VertexBuffers<Vertex, u32> = VertexBuffers::new();
    let mut draws: Vec<DrawRange> = Vec::new();
    let mut fill = FillTessellator::new();
    let mut stroke = StrokeTessellator::new();
    for job in &jobs {
        let Ok(geometry) = decode_geometry(job.feature.kind, &job.feature.geometry) else {
            continue;
        };
        if job.layer.extent == 0 {
            continue;
        }
        let scale = MESH_EXTENT / job.layer.extent as f32;
        let Some(path) = build_path(&geometry, scale, matches!(job.paint, Paint::Fill(_))) else {
            continue;
        };
        let (v0, i0) = (buf.vertices.len(), buf.indices.len());
        let ok = match job.paint {
            Paint::Fill(color) => {
                let opts = FillOptions::tolerance(tolerance).with_fill_rule(FillRule::NonZero);
                let c = color.0;
                fill.tessellate_path(
                    &path,
                    &opts,
                    &mut BuffersBuilder::new(&mut buf, |v: FillVertex| vertex(v.position(), c)),
                )
                .is_ok()
            }
            Paint::Line { color, width_px } => {
                let width = width_px * units_per_px;
                if !(width.is_finite() && width > 0.0) {
                    continue;
                }
                let opts = StrokeOptions::tolerance(tolerance)
                    .with_line_width(width)
                    .with_line_join(LineJoin::Round)
                    .with_line_cap(LineCap::Round);
                let c = color.0;
                stroke
                    .tessellate_path(
                        &path,
                        &opts,
                        &mut BuffersBuilder::new(&mut buf, |v: StrokeVertex| {
                            vertex(v.position(), c)
                        }),
                    )
                    .is_ok()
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
fn build_path(g: &Geometry, scale: f32, fill: bool) -> Option<Path> {
    let mut b = Path::builder();
    let mut any = false;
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
                add_polyline(&mut b, &ext, true);
                any = true;
                for h in &poly.holes {
                    if let Some(h) = usable_ring(h, scale) {
                        add_polyline(&mut b, &h, true);
                    }
                }
            }
        }
    }
    any.then(|| b.build())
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
        let mesh = tessellate_tile(&degenerate, &style, 14, 14);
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
        let mesh = tessellate_tile(&tile, &style, 14, 14);
        assert!(mesh.indices.len() >= 6, "valid square lost");
        assert_eq!(mesh.indices.len() % 3, 0);
        assert!(!mesh.draws.is_empty());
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
        let mesh = tessellate_tile(&tile, &Style::day(), 14, 14);
        let orders: Vec<i16> = mesh.draws.iter().map(|d| d.order).collect();
        assert_eq!(orders, vec![0, 3, 15]);
        for w in mesh.draws.windows(2) {
            assert_eq!(w[0].indices.end, w[1].indices.start);
        }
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
        // Motorway is 5 px wide: 5 * 4096 / 256 = 80 units at the tile's zoom.
        let same = tessellate_tile(&line(4096), &Style::day(), 14, 14);
        assert!(
            (half_width(&same) - 40.0).abs() < 0.5,
            "{}",
            half_width(&same)
        );
        // Two zoom levels past the tile: a quarter of that in tile units.
        let over = tessellate_tile(&line(4096), &Style::day(), 15, 13);
        assert!(
            (half_width(&over) - 10.0).abs() < 0.5,
            "{}",
            half_width(&over)
        );
    }
}
