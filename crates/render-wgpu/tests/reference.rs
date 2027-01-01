// SPDX-License-Identifier: GPL-3.0-or-later
//! Reference-image tests. Run with `BRUMIE_UPDATE_REFS=1` to rewrite the PNGs.

use brumie_core::atlas::GlyphAtlas;
use brumie_core::geo::{TileId, WorldPoint, project, tile_origin, tile_size};
use brumie_core::labels::{
    Detail, LabelKind, PoiClass, PriceTags, Sprite, layout_line, layout_point, layout_tag, tag_box,
};
use brumie_core::mvt::{
    Feature, GeomType, Geometry, Layer, Polygon, Tile, Value, encode, encode_geometry,
};
use brumie_core::pack::{Pack, PublicKey, SectionKind};
use brumie_core::pmtiles::PmTiles;
use brumie_core::routing::RouteType;
use brumie_core::style::{
    LabelPalette, NAV_VIOLET, NAV_VIOLET_NIGHT, OverlayColors, Rgba, Style, TextPaint, route_color,
    route_ink,
};
use brumie_core::view::Camera;
use brumie_render_wgpu::{
    Casing, HeadlessBackend, MapOverlay, OverlayLine, PlacePin, PositionDot, Puck, RouteTag,
    TAG_TEXT_PX, TileSource, render_to_rgba, render_to_rgba_on, render_to_rgba_with_covered_labels,
    render_to_rgba_with_labels, render_to_rgba_with_overlay, render_to_rgba_with_sprites,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SYNTH_TILE: TileId = TileId {
    z: 14,
    x: 8_330,
    y: 5_860,
};

/// One synthetic z14 tile: water, park, building and a motorway.
struct Synthetic(Vec<u8>);

impl Synthetic {
    fn new() -> Self {
        let square = |x0: i32, y0: i32, x1: i32, y1: i32| [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        let layer =
            |name: &str, kind, g: Geometry, tags: Vec<u32>, keys: Vec<String>, values| Layer {
                name: name.into(),
                extent: 4096,
                keys,
                values,
                features: vec![Feature {
                    id: None,
                    kind,
                    tags,
                    geometry: encode_geometry(&g),
                }],
            };
        let water = Geometry::Polygons(vec![Polygon {
            exterior: square(-64, -64, 2200, 1800).to_vec(),
            holes: vec![
                // A small island; holes wind the other way.
                vec![[800, 600], [800, 1000], [1200, 1000], [1200, 600]],
            ],
        }]);
        let park = Geometry::Polygons(vec![Polygon {
            exterior: square(2500, 2400, 4160, 4160).to_vec(),
            holes: vec![],
        }]);
        let building = Geometry::Polygons(vec![Polygon {
            exterior: vec![[600, 2600], [1500, 2500], [1600, 3400], [700, 3500]],
            holes: vec![],
        }]);
        let motorway = Geometry::Lines(vec![vec![[-64, 3900], [1800, 2200], [4160, 1500]]]);
        let tile = Tile {
            layers: vec![
                layer("water", GeomType::Polygon, water, vec![], vec![], vec![]),
                layer("park", GeomType::Polygon, park, vec![], vec![], vec![]),
                layer(
                    "building",
                    GeomType::Polygon,
                    building,
                    vec![],
                    vec![],
                    vec![],
                ),
                layer(
                    "transportation",
                    GeomType::LineString,
                    motorway,
                    vec![0, 0],
                    vec!["class".into()],
                    vec![Value::String("motorway".into())],
                ),
            ],
        };
        Synthetic(encode(&tile))
    }

    fn camera() -> Camera {
        let o = tile_origin(SYNTH_TILE);
        let half = tile_size(SYNTH_TILE.z) / 2.0;
        Camera {
            center: WorldPoint {
                x: o.x + half,
                y: o.y + half,
            },
            zoom: f64::from(SYNTH_TILE.z),
            width: 256,
            height: 256,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        }
    }
}

impl TileSource for Synthetic {
    fn tile(&self, id: TileId) -> Option<Vec<u8>> {
        (id == SYNTH_TILE).then(|| self.0.clone())
    }
    fn zoom_range(&self) -> (u8, u8) {
        (14, 14)
    }
}

fn ref_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/ref")
        .join(name)
}

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) {
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(rgba).unwrap();
}

fn read_png(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = std::fs::File::open(path)
        .unwrap_or_else(|e| panic!("missing reference {}: {e}", path.display()));
    let mut dec = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .unwrap();
    let mut buf = vec![0; dec.output_buffer_size().unwrap()];
    let info = dec.next_frame(&mut buf).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

/// Renders and compares against `tests/ref/<name>`: every channel within 2,
/// except at most 0.1 % of pixels.
fn check(name: &str, camera: &Camera, style: &Style, source: &dyn TileSource) {
    check_with(name, camera, style, source, MapOverlay::default());
}

fn check_with(
    name: &str,
    camera: &Camera,
    style: &Style,
    source: &dyn TileSource,
    overlay: MapOverlay,
) {
    let img = render_to_rgba_with_overlay(camera, style, source, overlay);
    compare(name, camera, img);
}

/// Compares a rendered frame (`None`: no adapter) against `tests/ref/<name>`.
fn compare(name: &str, camera: &Camera, img: Option<Vec<u8>>) {
    let Some(img) = img else {
        eprintln!("SKIPPED {name}: no wgpu adapter (Vulkan fallback/lavapipe) available");
        return;
    };
    let (w, h) = (camera.width, camera.height);
    assert_eq!(img.len(), (w * h * 4) as usize);
    let path = ref_path(name);
    if std::env::var_os("BRUMIE_UPDATE_REFS").is_some_and(|v| v == "1") {
        write_png(&path, w, h, &img);
        eprintln!("wrote {}", path.display());
        return;
    }
    let (rw, rh, reference) = read_png(&path);
    assert_eq!((rw, rh), (w, h), "{name}: size differs");
    let bad = img
        .as_chunks::<4>()
        .0
        .iter()
        .zip(reference.as_chunks::<4>().0)
        .filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 2))
        .count();
    let allowed = (w * h) as usize / 1000;
    assert!(
        bad <= allowed,
        "{name}: {bad} pixels differ (allowed {allowed})"
    );
}

#[test]
fn reference_day() {
    check(
        "synthetic_day.png",
        &Synthetic::camera(),
        &Style::day(),
        &Synthetic::new(),
    );
}

#[test]
fn reference_night() {
    check(
        "synthetic_night.png",
        &Synthetic::camera(),
        &Style::night(),
        &Synthetic::new(),
    );
}

#[test]
fn route_lines() {
    // Two lines crossing the synthetic tile: Fastest purple 5 px (rising)
    // and Eco green 8 px (falling, drawn last, so on top).
    let cam = Synthetic::camera();
    let o = tile_origin(SYNTH_TILE);
    let s = tile_size(SYNTH_TILE.z);
    let at = |fx: f64, fy: f64| WorldPoint {
        x: o.x + s * fx,
        y: o.y + s * fy,
    };
    let lines = vec![
        OverlayLine {
            points: vec![at(0.1, 0.9), at(0.4, 0.5), at(0.6, 0.6), at(0.9, 0.15)],
            color: Rgba([0x8B, 0x5C, 0xF6, 0xFF]),
            width_px: 5.0,
            casing: None,
            avoid_labels: true,
        },
        OverlayLine {
            points: vec![at(0.1, 0.15), at(0.5, 0.45), at(0.9, 0.85)],
            color: Rgba([0x1F, 0xA4, 0x63, 0xFF]),
            width_px: 8.0,
            casing: None,
            avoid_labels: true,
        },
    ];
    check_with(
        "route_lines.png",
        &cam,
        &Style::day(),
        &Synthetic::new(),
        MapOverlay {
            lines,
            ..MapOverlay::default()
        },
    );
}

struct PackTiles<'a>(PmTiles<'a>);

impl TileSource for PackTiles<'_> {
    fn tile(&self, id: TileId) -> Option<Vec<u8>> {
        self.0.tile(id).ok().flatten()
    }
    fn zoom_range(&self) -> (u8, u8) {
        let h = self.0.header();
        (h.min_zoom, h.max_zoom)
    }
}

fn testdata(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name)
}

/// The Clermont fixture's map tiles (from `testdata/clermont.brumiepack`)
/// and the camera of `clermont_day.png`.
fn clermont(pack_bytes: &[u8]) -> (PackTiles<'_>, Camera) {
    let key: [u8; 32] = std::fs::read(testdata("dev.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    let pack = Pack::open(pack_bytes, &[(0, PublicKey(key))]).expect("open pack");
    pack.verify_sections().expect("verify pack");
    let tiles = PmTiles::open(pack.section(SectionKind::MapTiles).unwrap()).expect("pmtiles");
    let camera = Camera {
        center: project(tiles.header().center),
        zoom: 15.0,
        width: 512,
        height: 512,
        pixel_ratio: 1.0,
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    };
    (PackTiles(tiles), camera)
}

#[test]
fn gl_frame_covers_whole_target() {
    // On GL the MSAA resolve is a framebuffer blit, which the scissor test
    // also clips: every pixel must still be written (opaque), not only the
    // last tile's scissor rect.
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let (tiles, camera) = clermont(&bytes);
    let Some(img) = render_to_rgba_on(HeadlessBackend::Gl, &camera, &Style::day(), &tiles) else {
        eprintln!("SKIPPED gl_frame_covers_whole_target: no GL adapter available");
        return;
    };
    let unwritten = img
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] != 255)
        .count();
    assert_eq!(
        unwritten,
        0,
        "{unwritten} of {} pixels not written",
        img.len() / 4
    );
}

#[test]
fn reference_clermont() {
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let (tiles, camera) = clermont(&bytes);
    check("clermont_day.png", &camera, &Style::day(), &tiles);
}

#[test]
fn tilted_day() {
    // The camera of `clermont_day.png`, turned and tilted: far tiles at lower
    // zooms, haze at the top.
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let (tiles, camera) = clermont(&bytes);
    let camera = Camera {
        bearing_deg: 30.0,
        pitch_deg: 50.0,
        ..camera
    };
    check("tilted_day.png", &camera, &Style::day(), &tiles);
}

#[test]
fn rotated_night() {
    // The synthetic tile turned by 120 degrees, flat: no haze.
    let camera = Camera {
        bearing_deg: 120.0,
        ..Synthetic::camera()
    };
    check(
        "rotated_night.png",
        &camera,
        &Style::night(),
        &Synthetic::new(),
    );
}

#[test]
fn reference_renders_synthetic_content() {
    // Guards against a renderer that only clears: the tile must add colours.
    let Some(img) = render_to_rgba(&Synthetic::camera(), &Style::day(), &Synthetic::new()) else {
        eprintln!("SKIPPED reference_renders_synthetic_content: no wgpu adapter available");
        return;
    };
    let bg = Style::day().background.0;
    let painted = img.as_chunks::<4>().0.iter().filter(|p| **p != bg).count();
    // Water, park, building and motorway cover about 45 % of the tile.
    assert!(painted > img.len() / 4 / 3, "only {painted} painted pixels");
}

#[test]
fn night_background_is_graphite() {
    let cam = Synthetic::camera();
    let Some(img) = render_to_rgba(&cam, &Style::night(), &Synthetic::new()) else {
        eprintln!("SKIPPED night_background_is_graphite: no wgpu adapter available");
        return;
    };
    // (200, 20) is outside every synthetic feature.
    let i = (20 * cam.width as usize + 200) * 4;
    assert_eq!(img[i..i + 4], [0x11, 0x14, 0x18, 0xff]);
}

#[test]
fn tile_budget_spreads_work() {
    // One new tile per frame: the first frame leaves tiles pending, later
    // frames finish them, and the last frame is the unbudgeted frame.
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let (tiles, camera) = clermont(&bytes);
    let style = Style::day();
    let Some(full) = render_to_rgba(&camera, &style, &tiles) else {
        eprintln!("SKIPPED tile_budget_spreads_work: no wgpu adapter available");
        return;
    };
    let frames = brumie_render_wgpu::render_budgeted_frames(&camera, &style, &tiles, 1, 64)
        .expect("adapter available above");
    assert!(
        frames[0].pending_tiles > 0,
        "first frame prepared every tile"
    );
    let last = frames.last().unwrap();
    assert_eq!(last.pending_tiles, 0, "tiles still pending after 64 frames");
    assert!(frames.len() > 1);
    // Pending tiles only go down.
    assert!(
        frames
            .windows(2)
            .all(|w| w[1].pending_tiles < w[0].pending_tiles)
    );
    assert!(last.rgba == full, "final frame differs from the full frame");
    // The most central tile comes first: the center pixel is already final.
    let (w, h) = (camera.width as usize, camera.height as usize);
    let i = ((h / 2) * w + w / 2) * 4;
    assert_eq!(frames[0].rgba[i..i + 4], full[i..i + 4]);
}

#[test]
fn style_switch_shows_all_at_once() {
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let (tiles, camera) = clermont(&bytes);
    // Zoomed out enough that 2 tiles per frame take several frames.
    let camera = Camera {
        zoom: 12.0,
        width: 768,
        height: 768,
        ..camera
    };
    let (day, night) = (Style::day(), Style::night());
    let mut steps: Vec<_> = (0..40).map(|_| (camera, 2, day.clone())).collect();
    steps.extend((0..40).map(|_| (camera, 2, night.clone())));
    let Some(frames) = brumie_render_wgpu::render_styled_frame_sequence(&steps, &tiles) else {
        eprintln!("SKIPPED style_switch_shows_all_at_once: no wgpu adapter available");
        return;
    };
    let (day_frames, night_frames) = frames.split_at(40);
    let last_day = day_frames.last().unwrap();
    assert_eq!(last_day.pending_tiles, 0, "day tiles still pending");
    let done = night_frames
        .iter()
        .position(|f| f.pending_tiles == 0)
        .expect("night tiles still pending after 40 frames");
    assert!(done > 0, "the switch needed more than one frame");
    for (i, f) in night_frames[..done].iter().enumerate() {
        assert!(f.rgba == last_day.rgba, "night frame {i} differs from day");
    }
    let full = render_to_rgba(&camera, &night, &tiles).expect("adapter available above");
    assert!(
        night_frames[done].rgba == full,
        "first complete night frame differs from the inline night frame"
    );
}

/// Fraction of `img`'s pixels that are exactly the style background.
fn background_fraction(img: &[u8], style: &Style) -> f64 {
    let bg = style.background.0;
    let px = img.as_chunks::<4>().0;
    px.iter().filter(|p| **p == bg).count() as f64 / px.len() as f64
}

/// Renders `from` with every tile, then `to` with one new tile per frame,
/// and returns (first budgeted frame, its pending count, `to` fully drawn).
fn zoom_crossing(from: f64, to: f64, name: &str) -> Option<(Vec<u8>, usize, Vec<u8>)> {
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let (tiles, camera) = clermont(&bytes);
    let camera = Camera {
        width: 768,
        height: 768,
        ..camera
    };
    let style = Style::day();
    let at = |zoom| Camera { zoom, ..camera };
    let Some(frames) = brumie_render_wgpu::render_frame_sequence(
        &[(at(from), usize::MAX), (at(to), 1)],
        &style,
        &tiles,
    ) else {
        eprintln!("SKIPPED {name}: no wgpu adapter available");
        return None;
    };
    let full = render_to_rgba(&at(to), &style, &tiles).expect("adapter available above");
    let budgeted = &frames[1];
    Some((budgeted.rgba.clone(), budgeted.pending_tiles, full))
}

/// Asserts the budgeted frame shows about as much map as the full frame:
/// cached meshes of the previous zoom fill the tiles still pending.
fn assert_no_holes(name: &str, from: f64, to: f64) {
    let Some((budgeted, pending, full)) = zoom_crossing(from, to, name) else {
        return;
    };
    let style = Style::day();
    let (b, f) = (
        background_fraction(&budgeted, &style),
        background_fraction(&full, &style),
    );
    eprintln!("{name}: pending {pending}, background {b:.3} budgeted vs {f:.3} full");
    assert!(
        pending > 0,
        "{name}: no tile pending, the test proves nothing"
    );
    assert!(
        b <= f + 0.05,
        "{name}: {:.1} % background pixels, {:.1} % in the full frame",
        b * 100.0,
        f * 100.0
    );
}

#[test]
fn zoom_in_past_the_pack_max_keeps_the_map() {
    // The fixture's tiles stop at z14: from 14.5 to 15.5 the tile ids stay
    // the same, only the style zoom changes (double-tap while overzoomed).
    assert_no_holes("zoom_in_past_the_pack_max_keeps_the_map", 14.5, 15.5);
}

#[test]
fn zoom_in_within_the_pack_keeps_the_map() {
    // 13.0 to 14.0: new z14 tiles, drawn from their cached z13 parents.
    assert_no_holes("zoom_in_within_the_pack_keeps_the_map", 13.0, 14.0);
}

#[test]
fn zoom_out_within_the_pack_keeps_the_center() {
    // 14.0 to 13.0: the z13 tiles are drawn from their cached z14 children
    // where there are some; the area the z14 frame never covered may stay
    // empty, so only the center region is checked.
    let name = "zoom_out_within_the_pack_keeps_the_center";
    let Some((budgeted, pending, full)) = zoom_crossing(14.0, 13.0, name) else {
        return;
    };
    assert!(
        pending > 0,
        "{name}: no tile pending, the test proves nothing"
    );
    // The middle half of the frame, which the z14 frame covered.
    let crop = |img: &[u8]| -> Vec<u8> {
        let (w, h) = (768usize, 768usize);
        let mut out = Vec::new();
        for y in h / 4..3 * h / 4 {
            out.extend_from_slice(&img[(y * w + w / 4) * 4..(y * w + 3 * w / 4) * 4]);
        }
        out
    };
    let style = Style::day();
    let (b, f) = (
        background_fraction(&crop(&budgeted), &style),
        background_fraction(&crop(&full), &style),
    );
    eprintln!("{name}: pending {pending}, center background {b:.3} budgeted vs {f:.3} full");
    assert!(b <= f + 0.05, "{name}: center {b:.3} background vs {f:.3}");
}

#[test]
fn worker_feed_matches_inline_frame() {
    // The worker-fed frame, once every tile arrived, equals the inline one.
    let bytes: &'static [u8] = Box::leak(
        std::fs::read(testdata("clermont.brumiepack"))
            .unwrap()
            .into_boxed_slice(),
    );
    let (tiles, camera) = clermont(bytes);
    let style = Style::day();
    let Some(inline) = render_to_rgba(&camera, &style, &tiles) else {
        eprintln!("SKIPPED worker_feed_matches_inline_frame: no wgpu adapter available");
        return;
    };
    let worker = brumie_render_wgpu::render_worker_frames(&camera, &style, Arc::new(tiles), 200)
        .expect("worker frame finished within 200 frames");
    assert!(
        worker == inline,
        "worker frame differs from the inline frame"
    );
}

/// A drive on the synthetic tile, tilted: the driven trail behind the puck,
/// the route with a turn ahead in navigation violet with its casing, the pin
/// at the end.
fn driving(name: &str, night: bool) {
    let o = tile_origin(SYNTH_TILE);
    let t = tile_size(SYNTH_TILE.z);
    let at = |fx: f64, fy: f64| WorldPoint {
        x: o.x + t * fx,
        y: o.y + t * fy,
    };
    let colors = if night {
        OverlayColors::NIGHT
    } else {
        OverlayColors::DAY
    };
    // The first leg runs along bearing 20, the camera's.
    let (sb, cb) = (20f64.to_radians().sin(), 20f64.to_radians().cos());
    let leg = |len: f64| at(0.40 + sb * len, 0.85 - cb * len);
    let (start, turn, end) = (leg(0.0), leg(0.5), at(0.85, 0.12));
    let puck = leg(0.35);
    let camera = Camera {
        center: leg(0.5),
        zoom: 15.0,
        width: 360,
        height: 640,
        pixel_ratio: 1.0,
        bearing_deg: 20.0,
        pitch_deg: 50.0,
    };
    let line = |points, color, width_px, casing| OverlayLine {
        points,
        color,
        width_px,
        casing,
        avoid_labels: casing.is_some(),
    };
    let overlay = MapOverlay {
        lines: vec![
            line(vec![start, puck], colors.trail, 14.0, None),
            line(
                vec![puck, turn, at(0.62, 0.30), end],
                colors.route,
                12.0,
                Some(Casing {
                    color: colors.route_casing,
                    width_px: 17.0,
                }),
            ),
        ],
        puck: Some(Puck {
            pos: puck,
            heading_deg: 20.0,
        }),
        pin: Some(end),
        nav_color: colors.route,
        ..MapOverlay::default()
    };
    let style = if night { Style::night() } else { Style::day() };
    check_with(name, &camera, &style, &Synthetic::new(), overlay);
}

#[test]
fn driving_day() {
    driving("driving_day.png", false);
}

#[test]
fn driving_night() {
    driving("driving_night.png", true);
}

/// The fixture pack's glyph atlas.
fn fixture_atlas() -> GlyphAtlas {
    let bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
    let key: [u8; 32] = std::fs::read(testdata("dev.pub"))
        .unwrap()
        .try_into()
        .unwrap();
    let pack = Pack::open(&bytes, &[(0, PublicKey(key))]).expect("open pack");
    pack.verify_sections().expect("verify pack");
    GlyphAtlas::parse(pack.section(SectionKind::Atlas).expect("atlas section")).expect("atlas")
}

/// What the tags are kept apart by must cover what is drawn.
#[test]
fn tag_box_covers_the_drawn_tag() {
    let atlas = fixture_atlas();
    let paint = TextPaint {
        size_px: TAG_TEXT_PX,
        ..Style::day().labels.price_text
    };
    let texts = (0..60)
        .map(|m| format!("{m} min"))
        .chain((0..60).map(|m| format!("1 h {m:02}")))
        .chain(["< 1 min".into(), "12 h 48".into()]);
    for text in texts {
        let color = paint.color;
        let drawn = layout_tag(
            &atlas,
            &paint,
            &text,
            [100.0, 50.0],
            2.0,
            color,
            color,
            &mut Vec::new(),
        );
        let bound = tag_box(&text, TAG_TEXT_PX, [100.0, 50.0], 2.0);
        assert!(bound[0] <= drawn[0] && bound[2] >= drawn[2], "{text}");
        assert!(bound[1] <= drawn[1] && bound[3] >= drawn[3], "{text}");
        let wider = (bound[2] - bound[0]) / (drawn[2] - drawn[0]);
        assert!(wider < 1.25, "{text}: {wider}");
    }
}

/// Every kind of sprite at pixel ratio 2 over the synthetic tile: a row of
/// POI icons, "Rue Blatin" upright and turned 30°, "LES SALINS", a fuel
/// station with its price pill, and a name with characters the atlas lacks
/// (fallback boxes).
fn sprites(name: &str, night: bool) {
    let atlas = fixture_atlas();
    let style = if night { Style::night() } else { Style::day() };
    let palette: &LabelPalette = &style.labels;
    let scale = 2.0;
    let camera = Camera {
        zoom: 13.5,
        width: 480,
        height: 360,
        pixel_ratio: 2.0,
        ..Synthetic::camera()
    };
    let mut out: Vec<Sprite> = Vec::new();
    let classes = [
        PoiClass::Pharmacy,
        PoiClass::Grocery,
        PoiClass::Bakery,
        PoiClass::Restaurant,
        PoiClass::Fuel,
        PoiClass::Parking,
        PoiClass::Other,
    ];
    for (i, class) in classes.into_iter().enumerate() {
        let at = [48.0 + 64.0 * i as f32, 40.0];
        layout_point(
            &atlas,
            palette,
            &LabelKind::Poi(class),
            "",
            None,
            at,
            scale,
            &mut out,
        );
    }
    let mut boxes = Vec::new();
    let mut flipped = false;
    let upright = [[40.0, 110.0], [260.0, 110.0]];
    assert!(layout_line(
        &atlas,
        &palette.street,
        "Rue Blatin",
        &upright,
        110.0,
        scale,
        &mut flipped,
        &mut out,
        &mut boxes,
    ));
    let (s, c) = 30f32.to_radians().sin_cos();
    let turned = [[290.0, 80.0], [290.0 + 200.0 * c, 80.0 + 200.0 * s]];
    assert!(layout_line(
        &atlas,
        &palette.street,
        "Rue Blatin",
        &turned,
        100.0,
        scale,
        &mut flipped,
        &mut out,
        &mut boxes,
    ));
    layout_point(
        &atlas,
        palette,
        &LabelKind::Neighbourhood,
        "Les Salins",
        None,
        [150.0, 180.0],
        scale,
        &mut out,
    );
    layout_point(
        &atlas,
        palette,
        &LabelKind::Poi(PoiClass::Fuel),
        "Total",
        Some("1,79 €"),
        [60.0, 250.0],
        scale,
        &mut out,
    );
    layout_point(
        &atlas,
        palette,
        &LabelKind::Street,
        "Rue 東京",
        None,
        [360.0, 310.0],
        scale,
        &mut out,
    );
    let img = render_to_rgba_with_sprites(&camera, &style, &Synthetic::new(), Arc::new(atlas), out);
    compare(name, &camera, img);
}

#[test]
fn sprites_day() {
    sprites("sprites_day.png", false);
}

#[test]
fn sprites_night() {
    sprites("sprites_night.png", true);
}

/// Interns keys and values while building one MVT layer.
struct LayerBuilder(Layer);

impl LayerBuilder {
    fn new(name: &str) -> Self {
        LayerBuilder(Layer {
            name: name.into(),
            extent: 4096,
            keys: Vec::new(),
            values: Vec::new(),
            features: Vec::new(),
        })
    }

    fn add(&mut self, id: Option<u64>, kind: GeomType, g: Geometry, tags: &[(&str, &str)]) {
        let mut t = Vec::new();
        for (k, v) in tags {
            let ki = match self.0.keys.iter().position(|x| x == k) {
                Some(i) => i,
                None => {
                    self.0.keys.push((*k).into());
                    self.0.keys.len() - 1
                }
            };
            let val = Value::String((*v).into());
            let vi = match self.0.values.iter().position(|x| *x == val) {
                Some(i) => i,
                None => {
                    self.0.values.push(val);
                    self.0.values.len() - 1
                }
            };
            t.extend([ki as u32, vi as u32]);
        }
        self.0.features.push(Feature {
            id,
            kind,
            tags: t,
            geometry: encode_geometry(&g),
        });
    }

    /// Tags the last feature added with an integer `rank`.
    fn rank_last(&mut self, rank: u64) {
        let ki = match self.0.keys.iter().position(|x| x == "rank") {
            Some(i) => i,
            None => {
                self.0.keys.push("rank".into());
                self.0.keys.len() - 1
            }
        };
        let val = Value::Uint(rank);
        let vi = match self.0.values.iter().position(|x| *x == val) {
            Some(i) => i,
            None => {
                self.0.values.push(val);
                self.0.values.len() - 1
            }
        };
        let f = self.0.features.last_mut().expect("a feature");
        f.tags.extend([ki as u32, vi as u32]);
    }
}

/// The label scene is laid out in design units, squeezed by this about
/// [`SCENE_CENTER`] into tile units, so one zoom 17 view holds it.
const SCENE_SCALE: f64 = 0.55;
const SCENE_CENTER: [i32; 2] = [2150, 2200];

/// Design units to tile units (see [`SCENE_SCALE`]).
fn sc(p: [i32; 2]) -> [i32; 2] {
    let f = |v: i32, c: i32| (f64::from(c) + f64::from(v - c) * SCENE_SCALE).round() as i32;
    [f(p[0], SCENE_CENTER[0]), f(p[1], SCENE_CENTER[1])]
}

/// A quadratic curve from `a` to `c` bending toward `b`, in 16 steps, in
/// tile units.
fn curve(a: [i32; 2], b: [i32; 2], c: [i32; 2]) -> Vec<[i32; 2]> {
    (0..=16)
        .map(|i| {
            let t = f64::from(i) / 16.0;
            let q = |a: i32, b: i32, c: i32| {
                let (a, b, c) = (f64::from(a), f64::from(b), f64::from(c));
                ((1.0 - t) * (1.0 - t) * a + 2.0 * (1.0 - t) * t * b + t * t * c).round() as i32
            };
            sc([q(a[0], b[0], c[0]), q(a[1], b[1], c[1])])
        })
        .collect()
}

/// Streets of the label scene: name, class, geometry in tile units.
fn label_streets() -> Vec<(&'static str, &'static str, Vec<[i32; 2]>)> {
    vec![
        (
            "Rue Blatin",
            "secondary",
            curve([1300, 1750], [2048, 1450], [2850, 1800]),
        ),
        (
            "Avenue des Paulines",
            "tertiary",
            curve([1500, 3000], [1850, 2150], [1600, 1250]),
        ),
        (
            "Rue Gonod",
            "minor",
            curve([1950, 2800], [2300, 2250], [2950, 2350]),
        ),
        (
            "Boulevard Lafayette",
            "primary",
            curve([1100, 2650], [2000, 3000], [3000, 2950]),
        ),
        (
            "Rue du Port",
            "minor",
            curve([2300, 1300], [2480, 1650], [2420, 2050]),
        ),
    ]
}

/// Where the label scene's fuel station is, and its feature id.
const FUEL_ID: u64 = 42;
/// The destination of the driving label scene, in tile units.
const LABEL_PIN: [i32; 2] = [2700, 2390];

/// One z14 tile (at [`SYNTH_TILE`]) with label layers: curved named streets,
/// a town and a neighbourhood, POIs of the six classes and two others, and
/// house numbers along Rue Gonod (near [`LABEL_PIN`]) and far from it.
struct LabelScene(Vec<u8>);

impl LabelScene {
    fn new() -> Self {
        let square = |x0: i32, y0: i32, x1: i32, y1: i32| [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        let poly = |p: [[i32; 2]; 4]| {
            Geometry::Polygons(vec![Polygon {
                exterior: p.map(sc).to_vec(),
                holes: vec![],
            }])
        };
        let mut water = LayerBuilder::new("water");
        water.add(
            None,
            GeomType::Polygon,
            poly(square(-64, -64, 1350, 1150)),
            &[],
        );
        let mut park = LayerBuilder::new("park");
        park.add(
            None,
            GeomType::Polygon,
            poly(square(2600, 1000, 3300, 1600)),
            &[],
        );
        let mut building = LayerBuilder::new("building");
        for (x, y) in [
            (2000, 2050),
            (2150, 1950),
            (2500, 2500),
            (1700, 2350),
            (2250, 2650),
        ] {
            building.add(
                None,
                GeomType::Polygon,
                poly(square(x, y, x + 110, y + 80)),
                &[],
            );
        }
        let mut roads = LayerBuilder::new("transportation");
        let mut names = LayerBuilder::new("transportation_name");
        for (name, class, pts) in label_streets() {
            let g = || Geometry::Lines(vec![pts.clone()]);
            roads.add(None, GeomType::LineString, g(), &[("class", class)]);
            names.add(
                None,
                GeomType::LineString,
                g(),
                &[("class", class), ("name", name)],
            );
        }
        let mut place = LayerBuilder::new("place");
        let pt = |x: i32, y: i32| Geometry::Points(vec![sc([x, y])]);
        place.add(
            None,
            GeomType::Point,
            pt(1750, 1620),
            &[("class", "town"), ("name", "Chamalières")],
        );
        place.add(
            None,
            GeomType::Point,
            pt(2200, 2520),
            &[("class", "suburb"), ("name", "Les Salins")],
        );
        let mut poi = LayerBuilder::new("poi");
        let pois: [(u64, i32, i32, &str, &str, &str); 8] = [
            (1, 1786, 2127, "pharmacy", "pharmacy", "Pharmacie Delille"),
            (2, 2230, 1870, "shop", "convenience", "Carrefour City"),
            (3, 1880, 2380, "bakery", "bakery", "Boulangerie Jaude"),
            (4, 2470, 2180, "restaurant", "restaurant", "Le Bistrot"),
            (FUEL_ID, 2100, 3200, "fuel", "fuel", "Total"),
            (6, 1908, 2248, "parking", "parking", "Parking Jaude"),
            (7, 2223, 1424, "museum", "museum", "Musée Bargoin"),
            (8, 1650, 1900, "school", "school", "École Jules Ferry"),
        ];
        for (id, x, y, class, subclass, name) in pois {
            poi.add(
                Some(id),
                GeomType::Point,
                pt(x, y),
                &[("class", class), ("subclass", subclass), ("name", name)],
            );
            // Each the best of its cell, as OpenMapTiles ranks POIs.
            poi.rank_last(1);
        }
        let mut numbers = LayerBuilder::new("housenumber");
        // Along Rue Gonod near the pin, both sides; and a few far from it.
        for i in 0..8 {
            let x = 2420 + 70 * i;
            let n = (2 * i + 1).to_string();
            numbers.add(
                None,
                GeomType::Point,
                pt(x, 2330),
                &[("housenumber", n.as_str())],
            );
            let n = (2 * i + 2).to_string();
            numbers.add(
                None,
                GeomType::Point,
                pt(x + 20, 2440),
                &[("housenumber", n.as_str())],
            );
        }
        for (i, (x, y)) in [(1450, 1700), (1530, 1660), (1400, 2050)]
            .into_iter()
            .enumerate()
        {
            let n = (31 + 2 * i).to_string();
            numbers.add(
                None,
                GeomType::Point,
                pt(x, y),
                &[("housenumber", n.as_str())],
            );
        }
        let tile = Tile {
            layers: [water, park, building, roads, names, place, poi, numbers]
                .into_iter()
                .map(|b| b.0)
                .collect(),
        };
        LabelScene(encode(&tile))
    }
}

impl TileSource for LabelScene {
    fn tile(&self, id: TileId) -> Option<Vec<u8>> {
        (id == SYNTH_TILE).then(|| self.0.clone())
    }
    fn zoom_range(&self) -> (u8, u8) {
        (14, 14)
    }
}

/// A point of the label scene, in design units (see [`SCENE_SCALE`]).
fn tile_point(p: [i32; 2]) -> WorldPoint {
    let p = sc(p);
    let o = tile_origin(SYNTH_TILE);
    let t = tile_size(SYNTH_TILE.z) / 4096.0;
    WorldPoint {
        x: o.x + t * f64::from(p[0]),
        y: o.y + t * f64::from(p[1]),
    }
}

fn fuel_price() -> PriceTags {
    PriceTags::new(vec![(FUEL_ID, "1,79 €".into())])
}

fn check_labels(name: &str, camera: &Camera, style: &Style, overlay: MapOverlay, detail: Detail) {
    let img = render_to_rgba_with_labels(
        camera,
        style,
        &LabelScene::new(),
        overlay,
        Arc::new(fixture_atlas()),
        detail,
        fuel_price(),
    );
    compare(name, camera, img);
}

/// Browsing at zoom 17, flat: every label class, house numbers included.
fn labels_browsing(name: &str, night: bool) {
    let camera = Camera {
        center: tile_point(SCENE_CENTER),
        zoom: 17.0,
        width: 600,
        height: 900,
        pixel_ratio: 1.5,
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    };
    let style = if night { Style::night() } else { Style::day() };
    check_labels(
        name,
        &camera,
        &style,
        MapOverlay::default(),
        Detail::Browsing,
    );
}

#[test]
fn labels_browsing_day() {
    labels_browsing("labels_browsing_day.png", false);
}

#[test]
fn labels_browsing_night() {
    labels_browsing("labels_browsing_night.png", true);
}

/// Labels keep clear of the UI drawn over the map: with the top half
/// covered, the top half is the map without labels, the bottom half still
/// has labels.
#[test]
fn labels_keep_clear_of_covered_boxes() {
    let camera = Camera {
        center: tile_point(SCENE_CENTER),
        zoom: 17.0,
        width: 600,
        height: 900,
        pixel_ratio: 1.5,
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    };
    let style = Style::day();
    let scene = LabelScene::new();
    let render = |covered: &[[f32; 4]]| {
        render_to_rgba_with_covered_labels(
            &camera,
            &style,
            &scene,
            MapOverlay::default(),
            Arc::new(fixture_atlas()),
            Detail::Browsing,
            fuel_price(),
            covered,
        )
    };
    let Some(bare) = render_to_rgba_with_overlay(&camera, &style, &scene, MapOverlay::default())
    else {
        eprintln!("no adapter, skipping");
        return;
    };
    let half = 600 * 450 * 4;
    let labelled = render(&[]).unwrap();
    assert_ne!(labelled[..half], bare[..half], "the top half has labels");
    let covered = render(&[[0.0, 0.0, 600.0, 450.0]]).unwrap();
    assert_eq!(covered[..half], bare[..half], "no label under the box");
    assert_ne!(covered[half..], bare[half..], "labels below the box");
}

/// Driving, tilted: the route (with casing) crosses Rue Gonod and ends at
/// the pin; house numbers show near the pin only, other POIs not at all.
fn labels_driving(name: &str, night: bool) {
    let colors = if night {
        OverlayColors::NIGHT
    } else {
        OverlayColors::DAY
    };
    let start = tile_point([1830, 3450]);
    let puck = tile_point([1850, 3100]);
    let route = vec![
        puck,
        tile_point([1880, 2560]),
        tile_point([2450, 2420]),
        tile_point(LABEL_PIN),
    ];
    let camera = Camera {
        center: tile_point([2200, 2480]),
        zoom: 16.8,
        width: 600,
        height: 1000,
        pixel_ratio: 1.5,
        bearing_deg: 20.0,
        pitch_deg: 50.0,
    };
    let overlay = MapOverlay {
        lines: vec![
            OverlayLine {
                points: vec![start, puck],
                color: colors.trail,
                width_px: 14.0,
                casing: None,
                avoid_labels: false,
            },
            OverlayLine {
                points: route,
                color: colors.route,
                width_px: 12.0,
                casing: Some(Casing {
                    color: colors.route_casing,
                    width_px: 17.0,
                }),
                avoid_labels: true,
            },
        ],
        puck: Some(Puck {
            pos: puck,
            heading_deg: 10.0,
        }),
        pin: Some(tile_point(LABEL_PIN)),
        nav_color: colors.route,
        ..MapOverlay::default()
    };
    let style = if night { Style::night() } else { Style::day() };
    check_labels(name, &camera, &style, overlay, Detail::Driving);
}

#[test]
fn labels_driving_day() {
    labels_driving("labels_driving_day.png", false);
}

#[test]
fn labels_driving_night() {
    labels_driving("labels_driving_night.png", true);
}

#[test]
fn labels_rotated_tilted() {
    let camera = Camera {
        center: tile_point(SCENE_CENTER),
        zoom: 17.0,
        width: 600,
        height: 900,
        pixel_ratio: 1.5,
        bearing_deg: 120.0,
        pitch_deg: 60.0,
    };
    check_labels(
        "labels_rotated_tilted.png",
        &camera,
        &Style::day(),
        MapOverlay::default(),
        Detail::Browsing,
    );
}

/// The browsing map with the user's position: flat by day, tilted by night,
/// where the accuracy disc lies on the ground.
fn browsing_position(name: &str, night: bool) {
    let camera = Camera {
        center: tile_point(SCENE_CENTER),
        zoom: 16.5,
        width: 480,
        height: 720,
        pixel_ratio: 1.5,
        bearing_deg: 0.0,
        pitch_deg: if night { 50.0 } else { 0.0 },
    };
    let overlay = MapOverlay {
        position: Some(PositionDot {
            pos: tile_point(SCENE_CENTER),
            accuracy_m: 60.0,
            fresh: true,
        }),
        nav_color: if night { NAV_VIOLET_NIGHT } else { NAV_VIOLET },
        ..MapOverlay::default()
    };
    let style = if night { Style::night() } else { Style::day() };
    check_labels(name, &camera, &style, overlay, Detail::Browsing);
}

#[test]
fn browsing_position_day() {
    browsing_position("browsing_position_day.png", false);
}

#[test]
fn browsing_position_night() {
    browsing_position("browsing_position_night.png", true);
}

/// Every category pin color, two of them overlapping (the first on top), the
/// position under a pin and the bigger destination pin for scale.
#[test]
fn category_pins() {
    let camera = Camera {
        center: tile_point(SCENE_CENTER),
        zoom: 16.5,
        width: 480,
        height: 720,
        pixel_ratio: 1.5,
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    };
    let at = |dx: i32, dy: i32| tile_point([SCENE_CENTER[0] + dx, SCENE_CENTER[1] + dy]);
    let pin = |pos, hex: [u8; 3]| PlacePin {
        pos,
        color: Rgba([hex[0], hex[1], hex[2], 0xFF]),
    };
    let overlay = MapOverlay {
        position: Some(PositionDot {
            pos: at(0, 0),
            accuracy_m: 25.0,
            fresh: false,
        }),
        pins: vec![
            // Pharmacy over parking.
            pin(at(-280, -220), [0x2E, 0x8B, 0x57]),
            pin(at(-240, -200), [0x3D, 0x63, 0xC9]),
            // Fuel, grocery, restaurant, other.
            pin(at(260, -260), [0x5B, 0x64, 0x72]),
            pin(at(300, 120), [0x7A, 0x6A, 0x9E]),
            pin(at(-300, 250), [0x9A, 0x7B, 0x4F]),
            pin(at(0, 0), [0x7D, 0x85, 0x90]),
        ],
        pin: Some(at(80, 320)),
        ..MapOverlay::default()
    };
    check_labels(
        "category_pins.png",
        &camera,
        &Style::day(),
        overlay,
        Detail::Browsing,
    );
}

/// The route selector's map: three routes in their colors with time tags, the
/// gold one selected (wider, drawn last, its tag on top).
fn route_choices_map(name: &str, night: bool) {
    let camera = Camera {
        center: tile_point(SCENE_CENTER),
        zoom: 15.8,
        width: 480,
        height: 720,
        pixel_ratio: 1.5,
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    };
    let at = |dx: i32, dy: i32| tile_point([SCENE_CENTER[0] + dx, SCENE_CENTER[1] + dy]);
    let (start, end) = (at(-450, 800), at(450, -800));
    let line = |via: [WorldPoint; 2], t, width_px| OverlayLine {
        points: vec![start, via[0], via[1], end],
        color: route_color(t),
        width_px,
        casing: None,
        avoid_labels: true,
    };
    let tag = |pos, text: &str, t| RouteTag {
        pos,
        text: text.into(),
        fill: route_color(t),
        ink: route_ink(t),
    };
    let gold = [at(-500, 100), at(-100, -500)];
    let eco = [at(-50, 250), at(100, -350)];
    let cyan = [at(150, 650), at(550, 0)];
    let overlay = MapOverlay {
        lines: vec![
            line(eco, RouteType::Eco, 5.0),
            line(cyan, RouteType::Shortest, 5.0),
            line(gold, RouteType::Fastest, 8.0),
        ],
        position: Some(PositionDot {
            pos: start,
            accuracy_m: 8.0,
            fresh: true,
        }),
        pin: Some(end),
        tags: vec![
            tag(eco[0], "9 min", RouteType::Eco),
            tag(cyan[1], "10 min", RouteType::Shortest),
            tag(gold[0], "8 min", RouteType::Fastest),
        ],
        nav_color: if night { NAV_VIOLET_NIGHT } else { NAV_VIOLET },
        ..MapOverlay::default()
    };
    let style = if night { Style::night() } else { Style::day() };
    check_labels(name, &camera, &style, overlay, Detail::Browsing);
}

#[test]
fn route_choices_day() {
    route_choices_map("route_choices_day.png", false);
}

#[test]
fn route_choices_night() {
    route_choices_map("route_choices_night.png", true);
}
