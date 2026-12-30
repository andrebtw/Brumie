// SPDX-License-Identifier: GPL-3.0-or-later
//! Heading-up follow camera for driving: the puck sits low, centered unless
//! the UI covers one side ([`FollowCamera::set_puck_x`]), the
//! map turns so the direction of travel points up, and the zoom follows speed
//! and the next maneuver. Stepped once per frame; no allocation, no clock.

use super::{Camera, CameraPose, MAX_STEP_S};
use crate::geo::WorldPoint;

/// Camera pitch while following.
pub const FOLLOW_PITCH_DEG: f64 = 50.0;
/// Where the puck sits on screen, as a fraction of the height from the top.
pub const PUCK_SCREEN_Y: f64 = 0.75;
/// How near a side edge the puck may sit, as a fraction of the width.
const PUCK_EDGE_X: f64 = 0.1;
/// Time constant of the zoom smoothing.
pub const FOLLOW_ZOOM_TAU_S: f64 = 1.0;
/// Time constant of the bearing smoothing.
pub const FOLLOW_BEARING_TAU_S: f64 = 0.3;
/// Time constant of the move into follow mode (pitch and puck position).
pub const FOLLOW_ENTER_TAU_S: f64 = 0.4;

/// Zoom curve points: (speed km/h, zoom), linear in between.
const ZOOM_CURVE: [(f64, f64); 5] = [
    (20.0, 17.5),
    (50.0, 16.8),
    (80.0, 16.1),
    (110.0, 15.5),
    (130.0, 15.1),
];
/// Within this distance of a maneuver the zoom grows.
const MANEUVER_ZOOM_RANGE_M: f64 = 300.0;
/// Most zoom added right at the maneuver.
const MANEUVER_ZOOM_BOOST: f64 = 0.6;
const MIN_FOLLOW_ZOOM: f64 = 15.0;
const MAX_FOLLOW_ZOOM: f64 = 18.0;

/// What the follow camera needs each frame.
#[derive(Clone, Copy, PartialEq)]
pub struct FollowInput {
    pub puck: WorldPoint,
    pub heading_deg: f32,
    pub speed_mps: f32,
    /// Distance to the next maneuver; `INFINITY` when there is none.
    pub distance_to_maneuver_m: f64,
}

/// Follow camera state: the puck's screen point, which glides from where it
/// was to its place low on the screen. Zoom, bearing and pitch are read from
/// the camera itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowCamera {
    puck_px: Option<[f64; 2]>,
    /// Where the puck sits across the screen, as a fraction of the width.
    puck_x: f64,
}

impl Default for FollowCamera {
    fn default() -> Self {
        FollowCamera {
            puck_px: None,
            puck_x: 0.5,
        }
    }
}

impl core::fmt::Debug for FollowInput {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FollowInput")
            .field("puck", &format_args!("<hidden>"))
            .field("heading_deg", &self.heading_deg)
            .field("speed_mps", &self.speed_mps)
            .field("distance_to_maneuver_m", &self.distance_to_maneuver_m)
            .finish()
    }
}

/// Target zoom for a speed and the distance to the next maneuver.
pub fn follow_zoom(speed_mps: f32, distance_to_maneuver_m: f64) -> f64 {
    let kmh = if speed_mps.is_nan() {
        0.0
    } else {
        f64::from(speed_mps) * 3.6
    };
    let mut zoom = ZOOM_CURVE[0].1;
    if kmh >= ZOOM_CURVE[ZOOM_CURVE.len() - 1].0 {
        zoom = ZOOM_CURVE[ZOOM_CURVE.len() - 1].1;
    } else {
        for pair in ZOOM_CURVE.windows(2) {
            let ((s0, z0), (s1, z1)) = (pair[0], pair[1]);
            if kmh >= s0 && kmh < s1 {
                zoom = z0 + (z1 - z0) * (kmh - s0) / (s1 - s0);
                break;
            }
        }
    }
    let d = if distance_to_maneuver_m.is_nan() {
        f64::INFINITY
    } else {
        distance_to_maneuver_m
    };
    if d < MANEUVER_ZOOM_RANGE_M {
        zoom += MANEUVER_ZOOM_BOOST * (1.0 - d.max(0.0) / MANEUVER_ZOOM_RANGE_M);
    }
    zoom.clamp(MIN_FOLLOW_ZOOM, MAX_FOLLOW_ZOOM)
}

/// Share of the gap closed in `dt_s` with time constant `tau_s`.
fn blend(dt_s: f64, tau_s: f64) -> f64 {
    1.0 - libm::exp(-dt_s / tau_s)
}

impl FollowCamera {
    pub fn new() -> Self {
        Self::default()
    }

    /// Puts the puck at `fraction` of the screen width from the left (0.5 at
    /// first), at most to a tenth of the width from an edge; the next steps
    /// glide there. A NaN counts as 0.5.
    pub fn set_puck_x(&mut self, fraction: f64) {
        self.puck_x = if fraction.is_nan() {
            0.5
        } else {
            fraction.clamp(PUCK_EDGE_X, 1.0 - PUCK_EDGE_X)
        };
    }

    /// The puck's place on `camera`'s screen, in px.
    fn target_px(&self, camera: &Camera) -> [f64; 2] {
        [
            self.puck_x * f64::from(camera.width),
            PUCK_SCREEN_Y * f64::from(camera.height),
        ]
    }

    /// The bearing that draws the road ahead straight up from the puck.
    /// Parallel lines meet above the screen center on a tilted map, so with
    /// the puck beside the center the view turns a little away from the
    /// heading: the lines along the heading then meet above the puck.
    fn bearing_goal(&self, camera: &Camera, heading_deg: f32) -> f64 {
        f64::from(heading_deg) - camera.upright_offset_deg(self.target_px(camera)[0])
    }

    /// Forgets the puck's screen point, so the next step glides in again.
    /// Call it when follow mode is entered.
    pub fn reset(&mut self) {
        self.puck_px = None;
    }

    /// True when `camera` has reached the follow pose for `input` (zoom
    /// within 0.005, bearing and pitch within 0.05 degrees, the puck within
    /// half a pixel of its place), so redrawing can stop until something
    /// changes. False before the first [`Self::step`].
    pub fn settled(&self, camera: &Camera, input: &FollowInput) -> bool {
        let Some(at) = self.puck_px else {
            return false;
        };
        let pose = camera.pose();
        let target = self.target_px(camera);
        let zoom_ok =
            libm::fabs(pose.zoom - follow_zoom(input.speed_mps, input.distance_to_maneuver_m))
                < 0.005;
        let bearing_ok = !input.heading_deg.is_finite() || {
            let diff = libm::fabs(libm::fmod(
                self.bearing_goal(camera, input.heading_deg) - pose.bearing_deg,
                360.0,
            ));
            diff.min(360.0 - diff) < 0.05
        };
        let pitch_ok = libm::fabs(pose.pitch_deg - FOLLOW_PITCH_DEG) < 0.05;
        let puck_ok = libm::hypot(at[0] - target[0], at[1] - target[1]) < 0.5;
        zoom_ok && bearing_ok && pitch_ok && puck_ok
    }

    /// Moves `camera` toward the follow pose by `dt_s` seconds (NaN or
    /// negative counts as 0, over [`MAX_STEP_S`] is clamped).
    pub fn step(&mut self, camera: &mut Camera, input: &FollowInput, dt_s: f64) {
        let dt = if dt_s.is_nan() {
            0.0
        } else {
            dt_s.clamp(0.0, MAX_STEP_S)
        };
        let pose = camera.pose();

        let zoom_goal = follow_zoom(input.speed_mps, input.distance_to_maneuver_m);
        let zoom = pose.zoom + (zoom_goal - pose.zoom) * blend(dt, FOLLOW_ZOOM_TAU_S);

        let bearing = if input.heading_deg.is_finite() {
            let diff = libm::fmod(
                self.bearing_goal(camera, input.heading_deg) - pose.bearing_deg,
                360.0,
            );
            let delta = if diff > 180.0 {
                diff - 360.0
            } else if diff < -180.0 {
                diff + 360.0
            } else {
                diff
            };
            pose.bearing_deg + delta * blend(dt, FOLLOW_BEARING_TAU_S)
        } else {
            pose.bearing_deg
        };

        let enter = blend(dt, FOLLOW_ENTER_TAU_S);
        let pitch = pose.pitch_deg + (FOLLOW_PITCH_DEG - pose.pitch_deg) * enter;

        let target = self.target_px(camera);
        let from = match self.puck_px {
            Some(p) => p,
            None => match camera.world_to_screen(input.puck) {
                Some([x, y]) if x.is_finite() && y.is_finite() => [f64::from(x), f64::from(y)],
                _ => target,
            },
        };
        // Far-away starts begin at most about one screen from the target.
        let reach = f64::from(camera.width.max(camera.height));
        let from = [
            from[0].clamp(target[0] - reach, target[0] + reach),
            from[1].clamp(target[1] - reach, target[1] + reach),
        ];
        let at = [
            from[0] + (target[0] - from[0]) * enter,
            from[1] + (target[1] - from[1]) * enter,
        ];
        self.puck_px = Some(at);

        // Turn and zoom first so the center is exact for the final view.
        camera.set_pose(CameraPose {
            zoom,
            bearing_deg: bearing,
            pitch_deg: pitch,
            ..pose
        });
        let center = camera.center_for(input.puck, [at[0] as f32, at[1] as f32]);
        camera.set_pose(CameraPose {
            center,
            zoom,
            bearing_deg: bearing,
            pitch_deg: pitch,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn follow_input_debug_hides_the_position() {
        let i = FollowInput {
            puck: WorldPoint {
                x: 0.123_456,
                y: 0.654_321,
            },
            heading_deg: 10.0,
            speed_mps: 5.0,
            distance_to_maneuver_m: 100.0,
        };
        let s = format!("{i:?}");
        assert!(s.contains("<hidden>") && !s.contains("123456") && !s.contains("654321"));
    }

    const W: u32 = 800;
    const H: u32 = 600;

    fn cam() -> Camera {
        Camera {
            // A few hundred px from the puck at this zoom.
            center: WorldPoint {
                x: 0.500_05,
                y: 0.499_95,
            },
            zoom: 14.0,
            width: W,
            height: H,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        }
    }

    #[test]
    fn settles_and_unsettles() {
        let mut c = cam();
        let mut f = FollowCamera::new();
        let i = input(0.0);
        assert!(!f.settled(&c, &i), "not before the first step");
        f.step(&mut c, &i, 0.1);
        assert!(!f.settled(&c, &i), "still gliding after one step");
        for _ in 0..300 {
            f.step(&mut c, &i, 0.1);
        }
        assert!(f.settled(&c, &i), "settled after 30 s");
        assert!(!f.settled(&c, &input(90.0)), "a new heading unsettles");
        f.reset();
        assert!(!f.settled(&c, &i), "reset unsettles");
    }

    fn input(heading: f32) -> FollowInput {
        FollowInput {
            puck: WorldPoint { x: 0.5, y: 0.5 },
            heading_deg: heading,
            speed_mps: 13.0,
            distance_to_maneuver_m: f64::INFINITY,
        }
    }

    fn run(c: &mut Camera, f: &mut FollowCamera, i: &FollowInput, secs: f64) {
        let n = (secs * 120.0) as usize;
        for _ in 0..n {
            f.step(c, i, 1.0 / 120.0);
        }
    }

    #[test]
    fn follow_zoom_curve() {
        let kmh = |k: f32| k / 3.6;
        assert!((follow_zoom(0.0, f64::INFINITY) - 17.5).abs() < 1e-9);
        assert!((follow_zoom(kmh(80.0), f64::INFINITY) - 16.1).abs() < 1e-6);
        assert!((follow_zoom(kmh(200.0), f64::INFINITY) - 15.1).abs() < 1e-9);
        assert!((follow_zoom(f32::NAN, f64::INFINITY) - 17.5).abs() < 1e-9);
        let mut prev = f64::INFINITY;
        for k in 0..=240 {
            let z = follow_zoom(kmh(k as f32), f64::INFINITY);
            assert!(z <= prev + 1e-12, "zoom grew at {k} km/h");
            prev = z;
            assert!(follow_zoom(kmh(k as f32), 50.0) >= z);
            for d in [0.0, 100.0, 299.0, 1000.0, f64::NAN, -5.0] {
                let b = follow_zoom(kmh(k as f32), d);
                assert!((15.0..=18.0).contains(&b), "zoom {b} out of bounds");
            }
        }
        assert!(follow_zoom(kmh(50.0), 0.0) > follow_zoom(kmh(50.0), 299.0));
    }

    #[test]
    fn puck_settles_low_center() {
        let mut c = cam();
        let mut f = FollowCamera::new();
        let i = input(0.0);
        run(&mut c, &mut f, &i, 3.0);
        let [x, y] = c.world_to_screen(i.puck).expect("puck on screen");
        let (tx, ty) = (W as f32 / 2.0, 0.75 * H as f32);
        assert!(
            (x - tx).abs() < 1.0 && (y - ty).abs() < 1.0,
            "puck at ({x}, {y}) px, want ({tx}, {ty})"
        );
    }

    /// With the puck beside the center it settles there, and the road ahead
    /// still goes straight up the screen.
    #[test]
    fn puck_beside_the_center_keeps_the_road_upright() {
        for (fraction, heading) in [(0.72, 0.0_f32), (0.72, 215.0), (0.3, 80.0), (0.5, 80.0)] {
            let mut c = cam();
            (c.width, c.height) = (2340, 1080);
            c.pixel_ratio = 3.0;
            let mut f = FollowCamera::new();
            f.set_puck_x(fraction);
            let i = input(heading);
            run(&mut c, &mut f, &i, 9.0);
            assert!(f.settled(&c, &i));
            let tx = (fraction * 2340.0) as f32;
            let [x, y] = c.world_to_screen(i.puck).expect("puck on screen");
            assert!(
                (x - tx).abs() < 1.0 && (y - 810.0).abs() < 1.0,
                "({x}, {y})"
            );
            // Points of a straight road along the heading.
            let (s, k) = f64::from(heading).to_radians().sin_cos();
            for d in [1e-6, 3e-6, 1e-5] {
                let ahead = WorldPoint {
                    x: i.puck.x + d * s,
                    y: i.puck.y - d * k,
                };
                let [ax, ay] = c.world_to_screen(ahead).expect("ahead on screen");
                assert!(ay < y - 5.0, "ahead is up");
                assert!((ax - x).abs() < 2.0, "at {fraction}: leans {} px", ax - x);
            }
        }
    }

    #[test]
    fn bad_puck_places_are_safe() {
        for (given, want) in [
            (f64::NAN, 0.5),
            (-3.0, 0.1),
            (f64::INFINITY, 0.9),
            (0.7, 0.7),
        ] {
            let mut f = FollowCamera::new();
            f.set_puck_x(given);
            assert_eq!(f.puck_x, want);
            f.reset();
            assert_eq!(f.puck_x, want, "kept when follow mode is entered again");
        }
    }

    #[test]
    fn heading_up_after_settling() {
        let mut c = cam();
        let mut f = FollowCamera::new();
        run(&mut c, &mut f, &input(135.0), 3.0);
        let d = (c.effective_bearing() - 135.0).abs();
        assert!(d < 0.5, "bearing off by {d} degrees");
        let p = (c.effective_pitch() - 50.0).abs();
        assert!(p < 0.5, "pitch off by {p} degrees");
    }

    #[test]
    fn turns_the_short_way() {
        let mut c = cam();
        let mut f = FollowCamera::new();
        run(&mut c, &mut f, &input(350.0), 3.0);
        let i = input(10.0);
        let mut crossed = false;
        for _ in 0..360 {
            f.step(&mut c, &i, 1.0 / 120.0);
            let b = c.effective_bearing();
            assert!(!(20.0..340.0).contains(&b), "bearing went through {b}");
            if b < 5.0 || b > 355.0 {
                crossed = true;
            }
        }
        assert!(crossed);
    }

    #[test]
    fn bad_dt_and_inputs_are_safe() {
        let mut c = cam();
        let mut f = FollowCamera::new();
        let i = input(90.0);
        for dt in [f64::NAN, -1.0, 1e9, f64::INFINITY, 0.0] {
            f.step(&mut c, &i, dt);
            let p = c.pose();
            assert!(p.zoom.is_finite() && p.bearing_deg.is_finite() && p.pitch_deg.is_finite());
            assert!(p.center.x.is_finite() && p.center.y.is_finite());
        }
        let before = c.effective_bearing();
        let bad = FollowInput {
            heading_deg: f32::NAN,
            speed_mps: f32::NAN,
            distance_to_maneuver_m: f64::NAN,
            ..i
        };
        f.step(&mut c, &bad, 0.05);
        assert_eq!(c.effective_bearing(), before);
        let p = c.pose();
        assert!(p.zoom.is_finite() && p.pitch_deg.is_finite());
        assert!(p.center.x.is_finite() && p.center.y.is_finite());
    }

    #[test]
    fn far_start_still_converges() {
        let mut c = cam();
        c.zoom = 10.0;
        c.center = WorldPoint { x: 0.52, y: 0.47 };
        let mut f = FollowCamera::new();
        let i = input(20.0);
        f.step(&mut c, &i, 1.0 / 120.0);
        run(&mut c, &mut f, &i, 3.0);
        let [x, y] = c.world_to_screen(i.puck).expect("puck on screen");
        let (tx, ty) = (W as f32 / 2.0, 0.75 * H as f32);
        assert!(
            (x - tx).abs() < 1.0 && (y - ty).abs() < 1.0,
            "puck at ({x}, {y}) px, want ({tx}, {ty})"
        );
    }

    #[test]
    fn reset_glides_again() {
        let mut c = cam();
        let mut f = FollowCamera::new();
        let i = input(0.0);
        run(&mut c, &mut f, &i, 3.0);
        // The user pans away, then re-enters follow mode.
        c.pan_pixels(300.0, -200.0);
        let moved = c.world_to_screen(i.puck).unwrap();
        f.reset();
        f.step(&mut c, &i, 1.0 / 120.0);
        let after = c.world_to_screen(i.puck).unwrap();
        let (tx, ty) = (W as f32 / 2.0, 0.75 * H as f32);
        assert!(
            (after[0] - tx).abs() > 100.0 || (after[1] - ty).abs() > 100.0,
            "snapped to ({}, {}) px",
            after[0],
            after[1]
        );
        assert!((after[0] - moved[0]).abs() < 20.0 && (after[1] - moved[1]).abs() < 20.0);
        run(&mut c, &mut f, &i, 3.0);
        let [x, y] = c.world_to_screen(i.puck).unwrap();
        assert!((x - tx).abs() < 1.0 && (y - ty).abs() < 1.0);
    }
}
