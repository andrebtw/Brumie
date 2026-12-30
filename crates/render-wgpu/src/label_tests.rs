// SPDX-License-Identifier: GPL-3.0-or-later
//! Headless tests of the labels in the renderer: placement every frame,
//! fades and continuity across zoom crossings and style switches.

use super::*;
use brumie_core::labels::extract;
use brumie_core::mvt::{
    Feature, GeomType, Geometry, Layer, Polygon, Tile, Value, encode, encode_geometry,
};

/// The z14 tile the scene is centered on.
const CENTER_TILE: TileId = TileId {
    z: 14,
    x: 8_330,
    y: 5_860,
};

/// A point `dx`, `dy` z14 tile edges from the center of [`CENTER_TILE`].
fn at(dx: f64, dy: f64) -> WorldPoint {
    let o = tile_origin(CENTER_TILE);
    let t = tile_size(CENTER_TILE.z);
    WorldPoint {
        x: o.x + t * (0.5 + dx),
        y: o.y + t * (0.5 + dy),
    }
}

/// Streets, POIs and a neighbourhood defined in world coordinates, encoded
/// into every z13 and z14 tile (features outside a tile are dropped by the
/// extraction), over a water square the style draws.
struct Streets {
    labels: bool,
}

const STREETS: [(&str, [(f64, f64); 2]); 4] = [
    ("Rue Blatin", [(-1.5, -0.3), (1.5, -0.3)]),
    ("Avenue Carnot", [(0.45, -1.5), (0.45, 1.5)]),
    ("Rue Gonod", [(-1.5, 0.45), (1.5, 0.45)]),
    ("Boulevard Lafayette", [(-1.5, 1.4), (1.5, -1.1)]),
];

const POIS: [(&str, &str, (f64, f64)); 3] = [
    ("pharmacy", "Pharmacie Delille", (-0.45, 0.1)),
    ("bakery", "Boulangerie Jaude", (0.15, -0.6)),
    ("restaurant", "Le Bistrot", (-0.3, -0.55)),
];

impl Streets {
    fn local(id: TileId, p: WorldPoint) -> [i32; 2] {
        let (o, s) = (tile_origin(id), tile_size(id.z));
        [
            ((p.x - o.x) / s * 4096.0).round() as i32,
            ((p.y - o.y) / s * 4096.0).round() as i32,
        ]
    }

    fn tile(&self, id: TileId) -> Tile {
        let line = |a: (f64, f64), b: (f64, f64)| {
            vec![Self::local(id, at(a.0, a.1)), Self::local(id, at(b.0, b.1))]
        };
        let water = Layer {
            name: "water".into(),
            extent: 4096,
            keys: vec![],
            values: vec![],
            features: vec![Feature {
                id: None,
                kind: GeomType::Polygon,
                tags: vec![],
                geometry: encode_geometry(&Geometry::Polygons(vec![Polygon {
                    exterior: vec![[-64, -64], [1500, -64], [1500, 1200], [-64, 1200]],
                    holes: vec![],
                }])),
            }],
        };
        let mut layers = vec![water];
        if self.labels {
            let mut names = Layer {
                name: "transportation_name".into(),
                extent: 4096,
                keys: vec!["class".into(), "name".into()],
                values: vec![Value::String("secondary".into())],
                features: Vec::new(),
            };
            for (i, (name, [a, b])) in STREETS.iter().enumerate() {
                names.values.push(Value::String((*name).into()));
                names.features.push(Feature {
                    id: None,
                    kind: GeomType::LineString,
                    tags: vec![0, 0, 1, i as u32 + 1],
                    geometry: encode_geometry(&Geometry::Lines(vec![line(*a, *b)])),
                });
            }
            let mut poi = Layer {
                name: "poi".into(),
                extent: 4096,
                keys: vec!["class".into(), "name".into()],
                values: Vec::new(),
                features: Vec::new(),
            };
            for (i, (class, name, p)) in POIS.iter().enumerate() {
                poi.values.push(Value::String((*class).into()));
                poi.values.push(Value::String((*name).into()));
                let v = 2 * i as u32;
                poi.features.push(Feature {
                    id: Some(i as u64 + 1),
                    kind: GeomType::Point,
                    tags: vec![0, v, 1, v + 1],
                    geometry: encode_geometry(&Geometry::Points(vec![Self::local(
                        id,
                        at(p.0, p.1),
                    )])),
                });
            }
            let place = Layer {
                name: "place".into(),
                extent: 4096,
                keys: vec!["class".into(), "name".into()],
                values: vec![
                    Value::String("suburb".into()),
                    Value::String("Les Salins".into()),
                ],
                features: vec![Feature {
                    id: None,
                    kind: GeomType::Point,
                    tags: vec![0, 0, 1, 1],
                    geometry: encode_geometry(&Geometry::Points(vec![Self::local(
                        id,
                        at(-0.1, 0.0),
                    )])),
                }],
            };
            layers.extend([names, poi, place]);
        }
        Tile { layers }
    }
}

impl TileSource for Streets {
    fn tile(&self, id: TileId) -> Option<Vec<u8>> {
        Some(encode(&self.tile(id)))
    }
    fn zoom_range(&self) -> (u8, u8) {
        (13, 14)
    }
}

fn camera(zoom: f64) -> Camera {
    Camera {
        center: at(0.0, 0.0),
        zoom,
        width: 400,
        height: 300,
        pixel_ratio: 1.0,
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    }
}

/// One frame of [`run`].
struct Frame {
    animating: bool,
    pending: usize,
    /// Key, screen anchor, opacity, placed.
    labels: Vec<(u64, [f32; 2], f32, bool)>,
    rgba: Vec<u8>,
}

/// One step of [`run`]: camera, style, tile budget.
type Step = (Camera, Style, usize);

/// Renders `steps` with one renderer, fades of `fade` advancing by `dt` per
/// frame. `None` without an adapter.
fn run(
    steps: &[Step],
    source: &dyn TileSource,
    atlas: Option<Arc<GlyphAtlas>>,
    fade: Duration,
    dt: Duration,
) -> Option<Vec<Frame>> {
    let first = steps.first()?.0;
    with_headless_device(HeadlessBackend::Vulkan, |device, queue| {
        let target = HeadlessTarget::new(device, &first);
        let mut r = MapRenderer::new(device, HeadlessTarget::FORMAT);
        r.set_style_switch_timeout(None);
        r.set_label_fade(fade);
        r.set_label_frame_time(Some(dt));
        if let Some(atlas) = atlas {
            r.set_atlas(device, queue, atlas);
        }
        steps
            .iter()
            .map(|(camera, style, max_new_tiles)| {
                let outcome = r.render(
                    device,
                    queue,
                    &target.view,
                    camera,
                    style,
                    TileFeed::Inline {
                        source,
                        max_new_tiles: *max_new_tiles,
                    },
                );
                Frame {
                    animating: outcome.labels_animating,
                    pending: outcome.pending_tiles,
                    labels: r.placer.drawn_labels().collect(),
                    rgba: target.read(device, queue),
                }
            })
            .collect()
    })
}

fn atlas() -> Option<Arc<GlyphAtlas>> {
    Some(Arc::new(GlyphAtlas::test_monospace(0.6)))
}

const FRAME_120: Duration = Duration::from_micros(8_333);

#[test]
fn no_atlas_draws_no_labels() {
    let steps = [(camera(14.0), Style::day(), usize::MAX)];
    let fade = Duration::ZERO;
    let Some(with) = run(&steps, &Streets { labels: true }, None, fade, FRAME_120) else {
        eprintln!("SKIPPED no_atlas_draws_no_labels: no wgpu adapter available");
        return;
    };
    let without = run(&steps, &Streets { labels: false }, None, fade, FRAME_120).unwrap();
    assert!(with[0].labels.is_empty() && !with[0].animating);
    assert!(
        with[0].rgba == without[0].rgba,
        "label layers changed the frame"
    );
    // The same scene with an atlas does draw labels.
    let labeled = run(&steps, &Streets { labels: true }, atlas(), fade, FRAME_120).unwrap();
    assert!(!labeled[0].labels.is_empty());
    assert!(labeled[0].rgba != without[0].rgba);
}

#[test]
fn labels_animating_ends() {
    // Fades of 150 ms at 120 frames per second: still fading after the
    // first frame, settled once 200 ms of frames have passed.
    let steps: Vec<Step> = (0..25)
        .map(|_| (camera(14.0), Style::day(), usize::MAX))
        .collect();
    let fade = Duration::from_millis(150);
    let Some(frames) = run(&steps, &Streets { labels: true }, atlas(), fade, FRAME_120) else {
        eprintln!("SKIPPED labels_animating_ends: no wgpu adapter available");
        return;
    };
    assert!(!frames[0].labels.is_empty());
    assert!(frames[0].animating, "labels fade in on the first frame");
    assert!(frames[0].labels.iter().all(|l| l.2 > 0.0 && l.2 < 1.0));
    let last = frames.last().unwrap();
    assert!(!last.animating, "fades still running after 200 ms");
    assert!(last.labels.iter().all(|l| l.2 == 1.0 && l.3));
    // With fades off nothing ever animates.
    let snap = run(
        &steps[..1],
        &Streets { labels: true },
        atlas(),
        Duration::ZERO,
        FRAME_120,
    )
    .unwrap();
    assert!(!snap[0].animating);
}

/// Shown labels (opacity 1) of `first` whose anchor, scaled about the
/// screen center by `scale`, stays inside the screen (10 % margin) must be shown at
/// opacity 1 in `last`. Returns how many were checked.
fn assert_kept(first: &Frame, last: &Frame, cam: &Camera, scale: f32, what: &str) -> usize {
    let (w, h) = (cam.width as f32, cam.height as f32);
    let mut checked = 0;
    for &(key, a, opacity, placed) in &first.labels {
        if !(placed && opacity == 1.0) {
            continue;
        }
        let p = [
            w / 2.0 + (a[0] - w / 2.0) * scale,
            h / 2.0 + (a[1] - h / 2.0) * scale,
        ];
        if !(p[0] > 0.1 * w && p[0] < 0.9 * w && p[1] > 0.1 * h && p[1] < 0.9 * h) {
            continue;
        }
        checked += 1;
        assert!(
            last.labels.iter().any(|l| l.0 == key && l.2 == 1.0 && l.3),
            "{what}: label {key:x} faded"
        );
    }
    checked
}

#[test]
fn zoom_crossing_keeps_labels() {
    // Settle at 13.9 (z13 tiles), then zoom to 14.1 over 10 frames with 2
    // new tiles per frame: z14 tiles replace their z13 parents, which stand
    // in meanwhile. Fades are on, each frame 1/120 s.
    let fade = Duration::from_millis(150);
    let mut steps: Vec<Step> = (0..30)
        .map(|_| (camera(13.9), Style::day(), usize::MAX))
        .collect();
    let start = steps.len() - 1;
    steps.extend((1..10).map(|i| (camera(13.9 + 0.2 * f64::from(i) / 9.0), Style::day(), 2)));
    let Some(frames) = run(&steps, &Streets { labels: true }, atlas(), fade, FRAME_120) else {
        eprintln!("SKIPPED zoom_crossing_keeps_labels: no wgpu adapter available");
        return;
    };
    let first = &frames[start];
    assert!(!first.animating, "not settled before the crossing");
    assert!(
        frames[start..].iter().any(|f| f.pending > 0),
        "no parent stood in"
    );
    let scale = 2f32.powf(0.2);
    let checked = assert_kept(first, frames.last().unwrap(), &camera(14.1), scale, "zoom");
    assert!(checked >= 3, "only {checked} labels checked");
}

#[test]
fn style_switch_keeps_labels() {
    // Day to night re-extracts every tile (a new style generation): the
    // labels shown stay shown.
    let fade = Duration::from_millis(150);
    let mut steps: Vec<Step> = (0..30)
        .map(|_| (camera(14.0), Style::day(), usize::MAX))
        .collect();
    let start = steps.len() - 1;
    steps.extend((0..3).map(|_| (camera(14.0), Style::night(), usize::MAX)));
    let Some(frames) = run(&steps, &Streets { labels: true }, atlas(), fade, FRAME_120) else {
        eprintln!("SKIPPED style_switch_keeps_labels: no wgpu adapter available");
        return;
    };
    let checked = assert_kept(
        &frames[start],
        frames.last().unwrap(),
        &camera(14.0),
        1.0,
        "style",
    );
    assert!(checked >= 3, "only {checked} labels checked");
    assert!(!frames.last().unwrap().animating);
}

#[test]
fn stand_in_labels_stay_inside_the_request() {
    let src = Streets { labels: true };
    let parent = TileId {
        z: 13,
        x: CENTER_TILE.x / 2,
        y: CENTER_TILE.y / 2,
    };
    let all = extract(&src.tile(parent), parent);
    let quarters: Vec<TileId> = (0..4)
        .map(|i| TileId {
            z: 14,
            x: parent.x * 2 + i % 2,
            y: parent.y * 2 + i / 2,
        })
        .collect();
    let counts: Vec<usize> = quarters
        .iter()
        .map(|q| labels_inside(&all, *q).count())
        .collect();
    // Every candidate lands in exactly one quarter.
    assert_eq!(counts.iter().sum::<usize>(), all.len());
    assert!(counts.iter().filter(|&&n| n > 0).count() >= 2, "{counts:?}");
}

#[test]
fn route_keepouts_use_casing_width() {
    let made = with_headless_device(HeadlessBackend::Vulkan, |device, _| {
        MapRenderer::new(device, HeadlessTarget::FORMAT)
    });
    let Some(mut r) = made else {
        eprintln!("SKIPPED route_keepouts_use_casing_width: no wgpu adapter available");
        return;
    };
    let line = |casing, avoid_labels| OverlayLine {
        points: vec![at(0.0, 0.0), at(0.1, 0.0)],
        color: Rgba([0, 0, 0, 255]),
        width_px: 12.0,
        casing,
        avoid_labels,
    };
    let casing = Casing {
        color: Rgba([0, 0, 0, 255]),
        width_px: 17.0,
    };
    r.set_overlay(MapOverlay {
        lines: vec![
            line(None, false),
            line(Some(casing), true),
            line(None, true),
        ],
        ..MapOverlay::default()
    });
    let halves: Vec<f32> = r.keepouts.iter().map(|k| k.half_width_px).collect();
    assert_eq!(halves, vec![8.5, 6.0]);
}

/// One fuel station east of the center.
struct Station;

impl TileSource for Station {
    fn tile(&self, id: TileId) -> Option<Vec<u8>> {
        let poi = Layer {
            name: "poi".into(),
            extent: 4096,
            keys: vec![
                "class".into(),
                "name".into(),
                "rank".into(),
                "subclass".into(),
            ],
            values: vec![
                Value::String("fuel".into()),
                Value::String("Relais Jaude".into()),
                Value::Int(1),
            ],
            features: vec![Feature {
                id: Some(42),
                kind: GeomType::Point,
                tags: vec![0, 0, 1, 1, 2, 2, 3, 0],
                geometry: encode_geometry(&Geometry::Points(vec![Streets::local(
                    id,
                    at(0.1, 0.0),
                )])),
            }],
        };
        Some(encode(&Tile { layers: vec![poi] }))
    }
    fn zoom_range(&self) -> (u8, u8) {
        (13, 14)
    }
}

#[test]
fn label_at_gives_text_and_id() {
    let cam = camera(14.0);
    let made = with_headless_device(HeadlessBackend::Vulkan, |device, queue| {
        let target = HeadlessTarget::new(device, &cam);
        let mut r = MapRenderer::new(device, HeadlessTarget::FORMAT);
        r.set_atlas(device, queue, atlas().unwrap());
        let tap = cam.world_to_screen(at(0.1, 0.0)).unwrap();
        assert!(r.label_at(tap, 8.0).is_none(), "nothing drawn yet");
        let feed = TileFeed::Inline {
            source: &Station,
            max_new_tiles: usize::MAX,
        };
        r.render(device, queue, &target.view, &cam, &Style::day(), feed);
        (r.label_at(tap, 8.0), r.label_at([5.0, 5.0], 8.0))
    });
    let Some((hit, miss)) = made else {
        eprintln!("SKIPPED label_at_gives_text_and_id: no wgpu adapter available");
        return;
    };
    assert!(miss.is_none());
    let hit = hit.expect("the station");
    assert_eq!(hit.kind, LabelKind::Poi(PoiClass::Fuel));
    assert_eq!(hit.text, "Relais Jaude");
    assert_eq!(hit.feature_id, Some(42));
    let p = at(0.1, 0.0);
    let t = tile_size(14) / 4096.0;
    assert!((hit.pos.x - p.x).abs() <= t && (hit.pos.y - p.y).abs() <= t);
    let shown = format!("{hit:?}");
    assert!(shown.contains("feature_id: \"<hidden>\""));
    assert!(!shown.contains("Jaude") && !shown.contains("42"));
}
