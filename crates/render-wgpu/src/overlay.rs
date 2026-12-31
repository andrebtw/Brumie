// SPDX-License-Identifier: GPL-3.0-or-later
//! The overlay the viewer or the phone app asks for, and the screen-space
//! meshes of its markers: the user's position, place pins, the destination
//! pin and the car's arrow puck. Markers sit at a projected ground point and
//! are not foreshortened; the position's accuracy disc lies on the ground.

use std::fmt;

use crate::tessellate::{OverlayLine, TileMesh, Vertex};
use brumie_core::geo::{WorldPoint, unproject};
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

/// Where the user is, on the browsing map.
#[derive(Clone, Copy, PartialEq)]
pub struct PositionDot {
    pub pos: WorldPoint,
    /// Radius of the accuracy disc; not finite: no disc.
    pub accuracy_m: f32,
    /// An old fix is drawn grey.
    pub fresh: bool,
}

impl fmt::Debug for PositionDot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PositionDot")
            .field("pos", &format_args!("<hidden>"))
            .field("accuracy_m", &self.accuracy_m)
            .field("fresh", &self.fresh)
            .finish()
    }
}

/// A pin on a place of the category shown.
#[derive(Clone, Copy, PartialEq)]
pub struct PlacePin {
    pub pos: WorldPoint,
    pub color: Rgba,
}

impl fmt::Debug for PlacePin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlacePin")
            .field("pos", &format_args!("<hidden>"))
            .field("color", &self.color)
            .finish()
    }
}

/// A short text on a pill at a point of a route (its travel time). Drawn only
/// once the renderer has a glyph atlas.
#[derive(Clone, PartialEq)]
pub struct RouteTag {
    pub pos: WorldPoint,
    pub text: String,
    pub fill: Rgba,
    pub ink: Rgba,
}

impl fmt::Debug for RouteTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RouteTag")
            .field("pos", &format_args!("<hidden>"))
            .field("text", &format_args!("<hidden>"))
            .field("fill", &self.fill)
            .field("ink", &self.ink)
            .finish()
    }
}

/// Everything drawn above the map, from below: ground lines (in order, the
/// last on top), the labels, the position, the place pins (the first on top),
/// the destination pin, the puck, then the route tags (the last on top).
#[derive(Clone, PartialEq)]
pub struct MapOverlay {
    pub lines: Vec<OverlayLine>,
    pub puck: Option<Puck>,
    /// The destination.
    pub pin: Option<WorldPoint>,
    /// Fill of the puck, the pin and a fresh position (day or night
    /// navigation violet).
    pub nav_color: Rgba,
    pub position: Option<PositionDot>,
    pub pins: Vec<PlacePin>,
    pub tags: Vec<RouteTag>,
}

impl Default for MapOverlay {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            puck: None,
            pin: None,
            nav_color: NAV_VIOLET,
            position: None,
            pins: Vec::new(),
            tags: Vec::new(),
        }
    }
}

impl fmt::Debug for MapOverlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MapOverlay")
            .field("lines", &self.lines)
            .field("puck", &self.puck)
            .field("pin", &self.pin.map(|_| format_args!("<hidden>")))
            .field("position", &self.position)
            .field("pins", &self.pins)
            .field("tags", &self.tags)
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
/// A place pin's size, as a share of the destination pin's.
const PLACE_PIN_SIZE: f32 = 0.75;

const DOT_RADIUS_PX: f32 = 12.0;
const DOT_BORDER_PX: f32 = 4.5;
/// The smallest accuracy disc's radius, in logical px: 9 px of it show beyond
/// the dot's border.
const MIN_ACCURACY_RADIUS_PX: f32 = DOT_RADIUS_PX + DOT_BORDER_PX + 9.0;
/// 18 % opacity.
const ACCURACY_ALPHA: u8 = 46;
/// The dot when the fix is old.
const OLD_FIX_GREY: Rgba = Rgba([0xA9, 0xB0, 0xBB, 0xFF]);
const CIRCLE_STEPS: usize = 64;
const EARTH_CIRCUMFERENCE_M: f64 = 40_075_016.686;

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

/// Radius of the accuracy disc `camera` shows for `dot`, in world units;
/// `None` for no disc. [`MIN_ACCURACY_RADIUS_PX`] at least.
pub fn accuracy_radius(dot: &PositionDot, camera: &Camera) -> Option<f64> {
    if !dot.accuracy_m.is_finite() {
        return None;
    }
    // World units per meter grow with the latitude (Mercator).
    let lat = unproject(dot.pos).lat.to_radians();
    let ground = f64::from(dot.accuracy_m.max(0.0)) / (EARTH_CIRCUMFERENCE_M * lat.cos());
    let px_per_unit = camera.world_to_local(WorldPoint {
        x: dot.pos.x + 1.0,
        ..dot.pos
    })[0]
        - camera.world_to_local(dot.pos)[0];
    let min_px = f64::from(MIN_ACCURACY_RADIUS_PX) * camera.effective_pixel_ratio();
    Some(ground.max(min_px / px_per_unit))
}

/// The position of `dot` in screen px: its accuracy disc on the ground, then
/// the dot, filled with `nav` when the fix is fresh. Empty when the position
/// is behind the camera.
pub(crate) fn position_mesh(camera: &Camera, dot: PositionDot, nav: Rgba) -> TileMesh {
    let mut mesh = TileMesh::default();
    let Some(at) = camera.world_to_screen(dot.pos) else {
        return mesh;
    };
    let k = camera.effective_pixel_ratio() as f32;
    let fill = if dot.fresh { nav } else { OLD_FIX_GREY };
    if let Some(radius) = accuracy_radius(&dot, camera) {
        // Points behind a tilted camera are left out: the disc is cut there.
        let rim: Vec<[f32; 2]> = (0..CIRCLE_STEPS)
            .filter_map(|i| {
                let a = i as f64 / CIRCLE_STEPS as f64 * core::f64::consts::TAU;
                camera.world_to_screen(WorldPoint {
                    x: dot.pos.x + radius * a.cos(),
                    y: dot.pos.y + radius * a.sin(),
                })
            })
            .collect();
        if rim.len() >= 3 {
            let [r, g, b, _] = fill.0;
            fill_only(&polygon(&rim), Rgba([r, g, b, ACCURACY_ALPHA]), &mut mesh);
        }
    }
    bordered(
        &circle(at, DOT_RADIUS_PX * k),
        fill,
        DOT_BORDER_PX * k,
        &mut mesh,
    );
    mesh
}

fn circle(center: [f32; 2], radius: f32) -> Path {
    let points: [[f32; 2]; CIRCLE_STEPS] = std::array::from_fn(|i| {
        let a = i as f32 / CIRCLE_STEPS as f32 * core::f32::consts::TAU;
        [center[0] + radius * a.cos(), center[1] + radius * a.sin()]
    });
    polygon(&points)
}

/// The place pins in screen px, the first one on top.
pub(crate) fn place_pins_mesh(camera: &Camera, pins: &[PlacePin]) -> TileMesh {
    let mut mesh = TileMesh::default();
    for p in pins.iter().rev() {
        append(
            &mut mesh,
            sized_pin_mesh(camera, p.pos, p.color, PLACE_PIN_SIZE),
        );
    }
    mesh
}

/// Screen bounds `[x0, y0, x1, y1]` of a [`PlacePin`] at `p`, border
/// included; `None` when it is behind the camera.
#[must_use]
pub fn place_pin_box(camera: &Camera, p: WorldPoint) -> Option<[f32; 4]> {
    let [x, y] = camera.world_to_screen(p)?;
    let k = camera.effective_pixel_ratio() as f32 * PLACE_PIN_SIZE;
    let half = (PIN_HALF_WIDTH_PX + PIN_BORDER_PX) * k;
    Some([
        x - half,
        y - PIN_HEAD_PX * k - half,
        x + half,
        y + PIN_BORDER_PX * k,
    ])
}

/// The destination pin at `p` in screen px (upright, tip at the point), or an
/// empty mesh when it is behind the camera.
pub(crate) fn pin_mesh(camera: &Camera, p: WorldPoint, fill: Rgba) -> TileMesh {
    sized_pin_mesh(camera, p, fill, 1.0)
}

/// [`pin_mesh`] at `size` times the destination pin's size.
fn sized_pin_mesh(camera: &Camera, p: WorldPoint, fill: Rgba, size: f32) -> TileMesh {
    let mut mesh = TileMesh::default();
    let Some(at) = camera.world_to_screen(p) else {
        return mesh;
    };
    let k = camera.effective_pixel_ratio() as f32 * size;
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
    use brumie_core::geo::{LonLat, project};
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
            ..MapOverlay::default()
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
    fn place_pin_box_holds_the_pin() {
        let mut cam = camera(0.0, 0.0);
        cam.pixel_ratio = 2.0;
        let pin = PlacePin {
            pos: cam.center,
            color: NAV_VIOLET,
        };
        let mesh = place_pins_mesh(&cam, &[pin]);
        let want = mesh.vertices.iter().fold(
            [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ],
            |b, v| {
                [
                    b[0].min(v.pos[0]),
                    b[1].min(v.pos[1]),
                    b[2].max(v.pos[0]),
                    b[3].max(v.pos[1]),
                ]
            },
        );
        let got = place_pin_box(&cam, pin.pos).expect("in view");
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1.0, "{got:?} for {want:?}");
        }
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

    /// A camera over Clermont-Ferrand, where 50 m is about 30 px at zoom 16.
    fn clermont_camera(pitch: f64) -> Camera {
        Camera {
            center: project(LonLat {
                lon: 3.0822,
                lat: 45.7772,
            }),
            ..camera(0.0, pitch)
        }
    }

    fn dot(pos: WorldPoint, accuracy_m: f32) -> PositionDot {
        PositionDot {
            pos,
            accuracy_m,
            fresh: true,
        }
    }

    const GREY: [u8; 4] = [0xA9, 0xB0, 0xBB, 0xFF];

    fn has(mesh: &TileMesh, color: [u8; 4]) -> bool {
        mesh.vertices.iter().any(|v| v.color == color)
    }

    #[test]
    fn position_is_grey_when_old() {
        let cam = camera(0.0, 0.0);
        let fresh = position_mesh(&cam, dot(cam.center, 10.0), NAV_VIOLET);
        assert!(has(&fresh, NAV_VIOLET.0) && !has(&fresh, GREY));
        let old = PositionDot {
            fresh: false,
            ..dot(cam.center, 10.0)
        };
        let old = position_mesh(&cam, old, NAV_VIOLET);
        assert!(has(&old, GREY) && !has(&old, NAV_VIOLET.0));
    }

    /// Farthest vertex of the accuracy disc (18 % opacity) from `at`.
    fn disc_radius(mesh: &TileMesh, at: [f32; 2]) -> Option<f32> {
        mesh.vertices
            .iter()
            .filter(|v| v.color[3] == 46)
            .map(|v| (v.pos[0] - at[0]).hypot(v.pos[1] - at[1]))
            .reduce(f32::max)
    }

    #[test]
    fn accuracy_disc_has_its_radius_on_the_ground() {
        let cam = clermont_camera(0.0);
        let at = cam.world_to_screen(cam.center).unwrap();
        let north = project(LonLat {
            lon: 3.0822,
            lat: 45.7772 + 50.0 / 111_195.0,
        });
        let want = at[1] - cam.world_to_screen(north).unwrap()[1];
        let mesh = position_mesh(&cam, dot(cam.center, 50.0), NAV_VIOLET);
        let got = disc_radius(&mesh, at).expect("a disc");
        assert!((got - want).abs() < 0.02 * want, "{got} vs {want}");
        // Under the dot.
        assert_eq!(mesh.vertices[0].color[3], 46);
    }

    #[test]
    fn small_accuracy_disc_still_shows_around_the_border() {
        let cam = clermont_camera(0.0);
        let at = cam.world_to_screen(cam.center).unwrap();
        for accuracy in [0.0, 1.0, -5.0] {
            let mesh = position_mesh(&cam, dot(cam.center, accuracy), NAV_VIOLET);
            let got = disc_radius(&mesh, at).expect("a disc");
            assert!((got - 25.5).abs() < 0.1, "{got}");
        }
    }

    #[test]
    fn position_with_nan_accuracy_has_no_disc() {
        let cam = camera(0.0, 0.0);
        let at = cam.world_to_screen(cam.center).unwrap();
        for accuracy in [f32::NAN, f32::INFINITY] {
            let mesh = position_mesh(&cam, dot(cam.center, accuracy), NAV_VIOLET);
            assert_eq!(disc_radius(&mesh, at), None);
            assert!(has(&mesh, NAV_VIOLET.0), "the dot is still there");
        }
    }

    /// A disc reaching behind the camera of a tilted view is cut, not lost.
    #[test]
    fn huge_accuracy_disc_survives_a_tilted_view() {
        let cam = clermont_camera(60.0);
        let mesh = position_mesh(&cam, dot(cam.center, 20_000.0), NAV_VIOLET);
        assert!(mesh.vertices.iter().any(|v| v.color[3] == 46));
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.pos[0].is_finite() && v.pos[1].is_finite())
        );
    }

    #[test]
    fn first_pin_is_on_top() {
        let cam = camera(0.0, 0.0);
        let red = Rgba([200, 0, 0, 255]);
        let pin = |color| PlacePin {
            pos: cam.center,
            color,
        };
        let mesh = place_pins_mesh(&cam, &[pin(NAV_VIOLET), pin(red)]);
        let first = |c: [u8; 4]| mesh.vertices.iter().position(|v| v.color == c).unwrap();
        assert!(first(red.0) < first(NAV_VIOLET.0));
        // The destination pin's shape at 0.75 of its size.
        let height = |m: &TileMesh| {
            let ys = m.vertices.iter().map(|v| v.pos[1]);
            ys.clone().fold(f32::MIN, f32::max) - ys.fold(f32::MAX, f32::min)
        };
        let big = pin_mesh(&cam, cam.center, NAV_VIOLET);
        let small = place_pins_mesh(&cam, &[pin(NAV_VIOLET)]);
        assert!((height(&small) / height(&big) - 0.75).abs() < 0.01);
    }

    #[test]
    fn overlay_debug_hides_everything_new() {
        let p = WorldPoint {
            x: 0.123_456,
            y: 0.654_321,
        };
        let o = MapOverlay {
            position: Some(dot(p, 12.0)),
            pins: vec![PlacePin {
                pos: p,
                color: NAV_VIOLET,
            }],
            tags: vec![RouteTag {
                pos: p,
                text: "987 min".into(),
                fill: NAV_VIOLET,
                ink: NAV_VIOLET,
            }],
            ..MapOverlay::default()
        };
        let s = format!("{o:?}");
        assert!(s.contains("position") && s.contains("pins") && s.contains("tags"));
        assert!(s.contains("<hidden>"));
        for secret in ["123456", "654321", "987"] {
            assert!(!s.contains(secret), "{secret} in {s}");
        }
    }
}
