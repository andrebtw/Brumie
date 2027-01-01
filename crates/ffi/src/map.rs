// SPDX-License-Identifier: GPL-3.0-or-later
//! The map view: camera, motion and the wgpu surface the map is drawn on.
//!
//! Threading: every method may be called from any thread (UniFFI). The app
//! calls the GPU methods (`attach_surface`, `resize`, `detach_surface`,
//! `render_frame`) from its render thread only, so all wgpu work happens
//! there. Six mutexes of its own, never nested with each other:
//! - `inner`, the render lock: camera, motion, follow mode and GPU state.
//!   `render_frame` holds it while `get_current_texture` waits for vsync.
//! - `input`: gestures queued by the UI thread (see [`PendingInput`]).
//! - `browse`: what to show and where to go while browsing, queued by the UI
//!   thread (see [`BrowseRequest`]).
//! - `seen`: the last frame's camera, for `center` and `point_at`.
//! - `stats`: frame timing for the debug overlay.
//! - `navigator`: the navigator whose trip the map shows; `render_frame`
//!   clones it out before taking `inner`.
//!
//! The locks of others taken while holding `inner`, one at a time, by
//! `render_frame`: the navigator's (`Navigator::drive_frame`, then
//! `Navigator::position` without a trip) and the shown plan's
//! (`RoutePlan::view`). The order is always `inner`, then navigator,
//! then the plan's; neither takes a `MapView` lock. A plan's last handle
//! takes locks when dropped, so plans are dropped with none held.
//!
//! The gesture methods (`pan`, `zoom_by`, `animate_zoom_by`, `fling`,
//! `stop_motion`), the browsing methods (`recenter`, `show_*`, `go_to`,
//! `fit*`, `center`, `point_at`), `is_following`, `is_flinging` and
//! `frame_stats` take only `input`, `browse`, `seen` or `stats` (or an
//! atomic), never the render lock, and none of those is ever held across a
//! GPU call: the UI thread never waits for a frame. `hit_test` takes the
//! render lock: call it on another thread.
//!
//! The device is created on the first attach and kept; the surface is
//! recreated on every attach and dropped on detach, before the native window
//! it draws into is released.
//!
//! Nothing here logs, and no error carries a string: the camera center never
//! leaves this module.

use crate::browse::{
    self, Browse, BrowseRequest, CameraMove, MAX_PINS, MapHit, MapPin, PlanRequest, TAP_SLOP_PX,
};
use crate::gpu_errors::{self, GpuErrorKind, GpuErrors};
use crate::nav::{DriveFrame, GeoPoint, Navigator, Position};
use crate::pack::PackHandle;
use crate::plan::RoutePlan;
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

/// Seconds the camera takes to go to a place, or to turn north up and flat
/// when a trip ends.
const CAMERA_EASE_S: f64 = 0.6;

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
    browse: Mutex<BrowseRequest>,
    /// The camera of the last frame; without a size before the first one.
    seen: Mutex<Camera>,
    stats: Mutex<FrameTimer>,
    /// The navigator whose trip is shown, if any.
    navigator: Mutex<Option<Arc<Navigator>>>,
    /// Follow mode as of the last frame, for `is_following` (the UI thread
    /// never waits for the render lock).
    following: AtomicBool,
    /// Whether a fling ran as of the last frame, for `is_flinging`.
    flinging: AtomicBool,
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
///   (`touched`).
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

impl ScreenRect {
    pub(crate) fn to_box(self) -> [f32; 4] {
        [self.left, self.top, self.right, self.bottom]
    }

    /// The box, unless it is not finite or empty.
    pub(crate) fn usable(self) -> Option<[f32; 4]> {
        let b = self.to_box();
        (b.iter().all(|v| v.is_finite()) && b[2] > b[0] && b[3] > b[1]).then_some(b)
    }
}

struct Inner {
    camera: Camera,
    motion: Motion,
    /// Where the eased camera move that runs as `motion` ends.
    easing: Option<CameraPose>,
    /// The camera is on its way to the routes of the plan shown.
    fitting: bool,
    /// The camera move to start once the camera has a size.
    next_move: Option<CameraMove>,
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
    browse: Browse,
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

    /// The browsing requests. Never held with another lock.
    fn browse(&self) -> MutexGuard<'_, BrowseRequest> {
        self.browse.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The gesture queue, for a new gesture: it takes the camera over from
    /// a queued camera move.
    fn gesture(&self) -> MutexGuard<'_, PendingInput> {
        self.browse().camera = None;
        self.input()
    }

    /// The last frame's camera. Never held with another lock.
    fn seen(&self) -> MutexGuard<'_, Camera> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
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
                easing: None,
                fitting: false,
                next_move: None,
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
                browse: Browse::default(),
                covered: Vec::new(),
                puck_x: 0.5,
                gpu_errors: GpuErrors::new(),
                surface: None,
                gpu: None,
                instance: None,
            }),
            input: Mutex::new(PendingInput::NONE),
            browse: Mutex::default(),
            seen: Mutex::new(camera),
            stats: Mutex::new(FrameTimer::new()),
            navigator: Mutex::new(None),
            following: AtomicBool::new(false),
            flinging: AtomicBool::new(false),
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
            inner.set_camera_size(width, height);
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
                .filter_map(|r| r.usable())
                .take(MAX_COVERED_BOXES),
        );
        // The screen may show labels now covered: draw the next frame.
        inner.last_drawn = None;
    }

    /// Applies the gestures queued since the last frame, steps the motion to
    /// `frame_time_nanos` (Choreographer frame time), takes the trip's
    /// overlay and steps the follow camera (see [`Self::set_navigator`]) or,
    /// without a trip, starts the queued camera move and takes the browsing
    /// overlay, and draws a frame if a surface is attached. Returns true while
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
        let request = core::mem::take(&mut *self.browse());
        // Cloned out before the render lock (never nested with it); dropped
        // after it is released.
        let navigator = self.navigator_slot().clone();
        let (drawn, more, camera, old_plan) = {
            let mut guard = self.lock();
            let inner = &mut *guard;
            if input.touched || input.motion.is_some() {
                // A gesture stops a camera move. One queued since is newer.
                inner.next_move = None;
                inner.fitting = false;
                if inner.easing.take().is_some() {
                    inner.motion.stop();
                }
            }
            inner.next_move = request.camera.or(inner.next_move);
            let old_plan = inner.browse.take(request.point, request.pins, request.plan);
            input.apply(&mut inner.camera, &mut inner.motion);
            if input.touched {
                inner.drive.pause(frame_time_nanos);
            }
            let dt = inner.previous_frame_nanos.map_or(0.0, |previous| {
                frame_time_nanos.saturating_sub(previous) as f64 / 1e9
            });
            // `Motion::step` clamps dt (negative counts as 0, long gaps are cut).
            if !inner.motion.step(&mut inner.camera, dt) {
                inner.easing = None;
            }
            // Lock order: `inner`, then the navigator's (once per frame).
            let frame = navigator
                .as_ref()
                .and_then(|n| n.drive_frame(&inner.camera, inner.dark));
            let trip = frame.is_some();
            let drive_more = inner.drive_step(frame, frame_time_nanos, dt);
            let browse_changed =
                !trip && inner.browse_step(navigator.as_ref().and_then(|n| n.position()));
            let drawn = inner.draw(input != PendingInput::NONE || drive_more || browse_changed);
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
            self.flinging
                .store(inner.motion.is_fling(), Ordering::Relaxed);
            (drawn, more, inner.camera, old_plan)
        };
        *self.seen() = camera;
        drop(old_plan);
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
        self.gesture().pan(dx, dy, x, y);
    }

    /// Two-finger twist about the screen point (`x`, `y`). `delta_deg` is the
    /// fingers' rotation, positive = clockwise on screen; the map follows the
    /// fingers, so the bearing changes by `-delta_deg` and the ground point
    /// under the anchor stays put. Queued for the next frame; a non-finite
    /// value is ignored.
    pub fn rotate_by(&self, delta_deg: f32, x: f32, y: f32) {
        self.gesture().rotate(f64::from(delta_deg), [x, y]);
    }

    /// Changes the pitch by `delta_deg` (positive = more tilt, clamped to
    /// 0..=60). Queued for the next frame; a non-finite value is ignored.
    pub fn tilt_by(&self, delta_deg: f32) {
        self.gesture().tilt(f64::from(delta_deg));
    }

    /// Pinch: scales the map by `factor` about the screen point (`x`, `y`)
    /// at once (no animation). Queued for the next frame; never waits for
    /// the render thread. A factor that is not finite and > 0 is ignored.
    pub fn zoom_by(&self, factor: f32, x: f32, y: f32) {
        self.gesture().zoom(f64::from(factor), [x, y]);
    }

    /// Double tap: animates a zoom by `factor` about (`x`, `y`), replacing
    /// any running motion. Queued for the next frame.
    pub fn animate_zoom_by(&self, factor: f32, x: f32, y: f32) {
        let mut input = self.gesture();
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
    /// is removed) the browsing overlay comes back, labels go back to
    /// browsing detail and the camera eases to north up, flat. Without a
    /// trip the map shows the navigator's latest position. Never waits for
    /// the render thread.
    pub fn set_navigator(&self, nav: Option<Arc<Navigator>>) {
        let old = core::mem::replace(&mut *self.navigator_slot(), nav);
        // A last reference is dropped outside the slot's lock.
        drop(old);
    }

    /// Follow mode on again while a trip runs (the camera glides in).
    /// Without a trip the camera goes to the latest position, north up and
    /// flat, at least at zoom 15; it stays where it is when there is none.
    /// Queued for the next frame, as [`Self::go_to`].
    pub fn recenter(&self) {
        self.browse().camera = Some(CameraMove::Recenter);
    }

    /// The picked point, under the violet pin (`None`: no pin). Shown while
    /// no trip runs, as all of the browsing overlay. Queued for the next
    /// frame.
    pub fn show_point(&self, at: Option<GeoPoint>) {
        self.browse().point = Some(at);
    }

    /// The places of a category: the first 100, the first one on top. An
    /// empty list clears them. Queued for the next frame.
    pub fn show_pins(&self, mut pins: Vec<MapPin>) {
        pins.truncate(MAX_PINS);
        self.browse().pins = Some(pins);
    }

    /// The routes of `plan` found so far, card `selected` on top, `tags[i]`
    /// on the route of card `i`. New cards show at the next frame drawn; the
    /// app asks for one. `None` shows no routes. Queued for the next frame.
    pub fn show_plan(&self, plan: Option<Arc<RoutePlan>>, selected: u32, tags: Vec<String>) {
        let request = plan.map(|plan| PlanRequest {
            plan,
            selected: selected as usize,
            tags,
        });
        let old = self.browse().plan.replace(request);
        // A plan's last handle is dropped outside the queue's lock.
        drop(old);
    }

    /// Moves the camera so `at` is at the center of `free` (the part of the
    /// screen no panel covers, in surface px), at least at zoom 16; bearing
    /// and pitch stay. Like every camera move it eases, or jumps when the way
    /// is longer than 3 screen widths; a gesture stops it, a later move
    /// replaces it, and none starts while a trip runs. Queued for the next
    /// frame.
    pub fn go_to(&self, at: GeoPoint, free: ScreenRect) {
        if let Some(m) = CameraMove::go_to(at, free) {
            self.browse().camera = Some(m);
        }
    }

    /// Moves the camera, north up and flat, so all `points` show in `free`.
    /// Without points nothing moves. See [`Self::go_to`].
    pub fn fit(&self, points: Vec<GeoPoint>, free: ScreenRect) {
        if let Some(m) = CameraMove::fit(&points, free) {
            self.browse().camera = Some(m);
        }
    }

    /// [`Self::fit`] for the routes found so far of the plan shown. Without
    /// any nothing moves.
    pub fn fit_plan(&self, free: ScreenRect) {
        self.browse().camera = Some(CameraMove::FitPlan { free });
    }

    /// The ground at a screen point as of the last frame; `None` above the
    /// horizon and before the first frame. Never waits for the render thread.
    pub fn point_at(&self, x: f32, y: f32) -> Option<GeoPoint> {
        let camera = *self.seen();
        if camera.width == 0 || camera.height == 0 {
            return None;
        }
        Some(unproject(camera.screen_to_world([x, y])?).into())
    }

    /// The pin (the first one shown before the others), else the place name
    /// or icon, within 8 logical px of a screen point, as of the last frame.
    /// Nothing while a trip runs. Waits for the frame being drawn: never
    /// call it on the UI thread.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<MapHit> {
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let inner = self.lock();
        if inner.drive.driving {
            return None;
        }
        let slop = TAP_SLOP_PX * inner.camera.effective_pixel_ratio() as f32;
        if let Some(index) = inner.browse.pin_at(&inner.camera, [x, y], slop) {
            return Some(MapHit::Pin { index });
        }
        let renderer = inner.gpu.as_ref()?.renderer.as_ref()?;
        let label = browse::map_label(renderer.label_at([x, y], slop)?);
        Some(MapHit::Label { label })
    }

    /// Whether the camera follows the trip's puck (as of the last frame).
    /// The app shows the recenter button while a trip runs and this is
    /// false. Never waits for the render thread.
    pub fn is_following(&self) -> bool {
        self.following.load(Ordering::Relaxed)
    }

    /// Whether the map still moves from a fling (as of the last frame): a
    /// finger put down then only stops it. Never waits for the render thread.
    pub fn is_flinging(&self) -> bool {
        self.flinging.load(Ordering::Relaxed)
    }

    /// The camera center: the search reference without a fix, and where a
    /// simulated trip starts, as of the last frame. Never logged; never
    /// waits for the render thread.
    pub fn center(&self) -> GeoPoint {
        let center = self.seen().pose().center;
        GeoPoint::from(unproject(center))
    }

    /// Release after a drag: the content keeps moving with the finger's
    /// velocity (`vx`, `vy`) in px/s and slows down. A slow release stops
    /// any motion. Queued for the next frame.
    pub fn fling(&self, vx: f32, vy: f32) {
        self.gesture().motion = Some(MotionRequest::Fling([vx, vy]));
    }

    /// Finger down: stops a fling or zoom animation. Queued for the next
    /// frame; cancels a fling or zoom queued before it.
    pub fn stop_motion(&self) {
        self.gesture().motion = Some(MotionRequest::Stop);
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
    /// The surface's size, so the next frame moves the camera for it.
    fn set_camera_size(&mut self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.camera.width = width;
            self.camera.height = height;
        }
    }

    fn ease_to(&mut self, to: CameraPose) {
        self.motion.ease_to(&self.camera, to, CAMERA_EASE_S);
        self.easing = Some(to);
    }

    /// A frame without a trip: starts the queued camera move and takes the
    /// browsing overlay. Returns whether that overlay needs a frame.
    fn browse_step(&mut self, position: Option<Position>) -> bool {
        self.browse.refresh_plan();
        if self.camera.width > 0
            && self.camera.height > 0
            && let Some(m) = self.next_move.take()
        {
            // From where a running move ends: its half-way zoom, bearing and
            // pitch are nobody's choice.
            let base = self.easing.unwrap_or(self.camera.pose());
            let at = position.as_ref().map(|p| p.pos);
            if let Some(to) = self.browse.target(m, &self.camera, base, at) {
                self.fitting = matches!(m, CameraMove::FitPlan { .. });
                if browse::is_far(&self.camera, &to) {
                    self.motion.stop();
                    self.easing = None;
                    self.camera.set_pose(to);
                } else {
                    self.ease_to(to);
                }
            }
        }
        if self.fitting && !self.motion.is_active() {
            self.fitting = false;
            self.browse.settle_tags();
        }
        let style = if self.dark { &self.night } else { &self.day };
        self.browse.step(
            &self.camera,
            self.dark,
            &style.labels,
            position,
            &mut self.overlay,
        )
    }

    /// Hands the browsing overlay to a renderer just made. A trip's comes
    /// with every frame.
    fn renew_overlay(&mut self) {
        if !self.drive.driving {
            let style = if self.dark { &self.night } else { &self.day };
            let overlay = self.browse.overlay(&self.camera, self.dark, &style.labels);
            self.overlay = Some(overlay);
        }
    }

    /// Takes this frame's trip `frame` (`None`: no trip) and moves the
    /// follow camera by `dt_s`. Returns whether another frame is needed for
    /// the trip: the puck moves or settles, or the follow camera has not
    /// reached its pose.
    fn drive_step(&mut self, frame: Option<DriveFrame>, now_nanos: i64, dt_s: f64) -> bool {
        let Some(frame) = frame else {
            if self.drive.driving {
                // The trip ended: back to browsing, north up and flat.
                self.drive = DriveMode::default();
                self.detail = Detail::Browsing;
                let to = CameraPose {
                    bearing_deg: 0.0,
                    pitch_deg: 0.0,
                    ..self.camera.pose()
                };
                self.ease_to(to);
            }
            return false;
        };
        self.browse.hide();
        // The only camera move of a trip; the others are dropped.
        let recenter = matches!(self.next_move.take(), Some(CameraMove::Recenter));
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
        self.set_camera_size(width, height);
        self.renew_overlay();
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
        self.renew_overlay();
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
    /// or browsing overlay changed this frame.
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

    /// The app drops the tap that stops a fling, but not one during a zoom:
    /// two double taps in a row zoom twice.
    #[test]
    fn is_flinging_only_while_a_fling_runs() {
        let m = sized_map();
        assert!(!m.is_flinging());
        m.fling(2000.0, 0.0);
        m.render_frame(0);
        assert!(m.is_flinging());
        m.stop_motion();
        m.render_frame(8_333_333);
        assert!(!m.is_flinging(), "stopped");

        m.fling(2000.0, 0.0);
        let mut nanos = 16_666_667;
        while m.render_frame(nanos) {
            nanos += 8_333_333;
            assert!(nanos < 10_000_000_000, "never ends");
        }
        assert!(!m.is_flinging(), "ran out");

        m.animate_zoom_by(2.0, 10.0, 10.0);
        assert!(m.render_frame(nanos), "zooms");
        assert!(!m.is_flinging());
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
        use crate::nav::{GpsFix, Navigator, TripStatus};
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
        fn recenter_without_a_position_does_nothing() {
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

        /// As [`still_car_stops_frames`], from the zoom of a real stop: at
        /// 50 km/h until 40 m before a turn, then still, with a fix every
        /// second.
        #[test]
        fn car_stopping_before_a_turn_stops_frames() {
            let mut d = Drive::start();
            d.n.on_fix(d.fix(5.0, 14.0));
            let turn_m = d.n.snapshot().expect("a trip").distance_to_turn_m + 5.0;
            let stop = turn_m - 40.0;
            assert!(stop > 20.0, "the turn is {turn_m} m away");
            for i in 1..=10 {
                d.n.on_fix(d.fix(5.0 + (stop - 5.0) * f64::from(i) / 10.0, 14.0));
                d.run(1.0);
            }
            let driving = d.m.camera_zoom();
            let still = d.fix(stop, 0.0);
            for second in 0..20 {
                d.n.on_fix(still);
                let frames = (0..62).filter(|_| d.frame()).count();
                // The zoom has a time constant of 1 s.
                assert!(second < 8 || frames <= 2, "{frames} frames at {second} s");
            }
            let zoomed = d.m.camera_zoom() - driving;
            assert!(zoomed > 0.3, "zoomed in by {zoomed}");
        }

        #[test]
        fn overlay_of_the_trip_goes_to_the_renderer() {
            let mut d = Drive::start();
            d.n.on_fix(d.fix(20.0, 10.0));
            d.run(1.0);
            // What the next draw hands over.
            let o = d.m.lock().overlay.take().expect("the trip's");
            assert!(o.puck.is_some() && !o.lines.is_empty());
            assert_eq!(o.pin, d.shape.last().map(|&p| project(p)));
            // Each frame hands over a new one.
            d.frame();
            assert!(d.m.lock().overlay.is_some());
        }

        #[test]
        fn second_trip_follows_again() {
            let mut d = Drive::start();
            d.n.on_fix(d.fix(20.0, 10.0));
            d.run(1.0);
            d.m.pan(30.0, 0.0, 200.0, 150.0);
            d.frame();
            assert!(!d.m.is_following());
            d.n.end_trip();
            d.run(1.0);

            let route = bounded({
                let n = d.n.clone();
                move || n.plan_fastest(Some(STATION), JAUDE)
            })
            .expect("a route back");
            d.n.start_trip(route.clone(), false).expect("starts");
            d.shape = route.route.shape.clone();
            let s = d.n.snapshot().expect("a trip");
            assert_eq!(s.status, TripStatus::WaitingForFix, "the old fix is gone");
            assert_eq!(s.generation, 0);
            d.n.on_fix(d.fix(20.0, 10.0));
            d.run(2.0);
            assert!(d.m.is_following(), "the pan was the first trip's");
            assert!((d.m.camera_pitch() - FOLLOW_PITCH_DEG).abs() < 0.5);
            let o = d.m.lock().overlay.take().expect("the second trip's");
            assert_eq!(o.pin, d.shape.last().map(|&p| project(p)));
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

    /// The map without a trip: position, pins, routes, camera moves, taps.
    mod browse_mode {
        use super::*;
        use crate::nav::tests::{JAUDE, NORTH_OF_JAUDE, STATION, bounded, fix_at, nav};
        use crate::plan::PlanState;
        use crate::search::PlaceIcon;
        use brumie_core::geo::{LonLat, WorldPoint, project};
        use brumie_core::style::{NAV_VIOLET, NAV_VIOLET_NIGHT};

        const FRAME_NS: i64 = 16_000_000;
        const FREE: ScreenRect = ScreenRect {
            left: 100.0,
            top: 20.0,
            right: 400.0,
            bottom: 180.0,
        };
        const FREE_CENTER: [f32; 2] = [250.0, 100.0];

        fn world(p: GeoPoint) -> WorldPoint {
            project(LonLat {
                lon: p.lon,
                lat: p.lat,
            })
        }

        /// `m` meters north of Jaude.
        fn north(m: f64) -> GeoPoint {
            GeoPoint {
                lat: JAUDE.lat + m / 111_195.0,
                ..JAUDE
            }
        }

        fn on_screen(m: &MapView, p: GeoPoint) -> [f32; 2] {
            camera(m).world_to_screen(world(p)).expect("on screen")
        }

        fn assert_at(at: [f32; 2], want: [f32; 2], within: f32) {
            assert!(
                (at[0] - want[0]).abs() <= within && (at[1] - want[1]).abs() <= within,
                "off by {} and {} px",
                at[0] - want[0],
                at[1] - want[1]
            );
        }

        /// A sized map over Jaude at `zoom`, after its first frame.
        fn map_at(zoom: f64) -> Arc<MapView> {
            let m = sized_map();
            {
                let mut inner = m.lock();
                inner.camera.center = world(JAUDE);
                inner.camera.zoom = zoom;
            }
            m.step_for_test(0);
            m
        }

        /// The overlay made since the last call.
        fn made(m: &MapView) -> Option<MapOverlay> {
            m.lock().overlay.take()
        }

        /// Frames from `t` on for `seconds`; the time after them.
        fn run(m: &MapView, t: i64, seconds: f64) -> i64 {
            let n = (seconds * 1e9 / FRAME_NS as f64).ceil() as i64;
            for i in 0..n {
                m.step_for_test(t + i * FRAME_NS);
            }
            t + n * FRAME_NS
        }

        fn pin(place: GeoPoint, icon: PlaceIcon) -> MapPin {
            MapPin { place, icon }
        }

        /// A plan from Jaude to the station with all its cards.
        fn full_plan(n: &Arc<Navigator>) -> (Arc<RoutePlan>, PlanState) {
            let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
            let state = bounded({
                let plan = plan.clone();
                move || {
                    let mut seen = 0;
                    loop {
                        let state = plan.wait_change(seen).expect("routes");
                        if state.done {
                            return state;
                        }
                        seen = state.version;
                    }
                }
            });
            (plan, state)
        }

        #[test]
        fn setters_never_wait_for_a_frame() {
            let m = map_at(16.0);
            let n = nav();
            let (plan, _) = full_plan(&n);
            let held = m.lock();
            let (done, finished) = std::sync::mpsc::channel();
            let ui = {
                let (m, n) = (m.clone(), n.clone());
                std::thread::spawn(move || {
                    m.set_navigator(Some(n));
                    m.show_point(Some(JAUDE));
                    m.show_pins(vec![pin(JAUDE, PlaceIcon::Fuel)]);
                    m.show_plan(Some(plan), 0, vec!["1 min".into()]);
                    m.show_plan(None, 0, Vec::new());
                    m.go_to(JAUDE, FREE);
                    m.fit(vec![JAUDE, STATION], FREE);
                    m.fit_plan(FREE);
                    m.recenter();
                    done.send((m.center(), m.point_at(200.0, 150.0))).unwrap();
                })
            };
            let (center, at) = finished
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("a browsing method waited for the render lock");
            drop(held);
            ui.join().unwrap();
            for p in [center, at.expect("ground")] {
                assert!((p.lon - JAUDE.lon).abs() < 1e-6 && (p.lat - JAUDE.lat).abs() < 1e-6);
            }
            n.close();
        }

        #[test]
        fn go_to_centers_the_point_in_the_free_part() {
            let m = map_at(14.0);
            m.go_to(NORTH_OF_JAUDE, FREE);
            assert!(m.step_for_test(0), "it eases");
            assert!(m.camera_zoom() < 16.0);
            let t = run(&m, FRAME_NS, 1.0);
            assert_at(on_screen(&m, NORTH_OF_JAUDE), FREE_CENTER, 2.0);
            assert_eq!(m.camera_zoom(), 16.0);
            assert!(!m.step_for_test(t), "arrived");
            // A closer zoom, the bearing and the pitch stay.
            m.zoom_by(4.0, 200.0, 150.0);
            m.rotate_by(-30.0, 200.0, 150.0);
            m.tilt_by(40.0);
            m.go_to(JAUDE, FREE);
            run(&m, t, 1.0);
            assert_at(on_screen(&m, JAUDE), FREE_CENTER, 2.0);
            assert!((m.camera_zoom() - 18.0).abs() < 1e-6);
            assert!((m.camera_bearing() - 30.0).abs() < 1e-6);
            assert!((m.camera_pitch() - 40.0).abs() < 1e-6);
        }

        #[test]
        fn go_to_waits_for_a_size_and_ignores_bad_points() {
            let m = map();
            let start = m.camera_zoom();
            m.go_to(JAUDE, FREE);
            assert!(!m.step_for_test(0));
            assert_eq!(m.camera_zoom(), start);
            m.lock().set_camera_size(400, 300);
            run(&m, 0, 1.0);
            assert_at(on_screen(&m, JAUDE), FREE_CENTER, 2.0);
            let before = camera(&m);
            let bad = GeoPoint {
                lon: f64::NAN,
                ..JAUDE
            };
            m.go_to(bad, FREE);
            m.fit(vec![bad], FREE);
            m.fit(Vec::new(), FREE);
            m.fit_plan(FREE);
            assert!(!m.step_for_test(2_000_000_000));
            assert_eq!(camera(&m), before);
        }

        #[test]
        fn far_go_to_jumps() {
            let m = map_at(14.0);
            let far = north(100_000.0);
            m.go_to(far, FREE);
            assert!(!m.step_for_test(0), "there: no more frames");
            assert_at(on_screen(&m, far), FREE_CENTER, 2.0);
            assert_eq!(m.camera_zoom(), 16.0);
        }

        #[test]
        fn fit_shows_every_point() {
            let m = map_at(12.0);
            m.fit(vec![STATION, NORTH_OF_JAUDE, JAUDE], FREE);
            run(&m, 0, 1.0);
            for p in [STATION, NORTH_OF_JAUDE, JAUDE] {
                let [x, y] = on_screen(&m, p);
                assert!((FREE.left..=FREE.right).contains(&x));
                assert!((FREE.top..=FREE.bottom).contains(&y));
            }
            // One point: no closer than zoom 17.
            m.fit(vec![JAUDE], FREE);
            run(&m, 2_000_000_000, 1.0);
            assert_eq!(m.camera_zoom(), 17.0);
        }

        #[test]
        fn recenter_without_a_trip_goes_to_the_position() {
            let m = map_at(13.0);
            let n = nav();
            m.set_navigator(Some(n.clone()));
            m.rotate_by(40.0, 200.0, 150.0);
            m.tilt_by(30.0);
            m.step_for_test(0);
            let before = camera(&m);
            m.recenter();
            assert!(!m.step_for_test(FRAME_NS), "no position: nothing to do");
            assert_eq!(camera(&m), before);
            n.on_fix(fix_at(NORTH_OF_JAUDE, 0.0));
            assert!(!m.step_for_test(FRAME_NS), "forgotten, not late");
            m.recenter();
            assert!(m.step_for_test(2 * FRAME_NS));
            run(&m, 3 * FRAME_NS, 1.0);
            assert_at(on_screen(&m, NORTH_OF_JAUDE), [200.0, 150.0], 1.0);
            assert_eq!(m.camera_zoom(), 15.0);
            assert_eq!((m.camera_bearing(), m.camera_pitch()), (0.0, 0.0));
            n.close();
        }

        #[test]
        fn gesture_stops_a_camera_move() {
            let gestures: [fn(&MapView); 6] = [
                |m| m.pan(5.0, 0.0, 200.0, 150.0),
                |m| m.zoom_by(1.1, 200.0, 150.0),
                |m| m.rotate_by(3.0, 200.0, 150.0),
                |m| m.tilt_by(3.0),
                |m| m.stop_motion(),
                |m| m.fling(1.0, 0.0),
            ];
            for gesture in gestures {
                // While it runs.
                let m = map_at(15.0);
                m.go_to(NORTH_OF_JAUDE, FREE);
                let t = run(&m, 0, 0.2);
                gesture(&m);
                assert!(!m.step_for_test(t), "stopped");
                let held = camera(&m);
                assert!(!m.step_for_test(t + FRAME_NS));
                assert_eq!(camera(&m), held);
                // Before it started.
                m.go_to(JAUDE, FREE);
                gesture(&m);
                assert!(!m.step_for_test(t + 2 * FRAME_NS), "never starts");
                // A move after the gesture runs.
                gesture(&m);
                m.go_to(JAUDE, FREE);
                assert!(m.step_for_test(t + 3 * FRAME_NS));
            }
        }

        #[test]
        fn a_new_move_goes_on_from_where_the_last_one_ends() {
            let m = map_at(13.0);
            m.go_to(NORTH_OF_JAUDE, FREE);
            let t = run(&m, 0, 0.1);
            m.recenter(); // no position: the first move goes on
            m.step_for_test(t);
            m.go_to(JAUDE, FREE);
            run(&m, t + FRAME_NS, 1.0);
            assert_at(on_screen(&m, JAUDE), FREE_CENTER, 2.0);
            assert_eq!(m.camera_zoom(), 16.0);
        }

        #[test]
        fn trip_hides_the_browsing_overlay_and_gives_it_back() {
            let m = map_at(15.0);
            let n = nav();
            let (plan, state) = full_plan(&n);
            m.set_navigator(Some(n.clone()));
            n.on_fix(fix_at(JAUDE, 0.0));
            m.show_point(Some(STATION));
            m.show_pins(vec![pin(JAUDE, PlaceIcon::Parking)]);
            let tags: Vec<String> = state.cards.iter().map(|_| "4 min".into()).collect();
            m.show_plan(Some(plan.clone()), 0, tags.clone());
            m.step_for_test(FRAME_NS);
            let browsing = |o: &MapOverlay| {
                assert!(o.puck.is_none() && o.position.is_some());
                assert_eq!(o.pin, Some(world(STATION)));
                assert_eq!(o.pins.len(), 1);
                assert!(!o.lines.is_empty());
                assert_eq!(o.tags.len(), tags.len());
            };
            browsing(&made(&m).expect("shown"));
            assert_eq!(
                m.hit_test(200.0, 150.0),
                Some(MapHit::Pin { index: 0 }),
                "the pin at the center"
            );

            n.start_trip(plan.route(0).expect("a route"), false)
                .expect("starts");
            n.on_fix(fix_at(JAUDE, 0.0));
            m.go_to(STATION, FREE);
            let t = run(&m, 2 * FRAME_NS, 0.5);
            let trip = made(&m).expect("the trip's");
            assert!(trip.puck.is_some() && trip.position.is_none());
            assert!(trip.pins.is_empty() && trip.tags.is_empty());
            assert!(m.is_following(), "go_to does nothing during a trip");
            assert_eq!(m.hit_test(200.0, 150.0), None);

            n.end_trip();
            m.step_for_test(t);
            browsing(&made(&m).expect("back"));
            n.close();
        }

        /// Also when nothing but the trip changed: its overlay must go.
        #[test]
        fn trip_end_brings_an_unchanged_overlay_back() {
            let m = map_at(15.0);
            let n = nav();
            let (plan, _) = full_plan(&n);
            m.set_navigator(Some(n.clone()));
            n.on_fix(fix_at(JAUDE, 0.0));
            m.step_for_test(FRAME_NS);
            n.start_trip(plan.route(0).expect("a route"), false)
                .expect("starts");
            let t = run(&m, 2 * FRAME_NS, 0.1);
            assert!(!made(&m).expect("the trip's").lines.is_empty());
            n.end_trip();
            m.step_for_test(t);
            let o = made(&m).expect("the browsing one");
            assert!(o.lines.is_empty() && o.position.is_some());
            n.close();
        }

        /// A camera move asked for as the trip ends.
        #[test]
        fn go_to_right_after_a_trip_is_flat() {
            let m = map_at(15.0);
            let n = nav();
            let (plan, _) = full_plan(&n);
            m.set_navigator(Some(n.clone()));
            n.start_trip(plan.route(0).expect("a route"), false)
                .expect("starts");
            n.on_fix(fix_at(JAUDE, 0.0));
            let t = run(&m, FRAME_NS, 1.0);
            assert!(m.camera_pitch() > 30.0);
            n.end_trip();
            m.go_to(JAUDE, FREE);
            run(&m, t, 1.0);
            assert_at(on_screen(&m, JAUDE), FREE_CENTER, 2.0);
            assert_eq!((m.camera_bearing(), m.camera_pitch()), (0.0, 0.0));
            n.close();
        }

        #[test]
        fn still_position_draws_no_frame() {
            let m = map_at(16.0);
            let n = nav();
            m.set_navigator(Some(n.clone()));
            assert!(made(&m).is_some(), "the first frame's");
            let mut t = 0;
            let mut frame = || {
                t += FRAME_NS;
                assert!(!m.step_for_test(t), "no frame after this one");
                made(&m)
            };
            assert!(frame().is_none(), "nothing to show");
            let mut fix = fix_at(JAUDE, 0.0);
            n.on_fix(fix);
            let dot = frame().expect("a dot").position.expect("a dot");
            assert!(dot.fresh && dot.pos == world(JAUDE));
            n.on_fix(fix);
            assert!(frame().is_none(), "the same fix");
            // About 0.6 logical px, then 0.6 more: small steps add up.
            n.on_fix(fix_at(north(1.0), 0.0));
            assert!(frame().is_none(), "under 1 px");
            n.on_fix(fix_at(north(2.0), 0.0));
            assert!(frame().is_some(), "over 1 px from the dot drawn");
            n.on_fix(fix_at(north(20.0), 0.0));
            assert!(frame().is_some(), "20 m further");
            // The accuracy disc: at its smallest up to about 42 m.
            fix = fix_at(north(20.0), 0.0);
            fix.accuracy_m = Some(12.0);
            n.on_fix(fix);
            assert!(frame().is_none(), "the same disc");
            fix.accuracy_m = Some(100.0);
            n.on_fix(fix);
            assert!(frame().is_some(), "a wider disc");
            n.advance_clock_ms(31_000);
            let old = frame().expect("an old fix is grey").position.unwrap();
            assert!(!old.fresh);
            assert!(frame().is_none());
            n.close();
            assert!(frame().expect("gone").position.is_none());
        }

        #[test]
        fn same_content_draws_no_frame() {
            let m = map_at(16.0);
            made(&m);
            let show = |m: &MapView, icon| {
                m.show_point(Some(JAUDE));
                m.show_pins(vec![pin(STATION, icon)]);
                m.show_plan(None, 0, Vec::new());
                m.step_for_test(0);
                made(m)
            };
            let o = show(&m, PlaceIcon::Pharmacy).expect("new");
            assert_eq!(o.nav_color, NAV_VIOLET);
            assert_eq!(o.pins[0].color.0, [0x2E, 0x8B, 0x57, 0xFF]);
            assert!(show(&m, PlaceIcon::Pharmacy).is_none(), "the same");
            let o = show(&m, PlaceIcon::Other).expect("another icon");
            assert_eq!(o.pins[0].color.0, [0x7D, 0x85, 0x90, 0xFF]);
            m.set_dark(true);
            m.step_for_test(0);
            assert_eq!(made(&m).expect("night").nav_color, NAV_VIOLET_NIGHT);
            m.show_point(None);
            m.show_pins(Vec::new());
            m.step_for_test(0);
            let o = made(&m).expect("cleared");
            assert!(o.pin.is_none() && o.pins.is_empty());
            m.step_for_test(0);
            assert!(made(&m).is_none());
        }

        /// `PlaceIcon` indexes the palette, which has the order of core's
        /// `PoiClass`.
        #[test]
        fn pins_have_the_color_of_their_category() {
            let colors = [
                (PlaceIcon::Pharmacy, [0x2E, 0x8B, 0x57]),
                (PlaceIcon::Grocery, [0x7A, 0x6A, 0x9E]),
                (PlaceIcon::Bakery, [0x9A, 0x7B, 0x4F]),
                (PlaceIcon::Restaurant, [0x9A, 0x7B, 0x4F]),
                (PlaceIcon::Fuel, [0x5B, 0x64, 0x72]),
                (PlaceIcon::Parking, [0x3D, 0x63, 0xC9]),
                (PlaceIcon::Other, [0x7D, 0x85, 0x90]),
            ];
            let m = map_at(16.0);
            m.show_pins(colors.iter().map(|&(icon, _)| pin(JAUDE, icon)).collect());
            m.step_for_test(0);
            let pins = made(&m).expect("pins").pins;
            assert_eq!(pins.len(), colors.len());
            for (pin, (icon, [r, g, b])) in pins.iter().zip(colors) {
                assert_eq!(pin.color.0, [r, g, b, 0xFF], "{icon:?}");
            }
        }

        /// Tags come back one by one while the camera eases in, where there
        /// is room by then. Once there, as where a map already there has them.
        #[test]
        fn tags_settle_when_the_camera_has_come_to_the_routes() {
            let free = ScreenRect {
                left: 0.0,
                top: 400.0,
                right: 1080.0,
                bottom: 1500.0,
            };
            let n = nav();
            // Another plan each time: the tags of one stay where they were.
            let settled = |zoom: f64, step: bool| {
                let (plan, state) = full_plan(&n);
                let m = map_at(zoom);
                m.lock().set_camera_size(1080, 2340);
                if step {
                    m.step_for_test(0);
                    m.show_plan(Some(plan.clone()), 0, Vec::new());
                    m.fit_plan(free);
                    run(&m, 0, 1.0);
                }
                let tags = vec!["12 min".into(); state.cards.len()];
                m.show_plan(Some(plan), 0, tags);
                m.step_for_test(2_000_000_000);
                m.fit_plan(free);
                run(&m, 3_000_000_000, 1.0);
                assert!(!m.lock().fitting);
                let tags = made(&m).expect("an overlay").tags;
                tags.iter().map(|t| t.pos).collect::<Vec<_>>()
            };
            let there = settled(14.0, true);
            assert!(there.len() > 1, "nothing to keep apart");
            for zoom in [8.0, 9.5, 11.0] {
                assert_eq!(settled(zoom, false), there, "from zoom {zoom}");
            }
            n.close();
        }

        #[test]
        fn tags_settle_at_the_routes_but_not_after_a_gesture() {
            let n = nav();
            let (plan, _) = full_plan(&n);
            let m = map_at(11.0);
            m.show_plan(Some(plan), 0, Vec::new());
            m.fit_plan(FREE);
            m.step_for_test(0);
            assert!(m.lock().fitting);
            // Arrived: the overlay is made once more, for tags to settle.
            let t = run(&m, FRAME_NS, 1.0);
            made(&m).expect("moved");
            m.fit_plan(FREE);
            let t = run(&m, t, 1.0);
            assert!(made(&m).is_some(), "the camera stood still");
            m.recenter();
            run(&m, t, 1.0);
            assert!(made(&m).is_none(), "no way to the routes");

            m.fit_plan(FREE);
            m.step_for_test(t);
            assert!(m.lock().fitting);
            m.pan(5.0, 0.0, 200.0, 150.0);
            m.step_for_test(t + FRAME_NS);
            assert!(!m.lock().fitting, "nothing settles");
            n.close();
        }

        #[test]
        fn plan_shows_its_cards_as_they_come() {
            use brumie_host::{Gate, WorkerOptions};
            let gate = Gate::closed();
            let options = WorkerOptions {
                urgent_gate: Some(gate.clone()),
                ..WorkerOptions::default()
            };
            let n = Navigator::with_options(PackHandle::test_fixture(), options);
            let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
            let m = map_at(14.0);
            m.show_plan(Some(plan.clone()), 0, Vec::new());
            m.fit_plan(FREE);
            m.step_for_test(0);
            assert!(made(&m).expect("a new plan").lines.is_empty());
            gate.open();
            let cards = bounded({
                let plan = plan.clone();
                move || {
                    let mut state = plan.wait_change(0).expect("routes");
                    while !state.done {
                        state = plan.wait_change(state.version).expect("routes");
                    }
                    state.cards.len()
                }
            });
            m.step_for_test(0);
            let o = made(&m).expect("the cards");
            assert!(o.lines.len() >= cards && o.tags.is_empty());
            m.step_for_test(0);
            assert!(made(&m).is_none(), "no new card, still camera");
            // The same plan with tags, then another card on top.
            let tags: Vec<String> = (0..cards).map(|i| format!("{i} min")).collect();
            for selected in [0, cards as u32 - 1] {
                m.show_plan(Some(plan.clone()), selected, tags.clone());
                m.step_for_test(0);
                let o = made(&m);
                if let Some(o) = o {
                    assert_eq!(o.tags.last().unwrap().text, format!("{selected} min"));
                } else {
                    assert_eq!(cards, 1, "another card is a change");
                }
            }
            // A moved camera cuts the lines anew.
            m.fit_plan(FREE);
            run(&m, 0, 1.0);
            assert!(made(&m).is_some());
            for p in [JAUDE, STATION] {
                let [x, y] = on_screen(&m, p);
                assert!((FREE.left..=FREE.right).contains(&x));
                assert!((FREE.top..=FREE.bottom).contains(&y));
            }
            m.show_plan(None, 0, Vec::new());
            m.step_for_test(2_000_000_000);
            assert!(made(&m).expect("cleared").lines.is_empty());
            n.close();
        }

        /// The map may hold a plan's last handle: dropping it, queued or
        /// shown, cancels the search and holds none of the map's locks.
        #[test]
        fn dropping_the_last_handle_of_a_plan_is_safe() {
            let m = map_at(14.0);
            let n = nav();
            let m2 = m.clone();
            bounded(move || {
                for shown in [false, true] {
                    let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
                    let weak = Arc::downgrade(&plan);
                    m2.show_plan(Some(plan), 0, Vec::new());
                    if shown {
                        m2.step_for_test(0);
                    }
                    m2.show_plan(None, 0, Vec::new());
                    m2.step_for_test(0);
                    assert!(weak.upgrade().is_none(), "nobody holds it");
                }
                n.close();
            });
            assert!(m.hit_test(0.0, 0.0).is_none());
        }

        #[test]
        fn a_new_renderer_gets_the_overlay_again() {
            let m = map_at(16.0);
            m.show_point(Some(JAUDE));
            m.step_for_test(0);
            made(&m);
            m.lock().renew_overlay();
            assert_eq!(made(&m).expect("again").pin, Some(world(JAUDE)));
        }

        #[test]
        fn hit_test_finds_the_top_pin() {
            let m = map_at(16.0);
            let east = |px: f64| GeoPoint {
                lon: JAUDE.lon + px / 2.75 / (256.0 * 65_536.0) * 360.0,
                ..JAUDE
            };
            m.show_pins(vec![
                pin(east(5.0), PlaceIcon::Fuel),
                pin(JAUDE, PlaceIcon::Fuel),
                pin(east(120.0), PlaceIcon::Parking),
            ]);
            assert_eq!(m.hit_test(200.0, 150.0), None, "not drawn yet");
            m.step_for_test(0);
            let hit = |x, y| m.hit_test(x, y);
            let index = |index| Some(MapHit::Pin { index });
            assert_eq!(hit(200.0, 150.0), index(0));
            // The head, 21 px x 0.75 above the tip.
            assert_eq!(hit(200.0, 107.0), index(0));
            assert_eq!(hit(320.0, 107.0), index(2));
            // Only the second is within 8 logical px (22 px) of its edge.
            assert_eq!(hit(150.0, 130.0), index(1));
            assert_eq!(hit(145.0, 130.0), None);
            assert_eq!(hit(200.0, 180.0), None, "below the tip");
            assert_eq!(hit(f32::NAN, 150.0), None);
        }

        #[test]
        fn only_the_first_pins_are_shown() {
            let m = map_at(16.0);
            m.show_pins(vec![pin(JAUDE, PlaceIcon::Fuel); MAX_PINS + 1]);
            m.step_for_test(0);
            assert_eq!(made(&m).expect("pins").pins.len(), MAX_PINS);
        }

        #[test]
        fn point_above_the_horizon_is_none() {
            let m = sized_map();
            assert_eq!(m.point_at(200.0, 150.0), None, "no frame yet");
            m.tilt_by(60.0);
            m.step_for_test(0);
            // The camera keeps the horizon off the screen: its top edge
            // still shows ground, half a screen higher is sky.
            assert!(m.point_at(200.0, 0.0).is_some());
            assert_eq!(m.point_at(200.0, -150.0), None);
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(m.point_at(bad, 200.0), None);
                assert_eq!(m.point_at(200.0, bad), None);
            }
            m.tilt_by(-60.0);
            m.step_for_test(FRAME_NS);
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(m.point_at(bad, 200.0), None);
                assert_eq!(m.point_at(200.0, bad), None);
            }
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
