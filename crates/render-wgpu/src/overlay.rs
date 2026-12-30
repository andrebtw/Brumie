// SPDX-License-Identifier: GPL-3.0-or-later
//! The overlay the viewer or the phone app asks for, and the screen-space
//! meshes of its markers: the car's arrow puck and the destination pin.
//! Markers sit at a projected ground point and are not foreshortened.

use std::fmt;

use crate::tessellate::{OverlayLine, TileMesh, Vertex};
use brumie_core::geo::WorldPoint;
use brumie_core::style::{NAV_VIOLET, Rgba};
use brumie_core::view::Camera;
use lyon_tessellation::geom::point;
use lyon_tessellation::path::Path;
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillTessellator, FillVertex, LineJoin, StrokeOptions,
    StrokeTessellator, StrokeVertex, VertexBuffers,
};

/// The car: an arrow at a ground point, turned by its heading.
#[derive(Clone, Copy, PartialEq)]
pub struct Puck {
    pub pos: WorldPoint,
    /// Degrees clockwise from north.
    pub heading_deg: f32,
}

impl fmt::Debug for Puck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Puck")
            .field("pos", &format_args!("<hidden>"))
            .field("heading_deg", &self.heading_deg)
            .finish()
    }
}

/// Everything drawn above the map: ground lines (in order, the last on
/// top), then the pin, then the puck.
#[derive(Clone, PartialEq)]
pub struct MapOverlay {
    pub lines: Vec<OverlayLine>,
    pub puck: Option<Puck>,
    /// The destination.
    pub pin: Option<WorldPoint>,
    /// Fill of the puck and the pin (day or night navigation violet).
    pub nav_color: Rgba,
}

impl Default for MapOverlay {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            puck: None,
            pin: None,
            nav_color: NAV_VIOLET,
        }
    }
}

impl fmt::Debug for MapOverlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MapOverlay")
            .field("lines", &self.lines)
            .field("puck", &self.puck)
            .field("pin", &self.pin.map(|_| format_args!("<hidden>")))
            .finish()
    }
}

const WHITE: Rgba = Rgba([255, 255, 255, 255]);
/// Flattening tolerance, in device pixels.
const TOLERANCE_PX: f32 = 0.1;

/// Puck outline in logical px around the puck's point (y down): tip, right
/// wing, notch, left wing.
const PUCK: [[f32; 2]; 4] = [[0.0, -15.0], [12.0, 12.0], [0.0, 6.0], [-12.0, 12.0]];
const PUCK_BORDER_PX: f32 = 3.5;

const PIN_HALF_WIDTH_PX: f32 = 12.0;
/// Head center height above the tip.
const PIN_HEAD_PX: f32 = 21.0;
const PIN_BORDER_PX: f32 = 2.0;
const PIN_DOT_RADIUS_PX: f32 = 4.5;
const PIN_ARC_STEPS: usize = 28;

/// Adds `src` after `dst`, fixing indices.
pub(crate) fn append(dst: &mut TileMesh, src: TileMesh) {
    let base = dst.vertices.len() as u32;
    dst.vertices.extend(src.vertices);
    dst.indices
        .extend(src.indices.into_iter().map(|i| i + base));
}

fn polygon(points: &[[f32; 2]]) -> Path {
    let mut b = Path::builder();
    b.begin(point(points[0][0], points[0][1]));
    for p in &points[1..] {
        b.line_to(point(p[0], p[1]));
    }
    b.end(true);
    b.build()
}

/// A shape with a white border of `border` px outside it: the stroke of
/// twice that width underneath, the fill on top.
fn bordered(path: &Path, fill: Rgba, border: f32, out: &mut TileMesh) {
    let mut buf: VertexBuffers<Vertex, u32> = VertexBuffers::new();
    let stroke_opts = StrokeOptions::tolerance(TOLERANCE_PX)
        .with_line_width(border * 2.0)
        .with_line_join(LineJoin::Round);
    let _ = StrokeTessellator::new().tessellate_path(
        path,
        &stroke_opts,
        &mut BuffersBuilder::new(&mut buf, |v: StrokeVertex| Vertex {
            pos: [v.position().x, v.position().y],
            color: WHITE.0,
        }),
    );
    let _ = FillTessellator::new().tessellate_path(
        path,
        &FillOptions::tolerance(TOLERANCE_PX),
        &mut BuffersBuilder::new(&mut buf, |v: FillVertex| Vertex {
            pos: [v.position().x, v.position().y],
            color: fill.0,
        }),
    );
    append(
        out,
        TileMesh {
            vertices: buf.vertices,
            indices: buf.indices,
            draws: Vec::new(),
        },
    );
}

fn fill_only(path: &Path, color: Rgba, out: &mut TileMesh) {
    let mut buf: VertexBuffers<Vertex, u32> = VertexBuffers::new();
    let _ = FillTessellator::new().tessellate_path(
        path,
        &FillOptions::tolerance(TOLERANCE_PX),
        &mut BuffersBuilder::new(&mut buf, |v: FillVertex| Vertex {
            pos: [v.position().x, v.position().y],
            color: color.0,
        }),
    );
    append(
        out,
        TileMesh {
            vertices: buf.vertices,
            indices: buf.indices,
            draws: Vec::new(),
        },
    );
}

/// The puck of `p` in screen px, or an empty mesh when it is behind the
/// camera or not finite. The arrow is turned by `heading - bearing`, less what
/// a tilted map leans beside the screen center: on a road drawn straight up
/// the screen it points straight up.
pub(crate) fn puck_mesh(camera: &Camera, p: Puck, fill: Rgba) -> TileMesh {
    let mut mesh = TileMesh::default();
    let Some(at) = camera.world_to_screen(p.pos) else {
        return mesh;
    };
    let heading = if p.heading_deg.is_finite() {
        f64::from(p.heading_deg)
    } else {
        0.0
    };
    let upright = camera.effective_bearing() + camera.upright_offset_deg(f64::from(at[0]));
    let turn = ((heading - upright).to_radians()) as f32;
    let (s, c) = turn.sin_cos();
    let k = camera.effective_pixel_ratio() as f32;
    let pts = PUCK.map(|[x, y]| [at[0] + (x * c - y * s) * k, at[1] + (x * s + y * c) * k]);
    bordered(&polygon(&pts), fill, PUCK_BORDER_PX * k, &mut mesh);
    mesh
}

/// The pin at `p` in screen px (upright, tip at the point), or an empty mesh
/// when it is behind the camera.
pub(crate) fn pin_mesh(camera: &Camera, p: WorldPoint, fill: Rgba) -> TileMesh {
    let mut mesh = TileMesh::default();
    let Some(at) = camera.world_to_screen(p) else {
        return mesh;
    };
    let k = camera.effective_pixel_ratio() as f32;
    let (r, d) = (PIN_HALF_WIDTH_PX, PIN_HEAD_PX);
    // The tangents from the tip touch the head circle at `t` from its center.
    let len = (d * d - r * r).sqrt();
    let (sin_a, cos_a) = (r / d, len / d);
    let t = [len * sin_a, d - len * cos_a];
    let start = t[1].atan2(t[0]);
    // Over the top, from the right tangent point to the left one.
    let span = -(2.0 * core::f32::consts::PI - 2.0 * start);
    let to_screen = |x: f32, y: f32| [at[0] + x * k, at[1] + y * k];
    let mut pts = vec![to_screen(0.0, 0.0)];
    for i in 0..=PIN_ARC_STEPS {
        let a = start + span * i as f32 / PIN_ARC_STEPS as f32;
        pts.push(to_screen(r * a.cos(), -d + r * a.sin()));
    }
    bordered(&polygon(&pts), fill, PIN_BORDER_PX * k, &mut mesh);
    let dot: Vec<[f32; 2]> = (0..16)
        .map(|i| {
            let a = i as f32 / 16.0 * 2.0 * core::f32::consts::PI;
            to_screen(
                PIN_DOT_RADIUS_PX * a.cos(),
                -d + PIN_DOT_RADIUS_PX * a.sin(),
            )
        })
        .collect();
    fill_only(&polygon(&dot), WHITE, &mut mesh);
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::style::NAV_VIOLET_NIGHT;

    #[test]
    fn debug_hides_positions() {
        let p = WorldPoint {
            x: 0.123_456,
            y: 0.654_321,
        };
        let o = MapOverlay {
            lines: vec![OverlayLine {
                points: vec![p, p],
                color: NAV_VIOLET,
                width_px: 4.0,
                casing: None,
                avoid_labels: true,
            }],
            puck: Some(Puck {
                pos: p,
                heading_deg: 0.0,
            }),
            pin: Some(p),
            nav_color: NAV_VIOLET,
        };
        let s = format!("{o:?}");
        assert!(s.contains("<hidden>") && !s.contains("123456") && !s.contains("654321"));
    }

    fn camera(bearing: f64, pitch: f64) -> Camera {
        Camera {
            center: WorldPoint { x: 0.5, y: 0.5 },
            zoom: 16.0,
            width: 400,
            height: 800,
            pixel_ratio: 1.0,
            bearing_deg: bearing,
            pitch_deg: pitch,
        }
    }

    fn blue_vertices(mesh: &TileMesh) -> Vec<[f32; 2]> {
        mesh.vertices
            .iter()
            .filter(|v| v.color == NAV_VIOLET.0)
            .map(|v| v.pos)
            .collect()
    }

    #[test]
    fn puck_turns_with_heading_minus_bearing() {
        let cam = camera(90.0, 40.0);
        // On the screen's center line.
        let pos = WorldPoint { x: 0.5001, y: 0.5 };
        let at = cam.world_to_screen(pos).unwrap();
        // Heading 90 under bearing 90: the arrow points up the screen.
        let up = puck_mesh(
            &cam,
            Puck {
                pos,
                heading_deg: 90.0,
            },
            NAV_VIOLET,
        );
        let blue = blue_vertices(&up);
        assert!(!blue.is_empty());
        let tip = blue
            .iter()
            .fold(blue[0], |a, &p| if p[1] < a[1] { p } else { a });
        assert!(
            (tip[0] - at[0]).abs() < 0.01,
            "tip off by {}",
            tip[0] - at[0]
        );
        assert!(
            (at[1] - tip[1] - 15.0).abs() < 0.01,
            "tip height {}",
            at[1] - tip[1]
        );
        // Heading 180 under bearing 90: the arrow points right.
        let right = puck_mesh(
            &cam,
            Puck {
                pos,
                heading_deg: 180.0,
            },
            NAV_VIOLET,
        );
        let blue = blue_vertices(&right);
        let tip = blue
            .iter()
            .fold(blue[0], |a, &p| if p[0] > a[0] { p } else { a });
        assert!((tip[1] - at[1]).abs() < 0.01);
        assert!((tip[0] - at[0] - 15.0).abs() < 0.01);
    }

    /// Beside the center of a tilted map, a road drawn straight up the screen
    /// has an arrow that points straight up too.
    #[test]
    fn puck_beside_the_center_points_up_its_upright_road() {
        let cam = camera(0.0, 50.0);
        let pos = WorldPoint {
            x: 0.500_005,
            y: 0.500_005,
        };
        let at = cam.world_to_screen(pos).unwrap();
        assert!(at[0] > 250.0 && at[0] < 400.0, "beside the center");
        let heading = cam.upright_offset_deg(f64::from(at[0]));
        assert!(heading > 2.0, "{heading}");
        let (s, k) = heading.to_radians().sin_cos();
        let ahead = cam
            .world_to_screen(WorldPoint {
                x: pos.x + 1e-5 * s,
                y: pos.y - 1e-5 * k,
            })
            .unwrap();
        assert!((ahead[0] - at[0]).abs() < 0.1 && ahead[1] < at[1] - 50.0);
        let mesh = puck_mesh(
            &cam,
            Puck {
                pos,
                heading_deg: heading as f32,
            },
            NAV_VIOLET,
        );
        let blue = blue_vertices(&mesh);
        let tip = blue
            .iter()
            .fold(blue[0], |a, &p| if p[1] < a[1] { p } else { a });
        assert!((tip[0] - at[0]).abs() < 0.05, "off {}", tip[0] - at[0]);
        assert!((at[1] - tip[1] - 15.0).abs() < 0.05);
    }

    #[test]
    fn puck_has_a_white_border_under_the_blue() {
        let cam = camera(0.0, 0.0);
        let mesh = puck_mesh(
            &cam,
            Puck {
                pos: cam.center,
                heading_deg: 0.0,
            },
            NAV_VIOLET,
        );
        let first_blue = mesh
            .vertices
            .iter()
            .position(|v| v.color == NAV_VIOLET.0)
            .unwrap();
        let last_white = mesh
            .vertices
            .iter()
            .rposition(|v| v.color == WHITE.0)
            .unwrap();
        assert!(last_white < first_blue);
        let top = |c: [u8; 4]| {
            mesh.vertices
                .iter()
                .filter(|v| v.color == c)
                .map(|v| v.pos[1])
                .fold(f32::MAX, f32::min)
        };
        assert!((top(NAV_VIOLET.0) - top(WHITE.0) - 3.5).abs() < 0.3);
    }

    #[test]
    fn puck_uses_nav_color() {
        let cam = camera(0.0, 0.0);
        let mesh = puck_mesh(
            &cam,
            Puck {
                pos: cam.center,
                heading_deg: 0.0,
            },
            NAV_VIOLET_NIGHT,
        );
        assert!(mesh.vertices.iter().any(|v| v.color == NAV_VIOLET_NIGHT.0));
        assert!(mesh.vertices.iter().all(|v| v.color != NAV_VIOLET.0));
        let pin = pin_mesh(&cam, cam.center, NAV_VIOLET_NIGHT);
        assert!(pin.vertices.iter().any(|v| v.color == NAV_VIOLET_NIGHT.0));
    }

    #[test]
    fn hidden_puck_is_skipped() {
        let cam = camera(0.0, 60.0);
        // Far behind the camera: below the screen, past the eye.
        let behind = WorldPoint { x: 0.5, y: 0.52 };
        assert!(cam.world_to_screen(behind).is_none());
        let puck = Puck {
            pos: behind,
            heading_deg: 0.0,
        };
        let mesh = puck_mesh(&cam, puck, NAV_VIOLET);
        assert!(mesh.vertices.is_empty() && mesh.indices.is_empty());
        assert!(pin_mesh(&cam, behind, NAV_VIOLET).vertices.is_empty());
        let nan = Puck {
            pos: WorldPoint {
                x: f64::NAN,
                y: 0.5,
            },
            heading_deg: 0.0,
        };
        assert!(puck_mesh(&cam, nan, NAV_VIOLET).vertices.is_empty());
    }

    #[test]
    fn pin_is_upright_with_its_tip_on_the_point() {
        for bearing in [0.0, 130.0] {
            let cam = camera(bearing, 0.0);
            let at = cam.world_to_screen(cam.center).unwrap();
            let mesh = pin_mesh(&cam, cam.center, NAV_VIOLET);
            let blue = blue_vertices(&mesh);
            let (min_x, max_x) = blue
                .iter()
                .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[0]), b.max(p[0])));
            let (min_y, max_y) = blue
                .iter()
                .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[1]), b.max(p[1])));
            assert!(
                (max_x - min_x - 24.0).abs() < 0.2,
                "width {}",
                max_x - min_x
            );
            assert!((max_y - at[1]).abs() < 0.01, "tip off by {}", max_y - at[1]);
            assert!(
                (at[1] - min_y - 33.0).abs() < 0.2,
                "height {}",
                at[1] - min_y
            );
            assert!(mesh.vertices.iter().any(|v| v.color == WHITE.0));
        }
    }

    #[test]
    fn markers_scale_with_the_pixel_ratio() {
        let mut cam = camera(0.0, 0.0);
        cam.pixel_ratio = 2.0;
        let at = cam.world_to_screen(cam.center).unwrap();
        let mesh = puck_mesh(
            &cam,
            Puck {
                pos: cam.center,
                heading_deg: 0.0,
            },
            NAV_VIOLET,
        );
        let blue = blue_vertices(&mesh);
        let top = blue.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
        assert!((at[1] - top - 30.0).abs() < 0.01);
    }
}
