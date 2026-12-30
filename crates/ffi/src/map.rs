// SPDX-License-Identifier: GPL-3.0-or-later
//! The map view: camera, motion and the wgpu surface the map is drawn on.
//!
//! Threading: every method may be called from any thread (UniFFI). The app
//! calls the GPU methods (`attach_surface`, `resize`, `detach_surface`,
//! `render_frame`) from its render thread only, so all wgpu work happens
//! there. Four mutexes of its own, never nested with each other:
//! - `inner`, the render lock: camera, motion, follow mode and GPU state.
//!   `render_frame` holds it while `get_current_texture` waits for vsync.
//! - `input`: gestures queued by the UI thread (see [`PendingInput`]).
//! - `stats`: frame timing for the debug overlay.
//! - `navigator`: the navigator whose trip the map shows; `render_frame`
//!   clones it out before taking `inner`.
//!
//! The one nesting: `render_frame` takes the navigator's own lock once per
//! frame (`Navigator::drive_frame`) while holding `inner`. The order is
//! always `inner` then navigator; the navigator never takes a `MapView`
//! lock.
//!
//! The gesture methods (`pan`, `zoom_by`, `animate_zoom_by`, `fling`,
//! `stop_motion`, `recenter`), `is_following` and `frame_stats` take only
//! `input` or `stats` (or an atomic), never the render lock, and neither of
//! those is ever held across a GPU call: the UI thread never waits for a
//! frame.
//!
//! The device is created on the first attach and kept; the surface is
//! recreated on every attach and dropped on detach, before the native window
//! it draws into is released.
//!
//! Nothing here logs, and no error carries a string: the camera center never
//! leaves this module.

use crate::gpu_errors::{self, GpuErrorKind, GpuErrors};
use crate::nav::{DriveFrame, GeoPoint, Navigator};
use crate::pack::PackHandle;
use crate::stats::{FrameStats, FrameTimer};
use brumie_core::atlas::GlyphAtlas;
use brumie_core::geo::unproject;
use brumie_core::labels::Detail;
use brumie_core::style::Style;
use brumie_core::view::{Camera, CameraPose, FollowCamera, Motion};
use brumie_render_wgpu::{MAX_COVERED_BOXES, MapOverlay, MapRenderer, TileFeed, TilePrep};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// Consecutive frames that may fail to get a surface texture (outdated or
/// lost surface) and still ask for another frame. Past this the view waits
/// for the next request (a resize or a new surface) instead of spinning.
const MAX_ACQUIRE_RETRIES: u32 = 3;

/// Seconds after the last gesture at which a paused follow mode comes back
/// on its own.
pub(crate) const FOLLOW_RETURN_S: f64 = 8.0;

/// Seconds the camera takes to turn north up and flat when a trip ends.
const TRIP_END_EASE_S: f64 = 0.6;

/// Why a surface could not be attached. No strings: the app logs the kind
/// only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Error)]
pub enum MapError {
    /// The window id is unknown (never acquired, or already used).
    NoWindow,
    /// No Vulkan adapter or device can draw to the surface.
    NoAdapter,
    /// The surface could not be created or configured.
    SurfaceFailed,
}

impl fmt::Display for MapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MapError::NoWindow => "no native window",
            MapError::NoAdapter => "no GPU adapter for the surface",
            MapError::SurfaceFailed => "surface creation failed",
        })
    }
}

impl std::error::Error for MapError {}

/// The platform window a surface draws into. On the desktop there is none,
/// so a surface can never be attached there.
#[cfg(target_os = "android")]
type PlatformWindow = ndk::native_window::NativeWindow;
#[cfg(not(target_os = "android"))]
type PlatformWindow = std::convert::Infallible;

/// The map shown on one screen.
#[derive(uniffi::Object)]
pub struct MapView {
    pack: Arc<PackHandle>,
    inner: Mutex<Inner>,
    input: Mutex<PendingInput>,
    stats: Mutex<FrameTimer>,
    /// The navigator whose trip is shown, if any.
    navigator: Mutex<Option<Arc<Navigator>>>,
    /// Follow mode as of the last frame, for `is_following` (the UI thread
    /// never waits for the render lock).
    following: AtomicBool,
}

/// Gestures received since the last frame, applied at the start of the next
/// `render_frame`. Fixed size: any number of gestures fold into it.
///
/// Ordering rules:
/// - Pans and pinches compose, in arrival order, into one screen-space
///   transform `p -> scale * p + shift` (the map content's motion), applied
///   to the camera exactly as the calls in sequence would have been.
/// - Rotation (sum, about the last anchor) and tilt (sum) come after the
///   transform, in that order.
/// - Then the motion request, if any. Only the last one counts: a fling or
///   an animated zoom replaces the running motion (as in `Motion`), a stop
///   cancels it, and each replaces an earlier queued request, so a stop
///   cancels a fling or zoom queued before it.
/// - Any pan, pinch, rotation, tilt or animated zoom pauses follow mode
///   (`touched`); a `recenter` queued with them turns it on again after.
/// - A pan, pinch, rotation or tilt after a queued fling turns it into a stop: a finger is
///   on the map again, so the fling (and any running motion) ends.
///
/// The transform is applied before the motion request, so a fling or zoom
/// queued with the last moves of a drag starts from where the drag left the
/// camera.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PendingInput {
    /// Product of the pinch factors.
    scale: f64,
    /// Content shift in px, after scaling.
    shift: [f64; 2],
    /// The last pinch's anchor: the scale is applied about it, so the zoom
    /// limits clamp around the fingers.
    anchor: [f32; 2],
    /// The finger position after the last pan: the shift is applied as
    /// `drag(last - shift, last)`, so on a tilted view the content under the
    /// finger stays under it.
    last: Option<[f32; 2]>,
    /// Sum of the bearing changes, degrees.
    bearing_delta: f64,
    /// The last rotation's anchor.
    rotate_anchor: [f32; 2],
    /// Sum of the pitch changes, degrees.
    tilt: f64,
    motion: Option<MotionRequest>,
    /// A gesture moved the camera: follow mode pauses.
    touched: bool,
    /// Follow mode on (only while a trip runs).
    recenter: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MotionRequest {
    Stop,
    Fling([f32; 2]),
    AnimateZoom { factor: f64, anchor: [f32; 2] },
}

impl PendingInput {
    const NONE: PendingInput = PendingInput {
        scale: 1.0,
        shift: [0.0, 0.0],
        anchor: [0.0, 0.0],
        last: None,
        bearing_delta: 0.0,
        rotate_anchor: [0.0, 0.0],
        tilt: 0.0,
        motion: None,
        touched: false,
        recenter: false,
    };

    fn pan(&mut self, dx: f32, dy: f32, x: f32, y: f32) {
        if !(dx.is_finite() && dy.is_finite() && x.is_finite() && y.is_finite()) {
            return;
        }
        self.shift[0] += f64::from(dx);
        self.shift[1] += f64::from(dy);
        self.last = Some([x, y]);
        self.finger_moved();
    }

    fn rotate(&mut self, finger_deg: f64, anchor: [f32; 2]) {
        if !(finger_deg.is_finite() && anchor[0].is_finite() && anchor[1].is_finite()) {
            return;
        }
        // The map follows the fingers: a clockwise twist turns the content
        // clockwise, which is a falling bearing.
        self.bearing_delta -= finger_deg;
        self.rotate_anchor = anchor;
        self.finger_moved();
    }

    fn tilt(&mut self, delta_deg: f64) {
        if !delta_deg.is_finite() {
            return;
        }
        self.tilt += delta_deg;
        self.finger_moved();
    }

    fn zoom(&mut self, factor: f64, anchor: [f32; 2]) {
        let next = self.scale * factor;
        if !(factor.is_finite() && factor > 0.0 && next.is_finite() && next > 0.0)
            || !(anchor[0].is_finite() && anchor[1].is_finite())
        {
            return;
        }
        // a + f * (p' - a) with p' = scale * p + shift.
        let (ax, ay) = (f64::from(anchor[0]), f64::from(anchor[1]));
        self.scale = next;
        self.shift = [
            factor * self.shift[0] + ax * (1.0 - factor),
            factor * self.shift[1] + ay * (1.0 - factor),
        ];
        self.anchor = anchor;
        self.finger_moved();
    }

    fn finger_moved(&mut self) {
        self.touched = true;
        if matches!(self.motion, Some(MotionRequest::Fling(_))) {
            self.motion = Some(MotionRequest::Stop);
        }
    }

    /// Applies the transform to `camera`, then the motion request to
    /// `motion`.
    fn apply(&self, camera: &mut Camera, motion: &mut Motion) {
        let [mut dx, mut dy] = self.shift;
        if self.scale != 1.0 {
            // zoom_at(scale, a) moves p to a + scale * (p - a); what is left
            // of the shift after that is a plain pan.
            let (ax, ay) = (f64::from(self.anchor[0]), f64::from(self.anchor[1]));
            camera.zoom_at(self.scale, self.anchor);
            dx -= ax * (1.0 - self.scale);
            dy -= ay * (1.0 - self.scale);
        }
        if dx != 0.0 || dy != 0.0 {
            let last = self.last.unwrap_or(self.anchor);
            camera.drag([last[0] - dx as f32, last[1] - dy as f32], last);
        }
        if self.bearing_delta != 0.0 {
            camera.rotate_about(self.bearing_delta, self.rotate_anchor);
        }
        if self.tilt != 0.0 {
            camera.tilt_by(self.tilt);
        }
        match self.motion {
            None => {}
            Some(MotionRequest::Stop) => motion.stop(),
            Some(MotionRequest::Fling(v)) => motion.fling(v),
            Some(MotionRequest::AnimateZoom { factor, anchor }) => {
                motion.zoom_by(camera, factor, anchor)
            }
        }
    }
}

/// A screen rectangle in surface px: the bounds of UI drawn over the map.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScreenRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

struct Inner {
    camera: Camera,
    motion: Motion,
    dark: bool,
    /// The pack's glyph atlas, parsed once; `None` draws no labels.
    atlas: Option<Arc<GlyphAtlas>>,
    day: Style,
    night: Style,
    /// Time of the previous frame while something animates; `None` after
    /// creation, after an attach and after an idle frame, so the next frame
    /// steps the motion by 0 instead of by the idle gap.
    previous_frame_nanos: Option<i64>,
    failed_acquires: u32,
    /// The camera and the dark flag of the last frame that reached the
    /// screen; `None` when the screen content is unknown (after an attach, a
    /// resize or a device recovery).
    last_drawn: Option<(Camera, bool)>,
    /// The last frame left a label fading: draw again even if nothing else
    /// changed.
    labels_animating: bool,
    /// Prepares tiles off the render thread; spawned on the first attach.
    prep: Option<TilePrep>,
    /// The overlay to hand to the renderer at the next draw (the trip's,
    /// or an empty one once it ended).
    overlay: Option<MapOverlay>,
    /// Label detail: driving while a trip is shown.
    detail: Detail,
    drive: DriveMode,
    /// UI over the map that labels keep clear of, `[x0, y0, x1, y1]` px.
    covered: Vec<[f32; 4]>,
    /// Where the puck sits across the screen in follow mode (fraction of
    /// the width). Not in `drive`: it outlives a trip.
    puck_x: f64,
    /// Errors the device reports on its own; shared with every device made.
    gpu_errors: Arc<GpuErrors>,
    // Field order is drop order: the surface goes before the device.
    surface: Option<AttachedSurface>,
    gpu: Option<Gpu>,
    instance: Option<wgpu::Instance>,
}

/// Follow mode state.
#[derive(Default)]
struct DriveMode {
    /// The last frame showed a trip.
    driving: bool,
    /// The camera follows the puck.
    following: bool,
    follow: FollowCamera,
    /// Frame time of the last gesture that paused follow mode.
    paused_at_nanos: Option<i64>,
}

/// The device, kept from the first attach on.
struct Gpu {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Created for the surface format; recreated if a later surface has
    /// another format.
    renderer: Option<MapRenderer>,
}

/// A wgpu surface and the native window it draws into.
struct AttachedSurface {
    // Field order is drop order, and it matters: the surface references the
    // window, so it is destroyed first and the window released after.
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// False while the size is 0 × 0 (nothing to draw into).
    configured: bool,
    /// Set when the last texture was suboptimal: reconfigure before the next.
    reconfigure: bool,
    _window: PlatformWindow,
}

impl AttachedSurface {
    fn configure(&mut self, device: &wgpu::Device) {
        self.configured = self.config.width > 0 && self.config.height > 0;
        self.reconfigure = false;
        if self.configured {
            self.surface.configure(device, &self.config);
        }
    }
}

/// What drawing one frame gave.
enum Drawn {
    /// A frame was presented; `pending` tiles still wait for a later frame.
    Frame {
        pending: usize,
        /// A label is fading: the next frame must be drawn.
        animating: bool,
        label_ms: f32,
    },
    /// Nothing changed since the last frame: it was not drawn.
    Skipped,
    /// No texture this time, but the next frame should get one.
    Retry,
    /// Nothing to draw into.
    Nothing,
}

impl MapView {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while drawing leaves the state usable: recover it.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The gesture queue. Never held across a GPU call or with `inner`.
    fn input(&self) -> MutexGuard<'_, PendingInput> {
        self.input.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The frame timer. Never held across a GPU call or with `inner`.
    fn timer(&self) -> MutexGuard<'_, FrameTimer> {
        self.stats.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The navigator slot. Never held with `inner`.
    fn navigator_slot(&self) -> MutexGuard<'_, Option<Arc<Navigator>>> {
        self.navigator.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `render_frame` without a surface, for tests.
    #[cfg(test)]
    pub(crate) fn step_for_test(&self, frame_time_nanos: i64) -> bool {
        self.render_frame(frame_time_nanos)
    }
}

impl DriveMode {
    /// A gesture at `now_nanos`: follow mode pauses (while driving).
    fn pause(&mut self, now_nanos: i64) {
        if self.driving {
            self.following = false;
            self.paused_at_nanos = Some(now_nanos);
        }
    }

    /// Follow mode on; the camera glides in from where it is.
    fn enter(&mut self, motion: &mut Motion) {
        self.following = true;
        self.paused_at_nanos = None;
        self.follow.reset();
        motion.stop();
    }

    /// True when a paused follow mode is due back at `now_nanos`.
    fn due_back(&self, now_nanos: i64) -> bool {
        !self.following
            && self
                .paused_at_nanos
                .is_some_and(|at| now_nanos.saturating_sub(at) as f64 >= FOLLOW_RETURN_S * 1e9)
    }
}

#[uniffi::export]
impl MapView {
    /// A map at the pack's start view. `pixel_ratio` is the display density
    /// (Android `displayMetrics.density`).
    #[uniffi::constructor]
    pub fn new(pack: Arc<PackHandle>, pixel_ratio: f32, dark: bool) -> Arc<Self> {
        let (center, zoom) = pack.loaded().start_view();
        let camera = Camera {
            center,
            zoom,
            width: 0,
            height: 0,
            pixel_ratio: f64::from(pixel_ratio),
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        };
        let atlas = pack.loaded().atlas().map(Arc::new);
        Arc::new(MapView {
            pack,
            inner: Mutex::new(Inner {
                camera,
                motion: Motion::idle(),
                dark,
                atlas,
                day: Style::day(),
                night: Style::night(),
                previous_frame_nanos: None,
                failed_acquires: 0,
                last_drawn: None,
                labels_animating: false,
                prep: None,
                overlay: None,
                detail: Detail::Browsing,
                drive: DriveMode::default(),
                covered: Vec::new(),
                puck_x: 0.5,
                gpu_errors: GpuErrors::new(),
                surface: None,
                gpu: None,
                instance: None,
            }),
            input: Mutex::new(PendingInput::NONE),
            stats: Mutex::new(FrameTimer::new()),
            navigator: Mutex::new(None),
            following: AtomicBool::new(false),
        })
    }

    /// Draws into the native window `window_id` (from
    /// `NativeWindows.acquire`) from now on. The window is taken out of the
    /// registry whatever happens: on error it is released at once.
    pub fn attach_surface(&self, window_id: u64, width: u32, height: u32) -> Result<(), MapError> {
        let window = take_window(window_id).ok_or(MapError::NoWindow)?;
        self.lock().attach(window, width, height, &self.pack)
    }

    /// The surface's new size in pixels.
    pub fn resize(&self, width: u32, height: u32) {
        let mut guard = self.lock();
        let inner = &mut *guard;
        if let (Some(s), Some(gpu)) = (inner.surface.as_mut(), inner.gpu.as_ref()) {
            s.config.width = width;
            s.config.height = height;
            s.configure(&gpu.device);
        }
        inner.failed_acquires = 0;
        inner.last_drawn = None;
    }

    /// Drops the wgpu surface, then releases its native window. The camera,
    /// device and tile cache are kept for the next attach.
    pub fn detach_surface(&self) {
        let mut inner = self.lock();
        // Drops the surface first, then the window (field order).
        inner.surface = None;
        inner.previous_frame_nanos = None;
        inner.last_drawn = None;
    }

    pub fn set_dark(&self, dark: bool) {
        self.lock().dark = dark;
    }

    /// Where the car sits across the screen while the map follows it, as a
    /// fraction of the width from the left (0.5 at first): the middle of the
    /// part no panel covers. The map glides there. Kept between trips.
    pub fn set_puck_x(&self, fraction: f64) {
        let mut inner = self.lock();
        inner.puck_x = fraction;
        inner.last_drawn = None;
    }

    /// The UI drawn over the map (status bar, buttons, attribution), in
    /// surface px: labels keep clear of it from the next frame on. Replaces
    /// the previous set; rects that are not finite or empty are dropped, and
    /// at most `MAX_COVERED_BOXES` (14) are used.
    pub fn set_covered_rects(&self, rects: Vec<ScreenRect>) {
        let mut inner = self.lock();
        inner.covered.clear();
        inner.covered.extend(
            rects
                .iter()
                .map(|r| [r.left, r.top, r.right, r.bottom])
                .filter(|b| b.iter().all(|v| v.is_finite()) && b[2] > b[0] && b[3] > b[1])
                .take(MAX_COVERED_BOXES),
        );
        // The screen may show labels now covered: draw the next frame.
        inner.last_drawn = None;
    }

    /// Applies the gestures queued since the last frame, steps the motion to
    /// `frame_time_nanos` (Choreographer frame time), takes the trip's
    /// overlay and steps the follow camera (see [`Self::set_navigator`]),
    /// and draws a frame if a surface is attached. Returns true while
    /// another frame is needed: a motion is running, tiles are still
    /// pending, a label is fading, the puck moves or settles, or the follow
    /// camera has not reached its pose. Once the car stands still and all
    /// that settled it returns false; Kotlin's next request (the next fix)
    /// draws again. Without a surface nothing is drawn and no tile can be
    /// pending.
    ///
    /// A drawn frame is recorded in the frame stats: the interval since the
    /// previous drawn frame and the wall time spent in this call (which
    /// includes any wait for a free surface texture).
    pub fn render_frame(&self, frame_time_nanos: i64) -> bool {
        let started = Instant::now();
        // Taken and released before the render lock: the UI thread can queue
        // the next gestures while this frame draws.
        let input = core::mem::replace(&mut *self.input(), PendingInput::NONE);
        // Cloned out before the render lock (never nested with it); dropped
        // after it is released.
        let navigator = self.navigator_slot().clone();
        let (drawn, more) = {
            let mut guard = self.lock();
            let inner = &mut *guard;
            input.apply(&mut inner.camera, &mut inner.motion);
            if input.touched {
                inner.drive.pause(frame_time_nanos);
            }
            let dt = inner.previous_frame_nanos.map_or(0.0, |previous| {
                frame_time_nanos.saturating_sub(previous) as f64 / 1e9
            });
            // `Motion::step` clamps dt (negative counts as 0, long gaps are cut).
            inner.motion.step(&mut inner.camera, dt);
            // Lock order: `inner`, then the navigator's (once per frame).
            let frame = navigator
                .as_ref()
                .and_then(|n| n.drive_frame(&inner.camera, inner.dark));
            let drive_more = inner.drive_step(frame, input.recenter, frame_time_nanos, dt);
            let drawn = inner.draw(input != PendingInput::NONE || drive_more);
            let tiles_in_flight = inner.prep.as_ref().is_some_and(|p| p.in_flight() > 0);
            let (more, animating) = frame_decision(
                &drawn,
                tiles_in_flight,
                inner.motion.is_active(),
                &mut inner.failed_acquires,
            );
            let more = more || drive_more;
            inner.labels_animating = animating;
            inner.previous_frame_nanos = more.then_some(frame_time_nanos);
            self.following
                .store(inner.drive.following, Ordering::Relaxed);
            (drawn, more)
        };
        drop(navigator);
        if let Drawn::Frame { label_ms, .. } = drawn {
            let render_ms = started.elapsed().as_secs_f32() * 1000.0;
            self.timer().record(frame_time_nanos, render_ms, label_ms);
        }
        more
    }

    /// Moves the map content by (`dx`, `dy`) screen px, as a finger drag;
    /// (`x`, `y`) is the finger position after the move. The ground point that
    /// was under (`x - dx`, `y - dy`) ends under (`x`, `y`), also when the view
    /// is tilted. Queued for the next frame; never waits for the render thread.
    pub fn pan(&self, dx: f32, dy: f32, x: f32, y: f32) {
        self.input().pan(dx, dy, x, y);
    }

    /// Two-finger twist about the screen point (`x`, `y`). `delta_deg` is the
    /// fingers' rotation, positive = clockwise on screen; the map follows the
    /// fingers, so the bearing changes by `-delta_deg` and the ground point
    /// under the anchor stays put. Queued for the next frame; a non-finite
    /// value is ignored.
    pub fn rotate_by(&self, delta_deg: f32, x: f32, y: f32) {
        self.input().rotate(f64::from(delta_deg), [x, y]);
    }

    /// Changes the pitch by `delta_deg` (positive = more tilt, clamped to
    /// 0..=60). Queued for the next frame; a non-finite value is ignored.
    pub fn tilt_by(&self, delta_deg: f32) {
        self.input().tilt(f64::from(delta_deg));
    }

    /// Pinch: scales the map by `factor` about the screen point (`x`, `y`)
    /// at once (no animation). Queued for the next frame; never waits for
    /// the render thread. A factor that is not finite and > 0 is ignored.
    pub fn zoom_by(&self, factor: f32, x: f32, y: f32) {
        self.input().zoom(f64::from(factor), [x, y]);
    }

    /// Double tap: animates a zoom by `factor` about (`x`, `y`), replacing
    /// any running motion. Queued for the next frame.
    pub fn animate_zoom_by(&self, factor: f32, x: f32, y: f32) {
        let mut input = self.input();
        input.motion = Some(MotionRequest::AnimateZoom {
            factor: f64::from(factor),
            anchor: [x, y],
        });
        // The follow camera would undo the zoom: it pauses, as for a pinch.
        input.touched = true;
    }

    /// The navigator whose trip the map shows (`None`: none). Each frame
    /// draws its trip's route and puck with driving label detail. A trip
    /// starting turns follow mode on: the camera glides to the puck, heading
    /// up and tilted. A pan, pinch, rotation, tilt or double-tap zoom pauses
    /// it; [`FOLLOW_RETURN_S`] (8 s) after the last one it comes back on its
    /// own (at the next frame drawn). When the trip ends (or the navigator
    /// is removed) the overlay is cleared, labels go back to browsing detail
    /// and the camera eases to north up, flat. Never waits for the render
    /// thread.
    pub fn set_navigator(&self, nav: Option<Arc<Navigator>>) {
        let old = core::mem::replace(&mut *self.navigator_slot(), nav);
        // A last reference is dropped outside the slot's lock.
        drop(old);
    }

    /// Follow mode on again while a trip runs (the camera glides in). Queued
    /// for the next frame; without a trip it does nothing.
    pub fn recenter(&self) {
        self.input().recenter = true;
    }

    /// Whether the camera follows the trip's puck (as of the last frame).
    /// The app shows the recenter button while a trip runs and this is
    /// false. Never waits for the render thread.
    pub fn is_following(&self) -> bool {
        self.following.load(Ordering::Relaxed)
    }

    /// The camera center: the search reference without a fix, and where a
    /// simulated trip starts. Never logged.
    pub fn center(&self) -> GeoPoint {
        let center = self.lock().camera.pose().center;
        GeoPoint::from(unproject(center))
    }

    /// Release after a drag: the content keeps moving with the finger's
    /// velocity (`vx`, `vy`) in px/s and slows down. A slow release stops
    /// any motion. Queued for the next frame.
    pub fn fling(&self, vx: f32, vy: f32) {
        self.input().motion = Some(MotionRequest::Fling([vx, vy]));
    }

    /// Finger down: stops a fling or zoom animation. Queued for the next
    /// frame; cancels a fling or zoom queued before it.
    pub fn stop_motion(&self) {
        self.input().motion = Some(MotionRequest::Stop);
    }

    /// Frame timing for the debug overlay. Never waits for the render
    /// thread, and reading it requests no frame.
    pub fn frame_stats(&self) -> FrameStats {
        // Copy under the lock, compute outside it.
        let timer = *self.timer();
        timer.stats()
    }

    /// The camera bearing in degrees, wrapped to `[0, 360)`.
    pub fn camera_bearing(&self) -> f64 {
        self.lock().camera.effective_bearing()
    }

    /// The camera pitch in degrees, 0..=60.
    pub fn camera_pitch(&self) -> f64 {
        self.lock().camera.effective_pitch()
    }

    /// The camera zoom, for tests. The center is never exposed.
    pub fn camera_zoom(&self) -> f64 {
        self.lock().camera.zoom
    }

    /// GPU errors reported by the device since creation (all kinds). The
    /// count only: nothing else about an error is kept.
    pub fn gpu_error_count(&self) -> u64 {
        self.lock().gpu_errors.count()
    }

    /// The kind of the latest GPU error, if any.
    pub fn last_gpu_error(&self) -> Option<GpuErrorKind> {
        self.lock().gpu_errors.last()
    }

    /// Frames drawn to a surface since creation. Never waits for the
    /// render thread.
    pub fn frames_rendered(&self) -> u64 {
        self.timer().frames()
    }
}

impl Inner {
    /// Takes this frame's trip `frame` (`None`: no trip) and moves the
    /// follow camera by `dt_s`. Returns whether another frame is needed for
    /// the trip: the puck moves or settles, or the follow camera has not
    /// reached its pose.
    fn drive_step(
        &mut self,
        frame: Option<DriveFrame>,
        recenter: bool,
        now_nanos: i64,
        dt_s: f64,
    ) -> bool {
        let Some(frame) = frame else {
            if self.drive.driving {
                // The trip ended: back to browsing, north up and flat.
                self.drive = DriveMode::default();
                self.overlay = Some(MapOverlay::default());
                self.detail = Detail::Browsing;
                let to = CameraPose {
                    bearing_deg: 0.0,
                    pitch_deg: 0.0,
                    ..self.camera.pose()
                };
                self.motion.ease_to(&self.camera, to, TRIP_END_EASE_S);
            }
            return false;
        };
        if !self.drive.driving {
            self.drive.driving = true;
            self.detail = Detail::Driving;
            self.drive.enter(&mut self.motion);
        } else if recenter || self.drive.due_back(now_nanos) {
            self.drive.enter(&mut self.motion);
        }
        self.overlay = Some(frame.overlay);
        let mut camera_busy = false;
        if self.drive.following
            && let Some(input) = frame.follow
        {
            self.drive.follow.set_puck_x(self.puck_x);
            self.drive.follow.step(&mut self.camera, &input, dt_s);
            camera_busy = !self.drive.follow.settled(&self.camera, &input);
        }
        frame.active || camera_busy
    }

    fn attach(
        &mut self,
        window: PlatformWindow,
        width: u32,
        height: u32,
        pack: &Arc<PackHandle>,
    ) -> Result<(), MapError> {
        // At most one surface: drop the old one (and its window) first.
        self.surface = None;
        self.last_drawn = None;
        self.previous_frame_nanos = None;
        self.failed_acquires = 0;
        let instance = self.instance.get_or_insert_with(|| {
            wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            })
        });
        let surface = create_surface(instance, &window)?;
        if self.gpu.is_none() {
            let adapter =
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::None,
                    force_fallback_adapter: false,
                    compatible_surface: Some(&surface),
                    ..Default::default()
                }))
                .map_err(|_| MapError::NoAdapter)?;
            let (device, queue) =
                request_device(&adapter, &self.gpu_errors).ok_or(MapError::NoAdapter)?;
            self.gpu = Some(Gpu {
                adapter,
                device,
                queue,
                renderer: None,
            });
        }
        if self.prep.is_none() {
            // The wake-up is a no-op: `render_frame` keeps asking for frames
            // while a tile is in flight.
            self.prep = Some(TilePrep::spawn(pack.clone(), Arc::new(|| {})));
        }
        let gpu = self.gpu.as_mut().expect("created above");
        if !gpu.adapter.is_surface_supported(&surface) {
            return Err(MapError::SurfaceFailed);
        }
        let mut config = surface
            .get_default_config(&gpu.adapter, width.max(1), height.max(1))
            .ok_or(MapError::SurfaceFailed)?;
        config.width = width;
        config.height = height;
        // As the viewer: prefer a non-sRGB format so map colors are written
        // as authored.
        let caps = surface.get_capabilities(&gpu.adapter);
        if let Some(f) = caps.formats.iter().copied().find(|f| !f.has_srgb_suffix()) {
            config.format = f;
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        if gpu
            .renderer
            .as_ref()
            .is_none_or(|r| r.format() != config.format)
        {
            gpu.renderer = Some(new_renderer(
                &gpu.device,
                &gpu.queue,
                config.format,
                self.atlas.as_ref(),
            ));
        }
        let mut attached = AttachedSurface {
            surface,
            config,
            configured: false,
            reconfigure: false,
            _window: window,
        };
        attached.configure(&gpu.device);
        self.surface = Some(attached);
        Ok(())
    }

    /// After an out-of-memory or internal GPU error: drops the renderer,
    /// device and queue and makes new ones from the kept adapter, then
    /// reconfigures the surface. If that fails the surface is dropped: no
    /// frame until the next attach.
    fn recover_device(&mut self) {
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        gpu.renderer = None;
        self.last_drawn = None;
        // Anything the old device reports from here on (its loss, its drop)
        // is stale.
        self.gpu_errors.next_generation();
        let Some((device, queue)) = request_device(&gpu.adapter, &self.gpu_errors) else {
            self.surface = None;
            self.gpu = None;
            return;
        };
        gpu.device = device;
        gpu.queue = queue;
        if let Some(s) = self.surface.as_mut() {
            gpu.renderer = Some(new_renderer(
                &gpu.device,
                &gpu.queue,
                s.config.format,
                self.atlas.as_ref(),
            ));
            s.configure(&gpu.device);
        }
    }

    /// Whether a frame can be left undrawn: the screen shows the current
    /// camera and style, nothing moves or was touched, and `must_draw` is
    /// false (no finished tile waits for an upload, no label is fading).
    fn can_skip(
        last_drawn: Option<(Camera, bool)>,
        now: (Camera, bool),
        changing: bool,
        must_draw: bool,
    ) -> bool {
        !changing && !must_draw && last_drawn == Some(now)
    }

    /// Draws one frame into the attached surface, if any.
    ///
    /// `changed` tells whether gestures changed the camera or the trip's
    /// overlay changed this frame.
    fn draw(&mut self, changed: bool) -> Drawn {
        if self.gpu_errors.take_fatal() {
            self.recover_device();
        }
        let (Some(s), Some(gpu)) = (self.surface.as_mut(), self.gpu.as_mut()) else {
            return Drawn::Nothing;
        };
        if s.reconfigure {
            s.configure(&gpu.device);
            self.last_drawn = None;
        }
        if !s.configured {
            return Drawn::Nothing;
        }
        let (Some(renderer), Some(prep)) = (gpu.renderer.as_mut(), self.prep.as_ref()) else {
            return Drawn::Nothing;
        };
        // Also on a skipped frame, so a later one draws the latest.
        if let Some(overlay) = self.overlay.take() {
            renderer.set_overlay(overlay);
        }
        renderer.set_label_detail(self.detail);
        if Self::can_skip(
            self.last_drawn,
            (self.camera, self.dark),
            changed || self.motion.is_active(),
            renderer.has_ready_tiles(prep) || self.labels_animating,
        ) {
            return Drawn::Skipped;
        }
        // Until a frame is presented below, the screen content is unknown.
        self.last_drawn = None;
        let frame = match s.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                s.reconfigure = true;
                f
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                s.configure(&gpu.device);
                return Drawn::Retry;
            }
            wgpu::CurrentSurfaceTexture::Timeout => return Drawn::Retry,
            wgpu::CurrentSurfaceTexture::Occluded | wgpu::CurrentSurfaceTexture::Validation => {
                return Drawn::Nothing;
            }
        };
        // Draw for the texture actually acquired, as the viewer does.
        self.camera.width = frame.texture.width();
        self.camera.height = frame.texture.height();
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let style = if self.dark { &self.night } else { &self.day };
        renderer.set_covered_boxes(&self.covered);
        let outcome = renderer.render(
            &gpu.device,
            &gpu.queue,
            &view,
            &self.camera,
            style,
            TileFeed::Worker(prep),
        );
        gpu.queue.present(frame);
        self.last_drawn = Some((self.camera, self.dark));
        Drawn::Frame {
            pending: outcome.pending_tiles,
            animating: outcome.labels_animating,
            label_ms: outcome.label_micros as f32 / 1000.0,
        }
    }
}

/// A renderer for `format`, browsing detail, with the pack's atlas (if it has
/// one) uploaded.
fn new_renderer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    atlas: Option<&Arc<GlyphAtlas>>,
) -> MapRenderer {
    let mut renderer = MapRenderer::new(device, format);
    if let Some(atlas) = atlas {
        renderer.set_atlas(device, queue, atlas.clone());
    }
    renderer.set_label_detail(Detail::Browsing);
    renderer
}

/// What a frame leaves for the next one: `(more, labels_animating)`. `more`
/// is whether `render_frame` asks for another frame: tiles wait, a label is
/// fading, a surface texture is worth retrying or a motion runs.
/// `labels_animating` stops the next frame from being skipped; only a drawn
/// frame with a fading label sets it. Updates `failed_acquires`.
fn frame_decision(
    drawn: &Drawn,
    tiles_in_flight: bool,
    motion_active: bool,
    failed_acquires: &mut u32,
) -> (bool, bool) {
    let (more, animating) = match *drawn {
        Drawn::Frame {
            pending, animating, ..
        } => {
            *failed_acquires = 0;
            (pending > 0 || tiles_in_flight || animating, animating)
        }
        Drawn::Skipped => (tiles_in_flight, false),
        Drawn::Retry => {
            *failed_acquires += 1;
            (*failed_acquires <= MAX_ACQUIRE_RETRIES, false)
        }
        Drawn::Nothing => (false, false),
    };
    (more || motion_active, animating)
}

/// A device and queue from `adapter`, reporting uncaptured errors to
/// `errors` instead of panicking.
fn request_device(
    adapter: &wgpu::Adapter,
    errors: &Arc<GpuErrors>,
) -> Option<(wgpu::Device, wgpu::Queue)> {
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("brumie map"),
        ..Default::default()
    }))
    .ok()?;
    gpu_errors::install(&device, errors.clone());
    Some((device, queue))
}

/// Takes the native window `id` out of the process-wide registry.
#[cfg(target_os = "android")]
fn take_window(id: u64) -> Option<PlatformWindow> {
    crate::windows::take(id)
}

#[cfg(not(target_os = "android"))]
fn take_window(_id: u64) -> Option<PlatformWindow> {
    None
}

#[cfg(target_os = "android")]
fn create_surface(
    instance: &wgpu::Instance,
    window: &PlatformWindow,
) -> Result<wgpu::Surface<'static>, MapError> {
    use raw_window_handle::{
        AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    let raw_window_handle =
        RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(window.ptr().cast()));
    let raw_display_handle = Some(RawDisplayHandle::Android(AndroidDisplayHandle::new()));
    // SAFETY: the handle points to `window`, a live ANativeWindow we hold a
    // reference on. The surface is stored next to the window in
    // `AttachedSurface`, declared before it, so the surface is always
    // dropped before the window is released.
    unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle,
            raw_window_handle,
        })
    }
    .map_err(|_| MapError::SurfaceFailed)
}

#[cfg(not(target_os = "android"))]
fn create_surface(
    _instance: &wgpu::Instance,
    window: &PlatformWindow,
) -> Result<wgpu::Surface<'static>, MapError> {
    match *window {}
}

#[cfg(test)]
mod tests {
    use super::*;

    // Opens the fixture with the test-only dev key, so these tests run in
    // the plain `cargo test --workspace`, without the `dev-key` feature.
    fn map() -> Arc<MapView> {
        MapView::new(PackHandle::test_fixture(), 2.75, false)
    }

    #[test]
    fn idle_without_surface_needs_no_frame() {
        let m = map();
        assert!(!m.render_frame(0));
        assert!(!m.render_frame(16_666_667));
        assert_eq!(m.frames_rendered(), 0);
    }

    #[test]
    fn detach_then_attach_keeps_camera() {
        let m = map();
        m.lock().camera.zoom = 12.5;
        m.detach_surface();
        assert_eq!(m.camera_zoom(), 12.5);
        // No native window on the desktop: attaching fails and keeps the camera.
        assert_eq!(m.attach_surface(1, 320, 240), Err(MapError::NoWindow));
        m.detach_surface();
        assert_eq!(m.camera_zoom(), 12.5);
    }

    #[test]
    fn starts_at_the_pack_start_view() {
        let m = map();
        let (_, zoom) = m.pack.loaded().start_view();
        assert_eq!(m.camera_zoom(), zoom);
        assert_eq!(m.lock().camera.pixel_ratio, 2.75);
    }

    #[test]
    fn motion_without_surface_requests_frames_until_idle() {
        let m = map();
        let start = m.camera_zoom();
        {
            let mut guard = m.lock();
            let inner = &mut *guard;
            inner.motion.zoom_by(&inner.camera, 2.0, [0.0, 0.0]);
        }
        // The first frame has no previous time: dt 0, still animating.
        assert!(m.render_frame(1_000_000_000));
        let mut t = 1_000_000_000;
        let mut frames = 0;
        while m.render_frame(t) {
            t += 8_333_333;
            frames += 1;
            assert!(frames < 120, "zoom animation never ends");
        }
        assert!((m.camera_zoom() - (start + 1.0)).abs() < 1e-6);
        assert_eq!(m.frames_rendered(), 0);
        // Idle again: the next frame needs no other.
        assert!(!m.render_frame(t + 1_000_000_000));
    }

    #[test]
    fn fling_requests_frames_until_idle() {
        let m = map();
        m.fling(2000.0, 0.0);
        let mut t: i64 = 5_000_000_000;
        let end = t + 3_000_000_000;
        assert!(m.render_frame(t), "a fling needs frames");
        let mut frames = 1;
        while m.render_frame(t) {
            t += 8_333_333;
            frames += 1;
            assert!(t < end, "the fling did not stop within 3 s");
        }
        assert!(frames > 10, "the fling stopped after {frames} frames");
        assert_eq!(m.frames_rendered(), 0);
        assert!(!m.render_frame(t + 8_333_333));
    }

    #[test]
    fn render_after_a_panic_under_the_lock() {
        let m = map();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = m.lock();
            panic!("test");
        }));
        assert!(r.is_err());
        assert!(!m.render_frame(0));
        assert!(m.camera_zoom().is_finite());
        assert_eq!(m.gpu_error_count(), 0);
        assert_eq!(m.last_gpu_error(), None);
    }

    #[test]
    fn idle_frame_is_not_drawn() {
        // No surface on the desktop: nothing is ever drawn, and idle frames
        // stay idle.
        let m = sized_map();
        assert!(!m.render_frame(0));
        assert!(!m.render_frame(8_333_333));
        assert_eq!(m.frames_rendered(), 0);
    }

    #[test]
    fn a_frame_is_skipped_only_when_nothing_changed() {
        let cam = camera(&sized_map());
        let moved = Camera {
            zoom: cam.zoom + 0.1,
            ..cam
        };
        let skip = Inner::can_skip;
        let drawn = Some((cam, false));
        assert!(skip(drawn, (cam, false), false, false));
        assert!(!skip(None, (cam, false), false, false), "never drawn");
        assert!(!skip(drawn, (moved, false), false, false), "camera moved");
        assert!(!skip(drawn, (cam, true), false, false), "style changed");
        assert!(!skip(drawn, (cam, false), true, false), "input or motion");
        assert!(
            !skip(drawn, (cam, false), false, true),
            "tile to upload or label fading"
        );
    }

    #[test]
    fn covered_rects_are_checked_and_force_a_frame() {
        let m = map();
        let r = |left, top, right, bottom| ScreenRect {
            left,
            top,
            right,
            bottom,
        };
        {
            let mut inner = m.lock();
            inner.last_drawn = Some((inner.camera, false));
        }
        let mut rects = vec![
            r(0.0, 0.0, 1080.0, 120.0),
            r(10.0, 10.0, 10.0, 50.0),
            r(f32::NAN, 0.0, 5.0, 5.0),
            r(50.0, 60.0, 40.0, 70.0),
        ];
        rects.extend((0..20).map(|i| r(0.0, i as f32, 100.0, 200.0)));
        m.set_covered_rects(rects);
        let inner = m.lock();
        assert_eq!(inner.covered.len(), MAX_COVERED_BOXES);
        assert_eq!(inner.covered[0], [0.0, 0.0, 1080.0, 120.0]);
        assert_eq!(inner.covered[1], [0.0, 0.0, 100.0, 200.0]);
        assert!(inner.last_drawn.is_none(), "the next frame is drawn");
    }

    #[test]
    fn fixture_map_view_has_labels() {
        assert!(map().lock().atlas.is_some());
    }

    #[test]
    fn animating_labels_keep_frames_coming() {
        let frame = |animating| Drawn::Frame {
            pending: 0,
            animating,
            label_ms: 0.0,
        };
        let cam = camera(&sized_map());
        let drawn = Some((cam, false));
        let mut failed = 0;
        // A fading label: another frame, and it is not skipped as unchanged.
        let (more, animating) = frame_decision(&frame(true), false, false, &mut failed);
        assert!(more && animating);
        assert!(!Inner::can_skip(drawn, (cam, false), false, animating));
        // The fade ended: the loop stops and the still frame may be skipped.
        let (more, animating) = frame_decision(&frame(false), false, false, &mut failed);
        assert!(!more && !animating);
        assert!(Inner::can_skip(drawn, (cam, false), false, animating));
        // Anything but a drawn, fading frame clears the flag.
        for d in [Drawn::Skipped, Drawn::Retry, Drawn::Nothing] {
            assert!(!frame_decision(&d, false, false, &mut failed).1);
        }
    }

    /// A map whose camera has a size (no surface sets one on the desktop).
    fn sized_map() -> Arc<MapView> {
        let m = map();
        let mut inner = m.lock();
        inner.camera.width = 400;
        inner.camera.height = 300;
        drop(inner);
        m
    }

    fn camera(m: &MapView) -> Camera {
        m.lock().camera
    }

    fn assert_close(a: Camera, b: Camera) {
        assert!(
            (a.zoom - b.zoom).abs() < 1e-9,
            "zoom {} vs {}",
            a.zoom,
            b.zoom
        );
        assert!((a.center.x - b.center.x).abs() < 1e-12);
        assert!((a.center.y - b.center.y).abs() < 1e-12);
    }

    #[test]
    fn pan_and_pinch_compose_like_sequential_calls() {
        let m = sized_map();
        let mut expected = camera(&m);
        m.pan(10.0, 5.0, 200.0, 150.0);
        m.zoom_by(2.0, 100.0, 50.0);
        m.pan(-3.0, 4.0, 200.0, 150.0);
        m.zoom_by(0.8, 30.0, 60.0);
        m.pan(7.0, -2.0, 200.0, 150.0);
        expected.pan_pixels(10.0, 5.0);
        expected.zoom_at(2.0, [100.0, 50.0]);
        expected.pan_pixels(-3.0, 4.0);
        expected.zoom_at(f64::from(0.8f32), [30.0, 60.0]);
        expected.pan_pixels(7.0, -2.0);
        // Gestures alone need no further frame.
        assert!(!m.render_frame(0));
        assert_close(camera(&m), expected);
        // The queue was drained: the next frame changes nothing.
        assert!(!m.render_frame(8_333_333));
        assert_close(camera(&m), expected);
    }

    #[test]
    fn rotation_and_tilt_fold() {
        let m = sized_map();
        m.rotate_by(10.0, 100.0, 100.0);
        m.rotate_by(5.0, 100.0, 100.0);
        m.tilt_by(20.0);
        assert!(!m.render_frame(0));
        // Clockwise fingers turn the map clockwise: the bearing falls.
        assert!(
            (m.camera_bearing() - 345.0).abs() < 1e-9,
            "{}",
            m.camera_bearing()
        );
        assert!((m.camera_pitch() - 20.0).abs() < 1e-9);
        m.tilt_by(100.0);
        m.render_frame(8_333_333);
        assert_eq!(m.camera_pitch(), 60.0);
    }

    #[test]
    fn fold_applies_pan_then_rotation_then_tilt() {
        let m = sized_map();
        let mut expected = camera(&m);
        m.tilt_by(30.0);
        m.rotate_by(20.0, 120.0, 90.0);
        m.pan(15.0, 10.0, 220.0, 160.0);
        // Documented order: shift, rotation, tilt (the queue is order-free
        // between kinds), on the pitch-0 camera.
        expected.drag([205.0, 150.0], [220.0, 160.0]);
        expected.rotate_about(-20.0, [120.0, 90.0]);
        expected.tilt_by(30.0);
        m.render_frame(0);
        assert_close(camera(&m), expected);
    }

    #[test]
    fn clockwise_finger_rotation_turns_the_map_clockwise() {
        let m = sized_map();
        let anchor = [200.0f32, 150.0];
        let right = camera(&m).screen_to_world([260.0, 150.0]).unwrap();
        let before = camera(&m).world_to_screen(right).unwrap();
        m.rotate_by(10.0, anchor[0], anchor[1]);
        m.render_frame(0);
        let after = camera(&m).world_to_screen(right).unwrap();
        // A point right of the anchor moves down on screen (y grows).
        assert!(after[1] > before[1] + 1.0, "{before:?} -> {after:?}");
        // The anchor's ground point does not move.
        let a = camera(&m).screen_to_world(anchor).unwrap();
        let a0 = camera(&m).world_to_screen(a).unwrap();
        assert!((a0[0] - anchor[0]).abs() < 0.01 && (a0[1] - anchor[1]).abs() < 0.01);
    }

    #[test]
    fn rotation_stops_a_queued_fling() {
        let m = sized_map();
        m.fling(3000.0, 0.0);
        assert!(m.render_frame(0));
        m.fling(2000.0, 0.0);
        m.rotate_by(1.0, 10.0, 10.0);
        assert!(!m.render_frame(8_333_333), "the fingers are down: no fling");
        m.fling(2000.0, 0.0);
        m.tilt_by(1.0);
        assert!(!m.render_frame(16_666_667));
    }

    #[test]
    fn flat_pan_is_unchanged() {
        let m = sized_map();
        let mut expected = camera(&m);
        m.pan(10.0, 5.0, 33.0, 77.0);
        m.pan(-4.0, 9.0, 40.0, 90.0);
        expected.pan_pixels(10.0, 5.0);
        expected.pan_pixels(-4.0, 9.0);
        m.render_frame(0);
        assert_close(camera(&m), expected);
    }

    #[test]
    fn tilted_pan_keeps_the_content_under_the_finger() {
        let m = sized_map();
        m.tilt_by(50.0);
        m.render_frame(0);
        let c0 = camera(&m);
        let (from, to) = ([150.0f32, 200.0], [170.0f32, 230.0]);
        let ground = c0.screen_to_world(from).unwrap();
        m.pan(20.0, 30.0, to[0], to[1]);
        m.render_frame(8_333_333);
        let s = camera(&m).world_to_screen(ground).unwrap();
        assert!(
            (s[0] - to[0]).abs() < 0.05 && (s[1] - to[1]).abs() < 0.05,
            "{s:?}"
        );
    }

    #[test]
    fn pinch_at_the_zoom_limit_does_not_drift() {
        let m = sized_map();
        m.lock().camera.zoom = brumie_core::view::MAX_CAMERA_ZOOM;
        let before = camera(&m);
        m.zoom_by(1.5, 120.0, 80.0);
        m.zoom_by(1.5, 120.0, 80.0);
        m.render_frame(0);
        assert_close(camera(&m), before);
    }

    #[test]
    fn ignores_non_finite_or_non_positive_input() {
        let m = sized_map();
        let before = camera(&m);
        m.pan(f32::NAN, 1.0, 0.0, 0.0);
        m.pan(1.0, f32::INFINITY, 0.0, 0.0);
        m.pan(1.0, 1.0, f32::NAN, 0.0);
        m.rotate_by(f32::NAN, 0.0, 0.0);
        m.rotate_by(1.0, f32::NAN, 0.0);
        m.tilt_by(f32::INFINITY);
        m.zoom_by(0.0, 10.0, 10.0);
        m.zoom_by(-2.0, 10.0, 10.0);
        m.zoom_by(f32::INFINITY, 10.0, 10.0);
        m.zoom_by(2.0, f32::NAN, 10.0);
        m.animate_zoom_by(f32::NAN, 10.0, 10.0);
        assert!(!m.render_frame(0));
        assert_eq!(camera(&m), before);
    }

    #[test]
    fn stop_cancels_a_queued_fling() {
        let m = sized_map();
        let before = camera(&m);
        m.fling(2000.0, 0.0);
        m.stop_motion();
        assert!(!m.render_frame(0));
        assert!(!m.render_frame(8_333_333));
        assert_eq!(camera(&m), before);
    }

    #[test]
    fn stop_ends_a_running_fling() {
        let m = sized_map();
        m.fling(2000.0, 0.0);
        assert!(m.render_frame(0));
        assert!(m.render_frame(8_333_333));
        m.stop_motion();
        assert!(!m.render_frame(16_666_667));
    }

    #[test]
    fn pan_after_a_queued_fling_cancels_it() {
        let m = sized_map();
        // A fling already running, then a new fling and a pan in one frame.
        m.fling(3000.0, 0.0);
        assert!(m.render_frame(0));
        m.fling(2000.0, 0.0);
        m.pan(5.0, 0.0, 200.0, 150.0);
        assert!(!m.render_frame(8_333_333), "the finger is down: no fling");
        // Same for a pinch.
        m.fling(2000.0, 0.0);
        m.zoom_by(1.1, 10.0, 10.0);
        assert!(!m.render_frame(16_666_667));
    }

    #[test]
    fn fling_after_the_last_pan_keeps_flinging() {
        let m = sized_map();
        m.pan(5.0, 0.0, 200.0, 150.0);
        m.fling(2000.0, 0.0);
        assert!(m.render_frame(0));
    }

    #[test]
    fn double_tap_animates_one_zoom_level() {
        let m = sized_map();
        let start = m.camera_zoom();
        m.animate_zoom_by(2.0, 200.0, 150.0);
        let mut t = 0;
        while m.render_frame(t) {
            t += 8_333_333;
            assert!(t < 1_000_000_000, "the zoom animation never ends");
        }
        assert!((m.camera_zoom() - (start + 1.0)).abs() < 1e-6);
    }

    /// Drive mode: a real trip on the fixture, fed by hand. The trip clock
    /// is moved on with the frame clock (`frame`), so the puck's motion is
    /// measured between frames as on the phone.
    mod drive {
        use super::*;
        use crate::nav::tests::{JAUDE, STATION, along, bounded, fix_at, nav};
        use crate::nav::{GpsFix, Navigator};
        use brumie_core::geo::project;
        use brumie_core::view::{FOLLOW_PITCH_DEG, follow_zoom};

        const FRAME_NS: i64 = 16_000_000;

        struct Drive {
            m: Arc<MapView>,
            n: Arc<Navigator>,
            shape: Vec<brumie_core::geo::LonLat>,
            t: i64,
        }

        impl Drive {
            /// A sized map with a navigator and a real trip from the Jaude to
            /// the station; no fix yet.
            fn start() -> Drive {
                let m = sized_map();
                let n = nav();
                let route = bounded({
                    let n = n.clone();
                    move || n.plan_fastest(Some(JAUDE), STATION)
                })
                .expect("a route");
                n.start_trip(route.clone(), false).expect("starts");
                m.set_navigator(Some(n.clone()));
                Drive {
                    m,
                    n,
                    shape: route.route.shape.clone(),
                    t: 1_000_000_000,
                }
            }

            /// A fix `d` m along the route at `speed` m/s.
            fn fix(&self, d: f64, speed: f32) -> GpsFix {
                let (p, bearing) = along(&self.shape, d);
                GpsFix {
                    speed_mps: Some(speed),
                    ..fix_at(p, bearing)
                }
            }

            /// One frame 16 ms after the previous; returns whether another
            /// is asked for.
            fn frame(&mut self) -> bool {
                self.t += FRAME_NS;
                self.n.advance_clock_ms((FRAME_NS / 1_000_000) as u64);
                self.m.step_for_test(self.t)
            }

            /// Frames for `seconds` of frame time, whatever they return.
            fn run(&mut self, seconds: f64) {
                let n = (seconds * 1e9 / FRAME_NS as f64).ceil() as usize;
                for _ in 0..n {
                    self.frame();
                }
            }
        }

        impl Drop for Drive {
            fn drop(&mut self) {
                self.m.set_navigator(None);
                self.n.close();
            }
        }

        #[test]
        fn trip_turns_follow_on() {
            let mut d = Drive::start();
            d.n.on_fix(d.fix(20.0, 10.0));
            d.run(2.0);
            assert!(d.m.is_following());
            let pitch = d.m.camera_pitch();
            assert!((pitch - FOLLOW_PITCH_DEG).abs() < 0.5, "pitch {pitch}");
            assert!(matches!(d.m.lock().detail, Detail::Driving));
        }

        #[test]
        fn the_puck_moves_beside_the_panels() {
            let mut d = Drive::start();
            d.m.set_puck_x(0.7);
            d.n.on_fix(d.fix(20.0, 0.0));
            d.run(6.0);
            let place = |m: &MapView, n: &Navigator| {
                let camera = m.lock().camera;
                let puck = n.drive_frame(&camera, false).unwrap().overlay.puck;
                let [x, _] = camera.world_to_screen(puck.expect("a puck").pos).unwrap();
                f64::from(x) / f64::from(camera.width)
            };
            let x = place(&d.m, &d.n);
            assert!((x - 0.7).abs() < 0.01, "at {x}");
            // Back to the middle mid-trip, as after a rotation.
            d.m.set_puck_x(0.5);
            d.run(6.0);
            let x = place(&d.m, &d.n);
            assert!((x - 0.5).abs() < 0.01, "at {x}");
        }

        #[test]
        fn gesture_pauses_follow_then_it_returns() {
            let mut d = Drive::start();
            d.n.on_fix(d.fix(20.0, 10.0));
            d.run(1.0);
            assert!(d.m.is_following());
            d.m.pan(30.0, 0.0, 200.0, 150.0);
            d.frame();
            assert!(!d.m.is_following(), "a pan pauses follow mode");
            // Still paused just before 8 s: the camera stays where the
            // finger left it.
            d.run(FOLLOW_RETURN_S - 0.1);
            assert!(!d.m.is_following(), "back too early");
            let held = camera(&d.m);
            d.frame();
            assert_eq!(camera(&d.m), held, "the paused camera does not move");
            d.run(0.2);
            assert!(d.m.is_following(), "back 8 s after the last gesture");
            // Every other gesture pauses it too.
            d.m.zoom_by(1.2, 100.0, 100.0);
            d.frame();
            assert!(!d.m.is_following(), "pinch");
            d.m.recenter();
            d.frame();
            d.m.rotate_by(5.0, 100.0, 100.0);
            d.frame();
            assert!(!d.m.is_following(), "rotation");
            d.m.recenter();
            d.frame();
            d.m.tilt_by(-5.0);
            d.frame();
            assert!(!d.m.is_following(), "tilt");
        }

        #[test]
        fn recenter_resumes_follow() {
            let mut d = Drive::start();
            d.n.on_fix(d.fix(20.0, 10.0));
            d.run(1.0);
            d.m.pan(80.0, 40.0, 200.0, 150.0);
            d.frame();
            assert!(!d.m.is_following());
            d.m.recenter();
            assert!(d.frame(), "the camera glides back in");
            assert!(d.m.is_following());
            // It glides back: pitch back near the follow pitch after 2 s.
            d.m.tilt_by(-40.0);
            d.frame();
            d.m.recenter();
            d.run(2.0);
            assert!(d.m.is_following());
            assert!((d.m.camera_pitch() - FOLLOW_PITCH_DEG).abs() < 0.5);
        }

        #[test]
        fn recenter_without_a_trip_does_nothing() {
            let m = sized_map();
            m.recenter();
            assert!(!m.step_for_test(0));
            assert!(!m.is_following());
            assert_eq!(m.camera_pitch(), 0.0);
        }

        /// Review focus 4: a car standing still stops the frames once the
        /// puck and the follow camera have settled, and the next fix starts
        /// them again. The camera starts at the car, at the follow zoom
        /// (as when it showed the car before), and glides in the pitch,
        /// bearing and puck place.
        #[test]
        fn still_car_stops_frames() {
            let mut d = Drive::start();
            let fix = d.fix(20.0, 0.0);
            let turn_m = {
                d.n.on_fix(fix);
                d.n.snapshot().expect("a trip").distance_to_turn_m
            };
            {
                let mut inner = d.m.lock();
                inner.camera.center = project(brumie_core::geo::LonLat {
                    lon: fix.lon,
                    lat: fix.lat,
                });
                inner.camera.zoom = follow_zoom(0.0, turn_m);
            }
            let start = d.t;
            while d.frame() {
                assert!(
                    d.t - start <= 3_000_000_000,
                    "still drawing 3 s after a still fix"
                );
            }
            assert!(d.m.is_following());
            assert!((d.m.camera_pitch() - FOLLOW_PITCH_DEG).abs() < 0.05);
            // Idle frames (a request from Kotlin) stay idle.
            assert!(!d.frame());
            assert!(!d.frame());
            // The next fix, even at the same spot, is drawn.
            d.n.on_fix(fix);
            assert!(d.frame(), "a new fix asks for frames again");
        }

        #[test]
        fn trip_end_restores_browsing() {
            let mut d = Drive::start();
            d.n.on_fix(d.fix(20.0, 10.0));
            d.run(2.0);
            assert!(d.m.camera_pitch() > 45.0);
            d.n.end_trip();
            assert!(d.frame(), "the camera eases back");
            d.run(1.0);
            assert!(!d.m.is_following());
            let bearing = d.m.camera_bearing();
            assert!(bearing < 1e-6 || bearing > 360.0 - 1e-6, "{bearing}");
            assert!(d.m.camera_pitch() < 1e-6);
            assert!(!d.frame(), "browsing and idle: no more frames");
            let inner = d.m.lock();
            assert!(matches!(inner.detail, Detail::Browsing));
            let o = inner.overlay.as_ref().expect("an empty overlay to send");
            assert!(o.lines.is_empty() && o.puck.is_none() && o.pin.is_none());
        }

        #[test]
        fn no_navigator_ends_drive_mode() {
            let mut d = Drive::start();
            d.n.on_fix(d.fix(20.0, 10.0));
            d.run(1.0);
            d.m.set_navigator(None);
            d.run(1.0);
            assert!(!d.m.is_following());
            assert!(d.m.camera_pitch() < 1e-6);
        }

        #[test]
        fn center_is_the_camera_center() {
            let m = map();
            let c = m.center();
            let back = project(brumie_core::geo::LonLat {
                lon: c.lon,
                lat: c.lat,
            });
            let cam = camera(&m);
            assert!((back.x - cam.center.x).abs() < 1e-12);
            assert!((back.y - cam.center.y).abs() < 1e-12);
        }
    }

    /// R-I: the UI thread never waits for the render lock, which
    /// `render_frame` holds across the vsync wait.
    #[test]
    fn gestures_never_wait_for_the_render_lock() {
        let m = sized_map();
        let held = m.lock();
        let (done, finished) = std::sync::mpsc::channel();
        let ui = {
            let m = Arc::clone(&m);
            std::thread::spawn(move || {
                m.stop_motion();
                m.pan(1.0, 2.0, 3.0, 4.0);
                m.zoom_by(1.2, 3.0, 4.0);
                m.rotate_by(1.0, 3.0, 4.0);
                m.tilt_by(1.0);
                m.animate_zoom_by(2.0, 5.0, 6.0);
                m.fling(100.0, 0.0);
                let stats = m.frame_stats();
                let frames = m.frames_rendered();
                done.send((stats, frames)).unwrap();
            })
        };
        let (stats, frames) = finished
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("a gesture method waited for the render lock");
        drop(held);
        ui.join().unwrap();
        assert_eq!(stats.frames, 0);
        assert_eq!(frames, 0);
    }
}
