// SPDX-License-Identifier: GPL-3.0-or-later
//! Camera motion stepped once per frame: finger fling and animated zoom.
//! No allocation, no clock: the caller passes the frame time.

use super::{Camera, MAX_CAMERA_ZOOM};

/// Fling decay: speed is `v0 * e^(-t / tau)`.
pub const FLING_TIME_CONSTANT_S: f64 = 0.325;
/// Below this speed (px/s) a release does not fling, and a running fling stops.
pub const FLING_MIN_SPEED_PX_S: f32 = 50.0;
/// Duration of an animated zoom (ease-out cubic).
pub const ZOOM_ANIMATION_S: f64 = 0.25;
/// Largest frame time one [`Motion::step`] accepts; longer steps are clamped.
pub const MAX_STEP_S: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    None,
    Fling {
        v: [f64; 2],
    },
    Zoom {
        anchor: [f32; 2],
        start: f64,
        target: f64,
        elapsed: f64,
        /// Zoom position on the animation path after the last step.
        prev: f64,
    },
}

/// The motion currently driving a camera: nothing, a fling or a zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    state: State,
}

impl Default for Motion {
    fn default() -> Self {
        Self::idle()
    }
}

impl Motion {
    pub fn idle() -> Self {
        Self { state: State::None }
    }

    pub fn is_active(&self) -> bool {
        self.state != State::None
    }

    /// Starts a fling, replacing any running motion. `velocity_px_s` is the
    /// finger velocity in screen px/s at release; the map content keeps moving
    /// with it, so each step calls `Camera::pan_pixels(+dx, +dy)`, the same
    /// sign a drag uses. A speed `|v|` under [`FLING_MIN_SPEED_PX_S`] or a
    /// non-finite component leaves the motion idle (a slow release means stop).
    pub fn fling(&mut self, velocity_px_s: [f32; 2]) {
        let [vx, vy] = velocity_px_s;
        self.state = State::None;
        if !(vx.is_finite() && vy.is_finite()) {
            return;
        }
        let (vx, vy) = (vx as f64, vy as f64);
        let speed = libm::sqrt(vx * vx + vy * vy);
        if speed >= FLING_MIN_SPEED_PX_S as f64 {
            self.state = State::Fling { v: [vx, vy] };
        }
    }

    /// Starts an animated zoom by `factor` about `anchor_px`, replacing any
    /// running motion. The target is `zoom + log2(factor)` clamped to the
    /// camera range. A factor that is not finite and > 0 changes nothing.
    pub fn zoom_by(&mut self, camera: &Camera, factor: f64, anchor_px: [f32; 2]) {
        if !(factor.is_finite() && factor > 0.0) {
            return;
        }
        let start = if camera.zoom.is_nan() {
            0.0
        } else {
            camera.zoom
        };
        let start = start.clamp(0.0, MAX_CAMERA_ZOOM);
        let target = (start + libm::log2(factor)).clamp(0.0, MAX_CAMERA_ZOOM);
        self.state = if (target - start).abs() < 1e-12 {
            State::None
        } else {
            State::Zoom {
                anchor: anchor_px,
                start,
                target,
                elapsed: 0.0,
                prev: start,
            }
        };
    }

    pub fn stop(&mut self) {
        self.state = State::None;
    }

    /// Advances by `dt_s` (NaN or negative counts as 0, over [`MAX_STEP_S`]
    /// is clamped). Returns `is_active()` after the step.
    ///
    /// Zoom: each step applies the zoom change since the previous step with
    /// `Camera::zoom_at`, so the anchor stays put and an external zoom change
    /// in between (a pinch) is kept: the animation continues relative to the
    /// current zoom. The last step snaps the zoom to exactly the target when
    /// it is within 1e-6 of it (the anchor moves by less than that).
    pub fn step(&mut self, camera: &mut Camera, dt_s: f64) -> bool {
        let dt = if dt_s.is_nan() {
            0.0
        } else {
            dt_s.clamp(0.0, MAX_STEP_S)
        };
        match &mut self.state {
            State::None => {}
            State::Fling { v } => {
                let decay = libm::exp(-dt / FLING_TIME_CONSTANT_S);
                let k = FLING_TIME_CONSTANT_S * (1.0 - decay);
                camera.pan_pixels((v[0] * k) as f32, (v[1] * k) as f32);
                v[0] *= decay;
                v[1] *= decay;
                let speed = libm::sqrt(v[0] * v[0] + v[1] * v[1]);
                if speed < FLING_MIN_SPEED_PX_S as f64 {
                    self.state = State::None;
                }
            }
            State::Zoom {
                anchor,
                start,
                target,
                elapsed,
                prev,
            } => {
                *elapsed += dt;
                let done = *elapsed >= ZOOM_ANIMATION_S;
                let desired = if done {
                    *target
                } else {
                    let u = 1.0 - *elapsed / ZOOM_ANIMATION_S;
                    *start + (*target - *start) * (1.0 - u * u * u)
                };
                camera.zoom_at(libm::exp2(desired - *prev), *anchor);
                *prev = desired;
                if done {
                    if (camera.zoom - *target).abs() < 1e-6 {
                        camera.zoom = *target;
                    }
                    self.state = State::None;
                }
            }
        }
        self.is_active()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::WorldPoint;

    fn cam(zoom: f64) -> Camera {
        Camera {
            center: WorldPoint { x: 0.5, y: 0.5 },
            zoom,
            width: 800,
            height: 600,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        }
    }

    #[test]
    fn fling_travels_v_tau() {
        let mut c = cam(12.0);
        let before = c.world_to_screen(WorldPoint { x: 0.5, y: 0.5 }).unwrap();
        let mut m = Motion::idle();
        m.fling([1000.0, 0.0]);
        assert!(m.is_active());
        let mut n = 0;
        while m.step(&mut c, 1.0 / 120.0) {
            n += 1;
            assert!(n < 10_000);
        }
        let after = c.world_to_screen(WorldPoint { x: 0.5, y: 0.5 }).unwrap();
        let moved = (after[0] - before[0]) as f64;
        let want = FLING_TIME_CONSTANT_S * (1000.0 - 50.0);
        assert!((moved / want - 1.0).abs() < 0.01, "{moved} vs {want}");
        assert!(after[1] == before[1]);
        assert!(!m.is_active());
    }

    #[test]
    fn slow_fling_is_ignored() {
        let mut m = Motion::idle();
        m.fling([40.0, 0.0]);
        assert!(!m.is_active());
        m.fling([30.0, 30.0]); // |v| = 42.4
        assert!(!m.is_active());
        m.fling([1000.0, 0.0]);
        m.fling([10.0, 0.0]);
        assert!(!m.is_active());
    }

    #[test]
    fn stop_cancels_motion() {
        let mut c = cam(12.0);
        let mut m = Motion::idle();
        m.fling([1000.0, 500.0]);
        assert!(m.step(&mut c, 0.016));
        m.stop();
        let snap = c;
        assert!(!m.step(&mut c, 0.016));
        assert_eq!(c, snap);
    }

    #[test]
    fn zoom_animation_ends_on_target() {
        let mut c = cam(12.0);
        let anchor = [600.0, 100.0];
        let w = c.screen_to_world(anchor).unwrap();
        let mut m = Motion::idle();
        m.zoom_by(&c, 2.0, anchor);
        assert!(m.is_active());
        let mut last = 12.0;
        for _ in 0..15 {
            m.step(&mut c, 0.02);
            assert!(c.zoom >= last);
            last = c.zoom;
        }
        assert!(!m.is_active());
        assert_eq!(c.zoom, 13.0);
        let s = c.world_to_screen(w).unwrap();
        assert!((s[0] - anchor[0]).abs() < 0.5 && (s[1] - anchor[1]).abs() < 0.5);
    }

    #[test]
    fn zoom_by_rejects_bad_factors() {
        for f in [0.0, -2.0, f64::NAN, f64::INFINITY] {
            let mut c = cam(12.0);
            let snap = c;
            let mut m = Motion::idle();
            m.zoom_by(&c, f, [10.0, 10.0]);
            assert!(!m.is_active());
            c.zoom_at(f, [10.0, 10.0]);
            assert_eq!(c, snap);
            // does not cancel a running motion
            m.fling([1000.0, 0.0]);
            m.zoom_by(&c, f, [10.0, 10.0]);
            assert!(m.is_active());
        }
    }

    fn run_to_idle(m: &mut Motion, c: &mut Camera) {
        for _ in 0..100 {
            if !m.step(c, 0.05) {
                break;
            }
        }
        assert!(!m.is_active(), "motion did not terminate");
    }

    #[test]
    fn zoom_clamps() {
        let mut c = cam(12.0);
        let mut m = Motion::idle();
        m.zoom_by(&c, 1e9, [400.0, 300.0]);
        run_to_idle(&mut m, &mut c);
        assert_eq!(c.zoom, MAX_CAMERA_ZOOM);
        m.zoom_by(&c, 1e-9, [400.0, 300.0]);
        run_to_idle(&mut m, &mut c);
        assert_eq!(c.zoom, 0.0);
    }

    #[test]
    fn dt_is_clamped() {
        let mut a = cam(12.0);
        let mut b = cam(12.0);
        let mut m1 = Motion::idle();
        let mut m2 = Motion::idle();
        m1.fling([1000.0, 0.0]);
        m2.fling([1000.0, 0.0]);
        m1.step(&mut a, 600.0);
        m2.step(&mut b, MAX_STEP_S);
        assert_eq!(a, b);
        let snap = a;
        for dt in [-1.0, f64::NAN] {
            assert!(m1.step(&mut a, dt));
            assert_eq!(a, snap);
        }
    }

    #[test]
    fn non_finite_velocity_is_ignored() {
        let mut m = Motion::idle();
        m.fling([f32::NAN, 1e3]);
        assert!(!m.is_active());
        m.fling([1e3, f32::INFINITY]);
        assert!(!m.is_active());
    }
}
