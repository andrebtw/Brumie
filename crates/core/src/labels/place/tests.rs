// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use crate::labels::extract::label_key;
use crate::labels::grid::seg_rect_dist2;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

const RATIO: f32 = 2.75;
const DT: f32 = 1.0 / 120.0;
const FADE: f32 = 0.15;

fn camera() -> Camera {
    Camera {
        center: WorldPoint {
            x: 0.508_3,
            y: 0.353_2,
        },
        zoom: 16.0,
        width: 1080,
        height: 2340,
        pixel_ratio: f64::from(RATIO),
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    }
}

fn at(cam: &Camera, s: [f32; 2]) -> WorldPoint {
    cam.screen_to_world(s).unwrap()
}

fn point(kind: LabelKind, priority: u8, text: &str, p: WorldPoint) -> LabelCandidate {
    LabelCandidate {
        kind,
        priority,
        text: text.to_string(),
        geom: Geom::Point(p),
        rank: 0,
        feature_id: None,
        key: label_key(kind, text, None),
    }
}

fn world_len(pts: &[WorldPoint]) -> f64 {
    pts.windows(2)
        .map(|w| libm::hypot(w[1].x - w[0].x, w[1].y - w[0].y))
        .sum()
}

/// A street along `pts` anchored `anchor_w` world units from its start, as
/// a tile at zoom `z` would give it.
fn street(text: &str, pts: &[WorldPoint], anchor_w: f64, z: u8) -> LabelCandidate {
    LabelCandidate {
        kind: LabelKind::Street,
        priority: 5,
        text: text.to_string(),
        geom: Geom::Line {
            points: Arc::from(pts),
            anchor_m: (anchor_w / tile_size(z)) as f32,
            z,
        },
        rank: 0,
        feature_id: None,
        key: label_key(LabelKind::Street, text, None),
    }
}

/// A street between two screen points, anchored in its middle.
fn street_px(cam: &Camera, text: &str, a: [f32; 2], b: [f32; 2]) -> LabelCandidate {
    let pts = [at(cam, a), at(cam, b)];
    street(text, &pts, world_len(&pts) / 2.0, 15)
}

struct Opts {
    atlas: GlyphAtlas,
    palette: LabelPalette,
    detail: Detail,
    route: Vec<Keepout>,
    markers: Vec<[f32; 4]>,
    covered: Vec<[f32; 4]>,
    destination: Option<WorldPoint>,
    prices: PriceTags,
    dt_s: f32,
    fade_s: f32,
}

impl Opts {
    fn new() -> Opts {
        Opts {
            atlas: GlyphAtlas::test_monospace(10.0),
            palette: LabelPalette::day(),
            detail: Detail::Browsing,
            route: Vec::new(),
            markers: Vec::new(),
            covered: Vec::new(),
            destination: None,
            prices: PriceTags::default(),
            dt_s: DT,
            fade_s: 0.0,
        }
    }
}

fn frame(p: &mut Placer, cam: &Camera, tiles: &[&[LabelCandidate]], o: &Opts) -> Vec<Sprite> {
    p.place(&PlaceInput {
        camera: cam,
        atlas: &o.atlas,
        palette: &o.palette,
        detail: o.detail,
        tiles,
        route: &o.route,
        markers: &o.markers,
        covered: &o.covered,
        destination: o.destination,
        prices: &o.prices,
        dt_s: o.dt_s,
        fade_s: o.fade_s,
    })
    .to_vec()
}

fn placed(p: &Placer, key: u64) -> bool {
    p.labels.iter().any(|l| l.key == key && l.placed)
}

fn opacity(p: &Placer, key: u64) -> Option<f32> {
    p.labels.iter().find(|l| l.key == key).map(|l| l.opacity)
}

fn overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Deterministic xorshift.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * ((self.next() >> 40) as f32 / (1u64 << 24) as f32)
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[(self.next() % xs.len() as u64) as usize]
    }
}

const WORDS: [&str; 8] = [
    "Blatin",
    "Jaude",
    "Montferrand",
    "Salins",
    "Delille",
    "Gergovia",
    "Fontgieve",
    "Chamalieres",
];

/// `n` mixed candidates anywhere on screen.
fn random_candidates(cam: &Camera, n: usize, seed: u64) -> Vec<LabelCandidate> {
    let kinds = [
        (LabelKind::City, 0),
        (LabelKind::Village, 2),
        (LabelKind::Neighbourhood, 2),
        (LabelKind::Poi(PoiClass::Pharmacy), 4),
        (LabelKind::Poi(PoiClass::Fuel), 4),
        (LabelKind::Poi(PoiClass::Other), 6),
        (LabelKind::HouseNumber, 7),
    ];
    let mut rng = Rng(seed);
    (0..n)
        .map(|i| {
            let s = [rng.f(0.0, 1080.0), rng.f(0.0, 2340.0)];
            if i % 4 == 0 {
                let a = rng.f(0.0, core::f32::consts::PI);
                let half = rng.f(100.0, 500.0);
                let (dx, dy) = (half * libm::cosf(a), half * libm::sinf(a));
                let text = alloc::format!("Rue {}", rng.pick(&WORDS));
                street_px(cam, &text, [s[0] - dx, s[1] - dy], [s[0] + dx, s[1] + dy])
            } else {
                let (kind, prio) = *rng.pick(&kinds);
                let text = match kind {
                    LabelKind::HouseNumber => alloc::format!("{}", rng.next() % 200),
                    _ => rng.pick(&WORDS).to_string(),
                };
                let mut c = point(kind, prio, &text, at(cam, s));
                c.rank = (rng.next() % 4) as u16;
                c
            }
        })
        .collect()
}

#[test]
fn no_two_placed_labels_overlap() {
    let mut cam = camera();
    cam.zoom = 17.0;
    let cands = random_candidates(&cam, 400, 0x5eed);
    let mut p = Placer::new();
    frame(&mut p, &cam, &[&cands], &Opts::new());
    let shown: Vec<_> = p.labels.iter().filter(|l| l.placed).collect();
    assert!(shown.len() > 20, "only {} shown", shown.len());
    // Only a place name and an icon may overlap (the name is drawn on
    // top).
    let layer = |key: u64| Layer::of(cands.iter().find(|c| c.key == key).unwrap().kind);
    for (i, a) in shown.iter().enumerate() {
        for b in &shown[i + 1..] {
            let mut pair = [layer(a.key), layer(b.key)];
            pair.sort_by_key(|l| *l as u8);
            if pair == [Layer::Names, Layer::Icons] {
                continue;
            }
            for ba in &p.boxes[a.boxes.0 as usize..a.boxes.1 as usize] {
                for bb in &p.boxes[b.boxes.0 as usize..b.boxes.1 as usize] {
                    assert!(!overlap(*ba, *bb), "two labels overlap");
                }
            }
        }
    }
    // Labels may run past the edge, but every one reaches the screen or
    // anchors within the edge margin.
    let m = EDGE_KEEP_PX * RATIO;
    for l in &shown {
        let a = l.anchor;
        assert!(a[0] >= -m && a[1] >= -m && a[0] <= 1080.0 + m && a[1] <= 2340.0 + m);
    }
}

#[test]
fn nothing_covers_the_route() {
    let cam = camera();
    let half = 8.0 * RATIO;
    let mut o = Opts::new();
    let (ra, rb) = ([540.0, -100.0], [540.0, 2440.0]);
    o.route = vec![Keepout {
        points: vec![at(&cam, ra), at(&cam, [540.0, 1200.0]), at(&cam, rb)],
        half_width_px: half,
    }];
    let mut rng = Rng(7);
    let kinds = [
        (LabelKind::Village, 2),
        (LabelKind::Poi(PoiClass::Bakery), 4),
        (LabelKind::HouseNumber, 7),
    ];
    let cands: Vec<_> = (0..200)
        .map(|i| {
            let s = [540.0 + rng.f(-250.0, 250.0), rng.f(0.0, 2340.0)];
            if i % 5 == 0 {
                street_px(
                    &cam,
                    "Rue Blatin",
                    [s[0] - 300.0, s[1]],
                    [s[0] + 300.0, s[1]],
                )
            } else {
                let (kind, prio) = *rng.pick(&kinds);
                point(kind, prio, rng.pick(&WORDS), at(&cam, s))
            }
        })
        .collect();
    let mut cam17 = cam;
    cam17.zoom = 16.0;
    let mut p = Placer::new();
    frame(&mut p, &cam17, &[&cands], &o);
    assert!(!p.shown_boxes().is_empty());
    let r = half + ROUTE_CLEARANCE_PX * RATIO;
    for b in p.shown_boxes() {
        assert!(
            seg_rect_dist2(ra, rb, *b) >= r * r,
            "a label covers the route"
        );
    }
    // Without the route some of them sit on it.
    let mut p = Placer::new();
    o.route.clear();
    frame(&mut p, &cam17, &[&cands], &o);
    assert!(
        p.shown_boxes()
            .iter()
            .any(|b| seg_rect_dist2(ra, rb, *b) < r * r)
    );
}

#[test]
fn labels_may_sit_beside_the_route() {
    let cam = camera();
    let mut o = Opts::new();
    o.route = vec![Keepout {
        points: vec![at(&cam, [540.0, -100.0]), at(&cam, [540.0, 2440.0])],
        half_width_px: 5.0 * RATIO,
    }];
    let x = 540.0 + 30.0 * RATIO;
    let s = street_px(&cam, "Rue Blatin", [x, 200.0], [x, 2100.0]);
    let mut p = Placer::new();
    frame(&mut p, &cam, &[core::slice::from_ref(&s)], &o);
    assert!(placed(&p, s.key));
}

#[test]
fn markers_are_kept_clear() {
    let cam = camera();
    let poi = point(
        LabelKind::Poi(PoiClass::Pharmacy),
        4,
        "Pharmacie",
        at(&cam, [540.0, 1500.0]),
    );
    let mut o = Opts::new();
    let mut p = Placer::new();
    frame(&mut p, &cam, &[core::slice::from_ref(&poi)], &o);
    assert!(placed(&p, poi.key), "shown without the puck");
    o.markers = vec![[500.0, 1460.0, 580.0, 1540.0]];
    let mut p = Placer::new();
    let sprites = frame(&mut p, &cam, &[core::slice::from_ref(&poi)], &o);
    assert!(!placed(&p, poi.key));
    assert!(sprites.is_empty());
}

#[test]
fn same_input_same_output() {
    let cam = camera();
    let cands = random_candidates(&cam, 400, 42);
    let (half, rest) = cands.split_at(200);
    let mut o = Opts::new();
    o.fade_s = FADE;
    let (mut a, mut b) = (Placer::new(), Placer::new());
    let mut cam = cam;
    for _ in 0..3 {
        let sa = frame(&mut a, &cam, &[half, rest], &o);
        let sb = frame(&mut b, &cam, &[half, rest], &o);
        assert!(!sa.is_empty());
        assert_eq!(sa, sb);
        assert_eq!(a.shown_boxes(), b.shown_boxes());
        cam.pan_pixels(7.0, -11.0);
        cam.bearing_deg += 3.0;
    }
}

#[test]
fn caps_respected() {
    let mut cam = camera();
    cam.zoom = 18.0;
    let mut rng = Rng(99);
    let mut cands = Vec::new();
    for i in 0..10 * MAX_FRAME_CANDIDATES {
        let s = [rng.f(0.0, 1080.0), rng.f(0.0, 2340.0)];
        let c = if i % 3 == 0 {
            let text = alloc::format!("Rue {i}");
            street_px(
                &cam,
                &text,
                [s[0] - 300.0, s[1]],
                [s[0] + 300.0, s[1] + 40.0],
            )
        } else {
            point(
                LabelKind::HouseNumber,
                7,
                &alloc::format!("{}", i % 10),
                at(&cam, s),
            )
        };
        cands.push(c);
    }
    let tiles: Vec<&[LabelCandidate]> = cands.chunks(512).collect();
    let mut p = Placer::new();
    let sprites = frame(&mut p, &cam, &tiles, &Opts::new());
    assert!(p.labels.len() <= MAX_PLACED_LABELS);
    assert!(sprites.len() <= MAX_PLACED_SPRITES);
    assert!(p.shown_boxes().len() <= MAX_COLLISION_BOXES);
    assert!(p.cands.len() <= MAX_FRAME_CANDIDATES);
    assert!(p.labels.len() > 100, "{}", p.labels.len());
    // Buffers never grew past what `new` gave them.
    assert!(p.sprites.capacity() == MAX_PLACED_SPRITES);
    assert!(p.boxes.capacity() == MAX_COLLISION_BOXES);
    assert!(p.labels.capacity() == MAX_PLACED_LABELS);
    assert!(p.cands.capacity() == MAX_FRAME_CANDIDATES);
}

#[test]
fn higher_priority_wins() {
    let cam = camera();
    let w = at(&cam, [540.0, 1000.0]);
    let pharmacy = point(LabelKind::Poi(PoiClass::Pharmacy), 4, "Pharmacie", w);
    let other = point(LabelKind::Poi(PoiClass::Other), 6, "Musee", w);
    let mut p = Placer::new();
    // Order in the tile does not matter.
    frame(
        &mut p,
        &cam,
        &[&[other.clone(), pharmacy.clone()]],
        &Opts::new(),
    );
    assert!(placed(&p, pharmacy.key));
    assert!(!placed(&p, other.key));
}

#[test]
fn shown_label_keeps_its_place() {
    let cam = camera();
    let mut a = point(LabelKind::Village, 2, "Aubiere", at(&cam, [540.0, 1000.0]));
    a.rank = 5;
    let mut b = point(LabelKind::Village, 2, "Beaumont", at(&cam, [550.0, 1010.0]));
    b.rank = 1;
    let o = Opts::new();
    let mut p = Placer::new();
    frame(&mut p, &cam, &[core::slice::from_ref(&a)], &o);
    assert!(placed(&p, a.key));
    frame(&mut p, &cam, &[&[b.clone(), a.clone()]], &o);
    assert!(placed(&p, a.key));
    assert!(!placed(&p, b.key));
    // A fresh placer prefers B's better rank: the hysteresis did it.
    let mut fresh = Placer::new();
    frame(&mut fresh, &cam, &[&[b.clone(), a.clone()]], &o);
    assert!(placed(&fresh, b.key) && !placed(&fresh, a.key));
}

#[test]
fn shown_label_is_not_pushed_out_by_a_higher_priority_one() {
    // Zooming in brings new candidates (a major road's number here) on top
    // of labels already shown: those stay.
    let cam = camera();
    let village = point(LabelKind::Village, 2, "Aubiere", at(&cam, [540.0, 1000.0]));
    let city = point(LabelKind::City, 0, "Clermont", at(&cam, [560.0, 1010.0]));
    let o = Opts::new();
    let mut p = Placer::new();
    frame(&mut p, &cam, &[core::slice::from_ref(&village)], &o);
    assert!(placed(&p, village.key));
    frame(&mut p, &cam, &[&[city.clone(), village.clone()]], &o);
    assert!(placed(&p, village.key) && !placed(&p, city.key));
}

#[test]
fn same_label_from_new_tile_keeps_opacity() {
    let cam = camera();
    let mut o = Opts::new();
    o.fade_s = FADE;
    // z14 tile: the street from x 100 to 1000, anchored in the middle.
    let z14 = [at(&cam, [100.0, 1170.0]), at(&cam, [1000.0, 1170.0])];
    let px = world_len(&z14) / 900.0;
    let a14 = street("Rue Blatin", &z14, 450.0 * px, 14);
    // z15 tile: the same street cut differently, its anchor 5 px further.
    let z15 = [at(&cam, [60.0, 1170.0]), at(&cam, [900.0, 1170.0])];
    let a15 = street("Rue Blatin", &z15, 495.0 * px, 15);
    let mut p = Placer::new();
    for _ in 0..20 {
        frame(&mut p, &cam, &[core::slice::from_ref(&a14)], &o);
    }
    assert_eq!(opacity(&p, a14.key), Some(1.0));
    let s14 = frame(&mut p, &cam, &[core::slice::from_ref(&a14)], &o);
    let s15 = frame(&mut p, &cam, &[core::slice::from_ref(&a15)], &o);
    assert_eq!(opacity(&p, a15.key), Some(1.0));
    assert!(!p.animating());
    // The z15 anchor really is 5 px further (zoom taken into account).
    let dx = s15[0].center[0] - s14[0].center[0];
    assert!((dx - 5.0).abs() < 0.5, "{dx}");
}

#[test]
fn rotation_keeps_labels_steady() {
    let mut cam = camera();
    let mut rng = Rng(2024);
    let mut cands = Vec::new();
    for i in 0..40 {
        let a = rng.f(0.0, 2.0 * core::f32::consts::PI);
        let d = rng.f(0.0, 480.0);
        let s = [540.0 + d * libm::cosf(a), 1170.0 + d * libm::sinf(a)];
        let text = alloc::format!("{} {i}", rng.pick(&WORDS));
        if i % 3 == 0 {
            let t = rng.f(0.0, core::f32::consts::PI);
            let (dx, dy) = (200.0 * libm::cosf(t), 200.0 * libm::sinf(t));
            cands.push(street_px(
                &cam,
                &text,
                [s[0] - dx, s[1] - dy],
                [s[0] + dx, s[1] + dy],
            ));
        } else {
            let kind = *rng.pick(&[
                LabelKind::Village,
                LabelKind::Poi(PoiClass::Bakery),
                LabelKind::Neighbourhood,
            ]);
            cands.push(point(kind, 3, &text, at(&cam, s)));
        }
    }
    let mut o = Opts::new();
    o.fade_s = FADE;
    let mut p = Placer::new();
    let mut history: Vec<Vec<bool>> = vec![Vec::new(); cands.len()];
    let mut last_anchor: Vec<Option<[f32; 2]>> = vec![None; cands.len()];
    let mut shown_lines = 0;
    for step in 0..=90 {
        cam.bearing_deg = f64::from(step);
        frame(&mut p, &cam, &[&cands], &o);
        for (i, c) in cands.iter().enumerate() {
            let l = p.labels.iter().find(|l| l.key == c.key && l.placed);
            history[i].push(l.is_some());
            if let (Some(l), Geom::Line { .. }) = (l, &c.geom) {
                shown_lines += 1;
                if let Some(prev) = last_anchor[i] {
                    let m = libm::hypotf(l.anchor[0] - prev[0], l.anchor[1] - prev[1]);
                    assert!(m <= 25.0, "line anchor moved {m} px in one step");
                }
            }
            last_anchor[i] = l.map(|l| l.anchor);
        }
    }
    assert!(shown_lines > 0);
    for (hi, h) in history.iter().enumerate() {
        for t1 in 0..h.len() {
            if !h[t1] {
                continue;
            }
            let Some(t2) = (t1 + 1..h.len()).find(|&t| !h[t]) else {
                continue;
            };
            if let Some(t3) = (t2 + 1..h.len()).find(|&t| h[t]) {
                let line: alloc::string::String =
                    h.iter().map(|&b| if b { '#' } else { '.' }).collect();
                assert!(t3 - t1 > 30, "label {hi} flickered: {line}");
            }
        }
    }
}

#[test]
fn driving_hides_other_pois() {
    let cam = camera();
    let other = point(
        LabelKind::Poi(PoiClass::Other),
        6,
        "Musee",
        at(&cam, [300.0, 600.0]),
    );
    let pharmacy = point(
        LabelKind::Poi(PoiClass::Pharmacy),
        4,
        "Pharmacie",
        at(&cam, [300.0, 1600.0]),
    );
    let tiles: [&[LabelCandidate]; 1] = [&[other.clone(), pharmacy.clone()]];
    let mut o = Opts::new();
    o.detail = Detail::Driving;
    let mut p = Placer::new();
    frame(&mut p, &cam, &tiles, &o);
    assert!(!placed(&p, other.key) && placed(&p, pharmacy.key));
    o.detail = Detail::Browsing;
    frame(&mut p, &cam, &tiles, &o);
    assert!(placed(&p, other.key) && placed(&p, pharmacy.key));
}

#[test]
fn house_numbers_near_destination_only() {
    let mut cam = camera();
    let dest = at(&cam, [540.0, 1170.0]);
    let lat = unproject(dest).lat.to_radians();
    let per_m = 1.0 / (EARTH_CIRCUMFERENCE_M * libm::cos(lat));
    let near = point(
        LabelKind::HouseNumber,
        7,
        "12",
        WorldPoint {
            x: dest.x,
            y: dest.y - 100.0 * per_m,
        },
    );
    let far = point(
        LabelKind::HouseNumber,
        7,
        "48",
        WorldPoint {
            x: dest.x,
            y: dest.y + 400.0 * per_m,
        },
    );
    let tiles: [&[LabelCandidate]; 1] = [&[near.clone(), far.clone()]];
    let mut o = Opts::new();
    o.detail = Detail::Driving;
    o.destination = Some(dest);
    let mut p = Placer::new();
    frame(&mut p, &cam, &tiles, &o);
    assert!(placed(&p, near.key), "100 m from the destination");
    assert!(!placed(&p, far.key), "400 m from the destination");
    // No destination, no house numbers while driving.
    o.destination = None;
    frame(&mut p, &cam, &tiles, &o);
    assert!(!placed(&p, near.key));

    o.detail = Detail::Browsing;
    frame(&mut p, &cam, &tiles, &o);
    assert!(!placed(&p, near.key) && !placed(&p, far.key));
    cam.zoom = 17.0;
    frame(&mut p, &cam, &tiles, &o);
    assert!(placed(&p, near.key));
}

#[test]
fn pois_appear_by_rank_as_the_zoom_grows() {
    let mut cam = camera();
    let poi = |rank: u16, x: f32, y: f32, id: u64| {
        let kind = LabelKind::Poi(PoiClass::Restaurant);
        LabelCandidate {
            rank,
            feature_id: Some(id),
            key: label_key(kind, "Chez", Some(id)),
            ..point(kind, 4, "Chez", at(&cam, [x, y]))
        }
    };
    let (r1, r3, r10) = (
        poi(1, 300.0, 700.0, 1),
        poi(3, 300.0, 1200.0, 2),
        poi(10, 300.0, 1700.0, 3),
    );
    let tiles: [&[LabelCandidate]; 1] = [&[r1.clone(), r3.clone(), r10.clone()]];
    let o = Opts::new();
    let shown = |p: &Placer| [r1.key, r3.key, r10.key].map(|k| placed(p, k));
    let mut p = Placer::new();
    // Same world points, so only the zoom filter decides (the screen is
    // big enough for all three at every zoom tried).
    for (zoom, want) in [
        // Below z14 only the best of each cell (z12-13 tiles carry just
        // those, copied by the packer).
        (13.5, [true, false, false]),
        (14.0, [true, false, false]),
        (15.0, [true, false, false]),
        (15.5, [true, true, false]),
        (16.5, [true, true, true]),
    ] {
        cam.zoom = zoom;
        frame(&mut p, &cam, &tiles, &o);
        assert_eq!(shown(&p), want, "zoom {zoom}");
    }
    assert_eq!(poi_max_rank(12.0), 1);
    assert_eq!(poi_max_rank(14.0), 1);
    assert_eq!(poi_max_rank(16.0), 8);
    assert!(poi_max_rank(30.0) == u16::MAX);
}

#[test]
fn unnamed_parkings_wait_for_z17_while_browsing() {
    let mut cam = camera();
    let poi = |kind: LabelKind, text: &str, s: [f32; 2], id: u64| LabelCandidate {
        feature_id: Some(id),
        key: label_key(kind, text, Some(id)),
        ..point(kind, 4, text, at(&cam, s))
    };
    let parking = LabelKind::Poi(PoiClass::Parking);
    let unnamed = poi(parking, "", [400.0, 900.0], 1);
    let named = poi(parking, "Parking Jaude", [700.0, 1200.0], 2);
    let fuel = poi(LabelKind::Poi(PoiClass::Fuel), "", [300.0, 1800.0], 3);
    let tiles: [&[LabelCandidate]; 1] = [&[unnamed.clone(), named.clone(), fuel.clone()]];
    let mut o = Opts::new();
    let mut p = Placer::new();
    frame(&mut p, &cam, &tiles, &o);
    assert!(!placed(&p, unnamed.key), "unnamed parking, browsing z16");
    assert!(placed(&p, named.key) && placed(&p, fuel.key));
    o.detail = Detail::Driving;
    frame(&mut p, &cam, &tiles, &o);
    assert!(placed(&p, unnamed.key), "driving keeps unnamed parkings");
    o.detail = Detail::Browsing;
    cam.zoom = 17.0;
    frame(&mut p, &cam, &tiles, &o);
    assert!(placed(&p, unnamed.key), "browsing z17");
}

#[test]
fn a_label_under_the_ui_keeps_its_spot_not_under_the_pin() {
    // Clermont-Ferrand under a marker (the UI): Cournon, overlapping it,
    // must not take its spot, so the city shows once the marker is gone.
    let cam = camera();
    let city = LabelCandidate {
        rank: 1,
        ..point(
            LabelKind::City,
            0,
            "Clermont-Ferrand",
            at(&cam, [540.0, 1000.0]),
        )
    };
    let town = LabelCandidate {
        rank: 5,
        ..point(LabelKind::Town, 0, "Cournon", at(&cam, [560.0, 1050.0]))
    };
    let tiles: [&[LabelCandidate]; 1] = [&[city.clone(), town.clone()]];
    let mut o = Opts::new();
    let mut p = Placer::new();
    frame(&mut p, &cam, &tiles, &o);
    assert!(placed(&p, city.key) && !placed(&p, town.key), "together");
    let mut p = Placer::new();
    // Covers the city's box (y 967-1033), not the town's (from y 1017).
    o.covered = vec![[300.0, 900.0, 780.0, 1000.0]];
    frame(&mut p, &cam, &tiles, &o);
    assert!(!placed(&p, city.key) && !placed(&p, town.key), "spot kept");
    o.covered.clear();
    frame(&mut p, &cam, &tiles, &o);
    assert!(
        placed(&p, city.key) && !placed(&p, town.key),
        "the city is back"
    );
    // The pin or the puck hide a label without keeping its spot: the pin
    // stays over it, its neighbours show.
    let mut p = Placer::new();
    o.markers = vec![[300.0, 900.0, 780.0, 1000.0]];
    frame(&mut p, &cam, &tiles, &o);
    assert!(
        !placed(&p, city.key) && placed(&p, town.key),
        "under the pin"
    );
}

#[test]
fn a_new_label_cut_by_the_edge_waits() {
    // Its anchor is on screen but its text runs past the left edge: a new
    // label waits until it fits, so another anchor of the same street (or
    // a neighbour) shows whole instead.
    let cam = camera();
    let cut = point(
        LabelKind::Town,
        0,
        "Clermont-Ferrand",
        at(&cam, [10.0, 1000.0]),
    );
    let mut p = Placer::new();
    frame(&mut p, &cam, &[core::slice::from_ref(&cut)], &Opts::new());
    assert!(!placed(&p, cut.key));
}

#[test]
fn a_label_at_the_edge_stays_while_panning_out() {
    // A street name sliding past the right edge stays shown (no fade).
    let mut cam = camera();
    let c = street_px(&cam, "Rue Blatin", [700.0, 1000.0], [1060.0, 1000.0]);
    let mut o = Opts::new();
    o.fade_s = FADE;
    let mut p = Placer::new();
    for _ in 0..30 {
        frame(&mut p, &cam, &[core::slice::from_ref(&c)], &o);
    }
    assert_eq!(opacity(&p, c.key), Some(1.0));
    // Pan 10 px a frame until the text runs 150 px past the edge.
    let ppx = 1.0 / (256.0 * libm::exp2(cam.zoom) * cam.pixel_ratio);
    for _ in 0..15 {
        cam.center.x -= 10.0 * ppx;
        frame(&mut p, &cam, &[core::slice::from_ref(&c)], &o);
    }
    assert_eq!(opacity(&p, c.key), Some(1.0), "still shown at the edge");
}

#[test]
fn place_names_hide_nothing_below() {
    // A pharmacy shown, then a neighbourhood name lands on it (as when a
    // zoom level brings it in): both show, the name drawn on top.
    let cam = camera();
    let kind = LabelKind::Poi(PoiClass::Pharmacy);
    let poi = LabelCandidate {
        rank: 1,
        feature_id: Some(9),
        key: label_key(kind, "Pharmacie Psaltis", Some(9)),
        ..point(kind, 4, "Pharmacie Psaltis", at(&cam, [540.0, 1000.0]))
    };
    let hood = point(
        LabelKind::Neighbourhood,
        2,
        "JAUDE",
        at(&cam, [560.0, 1010.0]),
    );
    let o = Opts::new();
    let mut p = Placer::new();
    frame(&mut p, &cam, &[core::slice::from_ref(&poi)], &o);
    let s = frame(&mut p, &cam, &[&[hood.clone(), poi.clone()]], &o);
    assert!(placed(&p, poi.key) && placed(&p, hood.key));
    let hood_color = o.palette.neighbourhood.color;
    let first_hood = s.iter().position(|s| s.fill == hood_color).unwrap();
    let last_poi = s.iter().rposition(|s| s.fill != hood_color).unwrap();
    assert!(last_poi < first_hood, "the name is drawn over the icon");
    // Place names still keep clear of each other.
    let town = point(LabelKind::Town, 0, "Riom", at(&cam, [550.0, 1005.0]));
    let mut p = Placer::new();
    frame(&mut p, &cam, &[&[town.clone(), hood.clone()]], &o);
    assert!(placed(&p, town.key) && !placed(&p, hood.key));
}

#[test]
fn a_shown_poi_stays_while_its_name_is_on_screen() {
    // A POI with a long name slides out to the left: the icon leaves first,
    // the label stays while its name is still on screen.
    let mut cam = camera();
    let kind = LabelKind::Poi(PoiClass::Restaurant);
    let text = "Restaurant Le Grand Bouillon de la Place de Jaude et du Marche";
    let c = LabelCandidate {
        rank: 1,
        feature_id: Some(3),
        key: label_key(kind, text, Some(3)),
        ..point(kind, 4, text, at(&cam, [120.0, 1000.0]))
    };
    let mut o = Opts::new();
    o.fade_s = FADE;
    let mut p = Placer::new();
    for _ in 0..30 {
        frame(&mut p, &cam, &[core::slice::from_ref(&c)], &o);
    }
    assert_eq!(opacity(&p, c.key), Some(1.0));
    // Pan left 10 px a frame until the icon is 450 px past the edge (the
    // name is longer than that).
    let ppx = 1.0 / (256.0 * libm::exp2(cam.zoom) * cam.pixel_ratio);
    for _ in 0..57 {
        cam.center.x += 10.0 * ppx;
        frame(&mut p, &cam, &[core::slice::from_ref(&c)], &o);
    }
    let a = cam.world_to_screen(c.anchor().unwrap()).unwrap();
    assert!(a[0] < -420.0, "{a:?}");
    assert!(
        p.shown_boxes().iter().any(|b| b[2] > 0.0),
        "part of it on screen"
    );
    assert_eq!(opacity(&p, c.key), Some(1.0), "name still on screen");
}

#[test]
fn the_frame_cap_keeps_shown_labels() {
    // A shown POI in a far tile, then a near tile full of new candidates:
    // the cap must not drop the shown one.
    let cam = camera();
    let kind = LabelKind::Poi(PoiClass::Pharmacy);
    let shown = LabelCandidate {
        rank: 1,
        feature_id: Some(1),
        key: label_key(kind, "Pharmacie", Some(1)),
        ..point(kind, 4, "Pharmacie", at(&cam, [540.0, 1170.0]))
    };
    let o = Opts::new();
    let mut p = Placer::new();
    frame(&mut p, &cam, &[core::slice::from_ref(&shown)], &o);
    assert!(placed(&p, shown.key));
    let other = LabelKind::Poi(PoiClass::Other);
    let near: Vec<LabelCandidate> = (0..MAX_FRAME_CANDIDATES as u64 + 50)
        .map(|i| {
            let (x, y) = ((i % 40) as f32 * 27.0, (i / 40) as f32 * 40.0);
            LabelCandidate {
                rank: 1,
                feature_id: Some(100 + i),
                key: label_key(other, "x", Some(100 + i)),
                ..point(other, 6, "x", at(&cam, [x, y]))
            }
        })
        .collect();
    frame(&mut p, &cam, &[&near, core::slice::from_ref(&shown)], &o);
    assert!(placed(&p, shown.key));
}

#[test]
fn equal_house_numbers_are_not_repeats() {
    // Two streets' number 12, 150 px apart: both show.
    let mut cam = camera();
    cam.zoom = 17.0;
    let a = point(LabelKind::HouseNumber, 7, "12", at(&cam, [400.0, 1000.0]));
    let b = point(LabelKind::HouseNumber, 7, "12", at(&cam, [550.0, 1000.0]));
    let mut p = Placer::new();
    frame(&mut p, &cam, &[&[a, b]], &Opts::new());
    assert_eq!(p.labels.iter().filter(|l| l.placed).count(), 2);
}

#[test]
fn repeated_names_are_spaced() {
    let cam = camera();
    let pts = [at(&cam, [540.0, 50.0]), at(&cam, [540.0, 2290.0])];
    let px = world_len(&pts) / 2240.0;
    let cands: Vec<_> = (1..22)
        .map(|i| street("Rue Blatin", &pts, f64::from(i) * 100.0 * px, 15))
        .collect();
    let mut p = Placer::new();
    frame(&mut p, &cam, &[&cands], &Opts::new());
    let shown: Vec<[f32; 2]> = p
        .labels
        .iter()
        .filter(|l| l.placed)
        .map(|l| l.anchor)
        .collect();
    assert!(shown.len() >= 2, "{}", shown.len());
    for (i, a) in shown.iter().enumerate() {
        for b in &shown[i + 1..] {
            let d = libm::hypotf(a[0] - b[0], a[1] - b[1]);
            assert!(d >= LABEL_REPEAT_PX * RATIO, "{d}");
        }
    }
    // Unnamed fuel stations share one key but are not repeats.
    let f1 = point(
        LabelKind::Poi(PoiClass::Fuel),
        4,
        "",
        at(&cam, [300.0, 1000.0]),
    );
    let f2 = point(
        LabelKind::Poi(PoiClass::Fuel),
        4,
        "",
        at(&cam, [500.0, 1000.0]),
    );
    let mut p = Placer::new();
    frame(&mut p, &cam, &[&[f1, f2]], &Opts::new());
    assert_eq!(p.labels.iter().filter(|l| l.placed).count(), 2);
}

#[test]
fn candidate_anchor_is_the_placed_point() {
    let cam = camera();
    let p = at(&cam, [300.0, 400.0]);
    assert_eq!(point(LabelKind::Town, 0, "Riom", p).anchor(), Some(p));
    let s = street_px(&cam, "Rue Blatin", [100.0, 1000.0], [900.0, 1000.0]);
    let mid = cam.world_to_screen(s.anchor().unwrap()).unwrap();
    assert!((mid[0] - 500.0).abs() < 0.01 && (mid[1] - 1000.0).abs() < 0.01);
    let mut bad = s.clone();
    if let Geom::Line { anchor_m, .. } = &mut bad.geom {
        *anchor_m = f32::NAN;
    }
    assert_eq!(bad.anchor(), None);
}

#[test]
fn nearest_candidate_keeps_the_shown_label() {
    // "Riom" shown twice, 800 px apart. A new candidate appears 100 px from
    // the second, close enough to match it but too close to the first to be
    // placed (a repeat): it must not take the second's opacity away.
    let cam = camera();
    let town = |y: f32| point(LabelKind::Town, 0, "Riom", at(&cam, [540.0, y]));
    let (a, b, near_b) = (town(200.0), town(1000.0), town(900.0));
    let mut o = Opts::new();
    o.fade_s = FADE;
    let mut p = Placer::new();
    for _ in 0..20 {
        frame(&mut p, &cam, &[&[a.clone(), b.clone()]], &o);
    }
    assert_eq!(p.labels.iter().filter(|l| l.opacity == 1.0).count(), 2);
    frame(&mut p, &cam, &[&[a.clone(), near_b.clone(), b.clone()]], &o);
    let shown: Vec<f32> = p
        .labels
        .iter()
        .filter(|l| l.placed)
        .map(|l| l.opacity)
        .collect();
    assert_eq!(shown, vec![1.0, 1.0]);
    assert!(!p.animating());
}

#[test]
fn nearby_unnamed_pois_settle() {
    // Two unnamed parkings 100 px apart (within LABEL_MATCH_PX); the
    // better-ranked one is blocked by a town. With a still camera the other
    // must reach opacity 1 and the fades must end (with one key for both it
    // stayed at 5 % and flickered).
    let cam = camera();
    let parking = |s: [f32; 2], rank: u16, id: u64| {
        let kind = LabelKind::Poi(PoiClass::Parking);
        LabelCandidate {
            rank,
            feature_id: Some(id),
            key: label_key(kind, "", Some(id)),
            ..point(kind, 4, "", at(&cam, s))
        }
    };
    let blocked = parking([540.0, 1000.0], 1, 10);
    let shown = parking([540.0, 1100.0], 5, 11);
    let town = point(LabelKind::Town, 0, "Riom", at(&cam, [540.0, 1000.0]));
    let mut o = Opts::new();
    // Driving: browsing hides unnamed parkings at this zoom.
    o.detail = Detail::Driving;
    o.fade_s = FADE;
    let mut p = Placer::new();
    let tiles = [town, blocked, shown.clone()];
    for _ in 0..60 {
        frame(&mut p, &cam, &[&tiles], &o);
    }
    assert_eq!(opacity(&p, shown.key), Some(1.0));
    assert!(!p.animating());
}

#[test]
fn fades_and_stops_animating() {
    let cam = camera();
    let c = point(LabelKind::Town, 0, "Riom", at(&cam, [540.0, 900.0]));
    let mut o = Opts::new();
    o.fade_s = FADE;
    let mut p = Placer::new();
    let s = frame(&mut p, &cam, &[core::slice::from_ref(&c)], &o);
    let op = opacity(&p, c.key).unwrap();
    assert!(op > 0.0 && op < 1.0, "{op}");
    assert!(s.iter().all(|s| s.opacity == op));
    assert!(p.animating());
    // 150 ms in all.
    for _ in 1..18 {
        frame(&mut p, &cam, &[core::slice::from_ref(&c)], &o);
    }
    assert_eq!(opacity(&p, c.key), Some(1.0));
    assert!(!p.animating());
    // Snapping.
    o.fade_s = 0.0;
    let mut p = Placer::new();
    frame(&mut p, &cam, &[core::slice::from_ref(&c)], &o);
    assert_eq!(opacity(&p, c.key), Some(1.0));
    assert!(!p.animating());
}

#[test]
fn hidden_label_fades_out_without_boxes() {
    let cam = camera();
    let a = point(LabelKind::Village, 2, "Aubiere", at(&cam, [540.0, 1000.0]));
    let mut o = Opts::new();
    o.fade_s = FADE;
    let mut p = Placer::new();
    for _ in 0..20 {
        frame(&mut p, &cam, &[core::slice::from_ref(&a)], &o);
    }
    // The UI covers it: Aubiere fades out.
    o.markers = vec![[400.0, 950.0, 700.0, 1050.0]];
    let s = frame(&mut p, &cam, &[core::slice::from_ref(&a)], &o);
    assert!(!placed(&p, a.key));
    let op = opacity(&p, a.key).unwrap();
    assert!(op > 0.0 && op < 1.0);
    assert!(s.iter().any(|s| s.opacity == op));
    assert!(p.animating());
    let fading = p.labels.iter().find(|l| l.key == a.key).unwrap();
    assert_eq!(fading.boxes.0, fading.boxes.1);
    for _ in 0..20 {
        frame(&mut p, &cam, &[core::slice::from_ref(&a)], &o);
    }
    assert_eq!(opacity(&p, a.key), None);
    assert!(!p.animating());
}

#[test]
fn price_tag_shows_on_fuel() {
    let cam = camera();
    let mut fuel = point(
        LabelKind::Poi(PoiClass::Fuel),
        4,
        "Total",
        at(&cam, [300.0, 1000.0]),
    );
    fuel.feature_id = Some(7);
    let mut o = Opts::new();
    let mut p = Placer::new();
    let pill = |s: &[Sprite], o: &Opts| {
        let pal = &o.palette;
        s.iter()
            .any(|s| s.fill == pal.price_fill && s.halo == pal.price_border)
    };
    let s = frame(&mut p, &cam, &[core::slice::from_ref(&fuel)], &o);
    assert!(!pill(&s, &o));
    o.prices = PriceTags::new(vec![(7, "1,79 €".to_string())]);
    let s = frame(&mut p, &cam, &[core::slice::from_ref(&fuel)], &o);
    assert!(pill(&s, &o));
    assert_eq!(s.len(), 2 + 3 + 6 + 5);
    // Another id: no pill.
    fuel.feature_id = Some(8);
    let s = frame(&mut p, &cam, &[&[fuel]], &o);
    assert!(!pill(&s, &o));
}

#[test]
fn price_tags_are_capped_and_sorted() {
    let long = "1,79 € · 3 j · un texte bien trop long".to_string();
    let mut tags: Vec<(u64, String)> = (0..MAX_PRICE_TAGS as u64 + 10)
        .rev()
        .map(|i| (i, "1".to_string()))
        .collect();
    tags[0] = (1_000_000, long.clone());
    let p = PriceTags::new(tags);
    assert!(p.tags.len() <= MAX_PRICE_TAGS);
    assert!(p.tags.windows(2).all(|w| w[0].0 < w[1].0));
    let cut = p.get(1_000_000).unwrap();
    assert_eq!(cut.chars().count(), MAX_PRICE_CHARS);
    assert!(long.starts_with(cut));
    assert_eq!(p.get(u64::MAX), None);
}

#[test]
fn line_behind_camera_is_skipped() {
    let mut cam = camera();
    cam.pitch_deg = 60.0;
    // Local px straight below the center, converted to world (bearing 0).
    let s = 256.0 * f64::from(RATIO) * libm::exp2(cam.zoom);
    let local = |y: f64| WorldPoint {
        x: cam.center.x,
        y: cam.center.y + y / s,
    };
    assert!(cam.world_to_screen(local(1300.0)).is_some());
    assert!(cam.world_to_screen(local(5000.0)).is_none());
    // From on screen to behind the camera, anchored on screen.
    let pts = [local(1000.0), local(5000.0)];
    let c = street("Rue", &pts, 300.0 / s, 15);
    let mut p = Placer::new();
    let sprites = frame(&mut p, &cam, &[core::slice::from_ref(&c)], &Opts::new());
    assert!(sprites.is_empty() && !placed(&p, c.key));
    // The same anchor on a line that stays in front of the camera shows.
    let pts = [local(1000.0), local(1450.0)];
    let c = street("Rue", &pts, 225.0 / s, 15);
    frame(&mut p, &cam, &[core::slice::from_ref(&c)], &Opts::new());
    assert!(placed(&p, c.key));
}

#[test]
fn keepout_debug_hides_points() {
    let k = Keepout {
        points: vec![WorldPoint {
            x: 0.123_456,
            y: 0.654_321,
        }],
        half_width_px: 9.0,
    };
    let s = alloc::format!("{k:?}");
    assert!(!s.contains("123") && !s.contains("654"), "{s}");
}

#[test]
fn off_screen_route_does_not_use_up_the_budget() {
    let cam = camera();
    let half = 8.0 * RATIO;
    // 3000 points zigzagging far above the screen, then down across it.
    let mut points: Vec<WorldPoint> = (0..3000)
        .map(|i| {
            let x = 540.0 + if i % 2 == 0 { -10.0 } else { 10.0 };
            at(&cam, [x, -63_000.0 + 20.0 * i as f32])
        })
        .collect();
    let (ra, rb) = ([540.0, -100.0], [540.0, 2440.0]);
    points.push(at(&cam, ra));
    points.push(at(&cam, rb));
    let mut o = Opts::new();
    o.route = vec![Keepout {
        points,
        half_width_px: half,
    }];
    let mut rng = Rng(11);
    let cands: Vec<_> = (0..200)
        .map(|_| {
            let s = [540.0 + rng.f(-250.0, 250.0), rng.f(0.0, 2340.0)];
            point(LabelKind::Village, 2, rng.pick(&WORDS), at(&cam, s))
        })
        .collect();
    let mut p = Placer::new();
    frame(&mut p, &cam, &[&cands], &o);
    assert!(!p.shown_boxes().is_empty());
    let r = half + ROUTE_CLEARANCE_PX * RATIO;
    for b in p.shown_boxes() {
        assert!(
            seg_rect_dist2(ra, rb, *b) >= r * r,
            "a label covers the route"
        );
    }
}

#[test]
fn fading_labels_are_drawn_first() {
    let cam = camera();
    let poi = point(
        LabelKind::Poi(PoiClass::Pharmacy),
        4,
        "Pharmacie",
        at(&cam, [540.0, 1000.0]),
    );
    let mut o = Opts::new();
    o.fade_s = FADE;
    let mut p = Placer::new();
    for _ in 0..20 {
        frame(&mut p, &cam, &[core::slice::from_ref(&poi)], &o);
    }
    // The UI covers the POI (it fades out) while a city shows elsewhere.
    o.markers = vec![[400.0, 950.0, 900.0, 1050.0]];
    let city = point(LabelKind::City, 0, "Clermont", at(&cam, [540.0, 1300.0]));
    let s = frame(&mut p, &cam, &[&[poi.clone(), city.clone()]], &o);
    assert!(placed(&p, city.key) && !placed(&p, poi.key));
    let is_city = |s: &Sprite| s.fill == o.palette.city.color;
    let first_city = s.iter().position(is_city).unwrap();
    let last_poi = s.iter().rposition(|s| !is_city(s)).unwrap();
    assert!(
        last_poi < first_city,
        "the fading POI is drawn over the city"
    );
}

/// A POI as a tile would give it.
fn poi(cam: &Camera, class: PoiClass, text: &str, id: u64, s: [f32; 2]) -> LabelCandidate {
    let kind = LabelKind::Poi(class);
    LabelCandidate {
        feature_id: Some(id),
        key: label_key(kind, text, Some(id)),
        ..point(kind, 4, text, at(cam, s))
    }
}

const SLOP: f32 = 8.0;

#[test]
fn hit_finds_the_icon_and_its_name() {
    let cam = camera();
    let c = poi(&cam, PoiClass::Pharmacy, "Delille", 9, [540.0, 1000.0]);
    let mut p = Placer::new();
    assert_eq!(p.hit([540.0, 1000.0], SLOP), None, "nothing placed yet");
    frame(&mut p, &cam, &[core::slice::from_ref(&c)], &Opts::new());
    let b = p.shown_boxes()[0];
    let hit = p.hit([540.0, 1000.0], SLOP).expect("on the disc");
    assert_eq!((hit.key, hit.kind), (c.key, c.kind));
    assert_eq!(Some(hit.world), c.anchor());
    let last_letter = [b[2] - LABEL_PADDING_PX * RATIO - 2.0, 1000.0];
    assert!(
        p.hit(last_letter, 0.0).is_some(),
        "on the name's last letter"
    );
    assert!(p.hit([b[2] + 6.0, 1000.0], SLOP).is_some(), "6 px outside");
    assert!(p.hit([540.0, b[3] + 6.0], SLOP).is_some(), "6 px below");
    assert_eq!(p.hit([b[2] + 20.0, 1000.0], SLOP), None, "20 px outside");
    assert_eq!(p.hit([540.0, b[1] - 20.0], SLOP), None, "20 px above");
    assert_eq!(p.hit([f32::NAN, 1000.0], SLOP), None);
    assert_eq!(p.hit([b[2] + 20.0, 1000.0], f32::INFINITY), None);
    let shown = alloc::format!("{hit:?}");
    assert!(shown.contains("key: \"<hidden>\"") && shown.contains("world: \"<hidden>\""));
    assert!(!shown.contains(&hit.key.to_string()));
}

#[test]
fn hit_takes_the_nearest_of_two_icons() {
    let cam = camera();
    let a = poi(&cam, PoiClass::Pharmacy, "", 1, [480.0, 1000.0]);
    let b = poi(&cam, PoiClass::Bakery, "", 2, [600.0, 1000.0]);
    let tiles = [a.clone(), b.clone()];
    let mut p = Placer::new();
    frame(&mut p, &cam, &[&tiles], &Opts::new());
    assert!(placed(&p, a.key) && placed(&p, b.key));
    // Both boxes are within the slop.
    assert_eq!(p.hit([535.0, 1000.0], 60.0).unwrap().key, a.key);
    assert_eq!(p.hit([545.0, 1000.0], 60.0).unwrap().key, b.key);
}

#[test]
fn place_name_wins_over_an_icon_under_it() {
    let cam = camera();
    let c = poi(&cam, PoiClass::Pharmacy, "Psaltis", 9, [540.0, 1000.0]);
    let hood = point(
        LabelKind::Neighbourhood,
        2,
        "JAUDE",
        at(&cam, [560.0, 1010.0]),
    );
    let tiles = [c.clone(), hood.clone()];
    let mut p = Placer::new();
    frame(&mut p, &cam, &[&tiles], &Opts::new());
    assert!(placed(&p, c.key) && placed(&p, hood.key));
    // On the disc's center, under the name.
    assert_eq!(p.hit([540.0, 1000.0], SLOP).unwrap().key, hood.key);
}

#[test]
fn fading_label_is_not_hit() {
    let cam = camera();
    let c = poi(&cam, PoiClass::Pharmacy, "Delille", 9, [540.0, 1000.0]);
    let tiles: [&[LabelCandidate]; 1] = [core::slice::from_ref(&c)];
    let mut o = Opts::new();
    o.fade_s = FADE;
    let mut p = Placer::new();
    for _ in 0..30 {
        frame(&mut p, &cam, &tiles, &o);
    }
    assert!(p.hit([540.0, 1000.0], SLOP).is_some());
    o.covered = vec![[300.0, 900.0, 780.0, 1100.0]];
    frame(&mut p, &cam, &tiles, &o);
    assert!(opacity(&p, c.key).is_some_and(|v| v > 0.0), "still drawn");
    assert_eq!(p.hit([540.0, 1000.0], SLOP), None);
}

#[test]
fn streets_and_house_numbers_are_not_hit() {
    let mut cam = camera();
    cam.zoom = 17.0;
    let street = street_px(&cam, "Rue Blatin", [240.0, 600.0], [840.0, 600.0]);
    let mut road = street_px(&cam, "D 2089", [240.0, 900.0], [840.0, 900.0]);
    road.kind = LabelKind::RoadRef;
    road.key = label_key(road.kind, &road.text, None);
    let number = point(LabelKind::HouseNumber, 7, "12", at(&cam, [540.0, 1200.0]));
    let tiles = [street.clone(), road.clone(), number.clone()];
    let mut p = Placer::new();
    frame(&mut p, &cam, &[&tiles], &Opts::new());
    for c in &tiles {
        assert!(placed(&p, c.key));
    }
    for y in [600.0, 900.0, 1200.0] {
        assert_eq!(p.hit([540.0, y], SLOP), None);
    }
}
