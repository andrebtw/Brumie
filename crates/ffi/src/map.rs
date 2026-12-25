// SPDX-License-Identifier: GPL-3.0-or-later
//! The map view: camera, motion and the wgpu surface the map is drawn on.
//!
//! Threading: every method may be called from any thread (UniFFI), so the
//! state sits behind one mutex. The app calls the GPU methods
//! (`attach_surface`, `resize`, `detach_surface`, `render_frame`) from its
//! render thread only, so all wgpu work happens there.
//!
//! The device is created on the first attach and kept; the surface is
//! recreated on every attach and dropped on detach, before the native window
//! it draws into is released.
//!
//! Nothing here logs, and no error carries a string: the camera center never
//! leaves this module.

use crate::pack::PackHandle;
use brumie_core::style::Style;
use brumie_core::view::{Camera, Motion};
use brumie_render_wgpu::MapRenderer;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

/// Uncached tiles prepared per frame; the rest wait for the next frames.
/// Preparing a tile (decode, tessellate, upload) is the costly part of a
/// frame, so this bounds the frame time while new tiles come in.
pub const MAX_NEW_TILES_PER_FRAME: usize = 2;

/// Consecutive frames that may fail to get a surface texture (outdated or
/// lost surface) and still ask for another frame. Past this the view waits
/// for the next request (a resize or a new surface) instead of spinning.
const MAX_ACQUIRE_RETRIES: u32 = 3;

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
}

struct Inner {
    camera: Camera,
    motion: Motion,
    dark: bool,
    day: Style,
    night: Style,
    /// Time of the previous frame while something animates; `None` after
    /// creation, after an attach and after an idle frame, so the next frame
    /// steps the motion by 0 instead of by the idle gap.
    previous_frame_nanos: Option<i64>,
    frames_rendered: u64,
    failed_acquires: u32,
    // Field order is drop order: the surface goes before the device.
    surface: Option<AttachedSurface>,
    gpu: Option<Gpu>,
    instance: Option<wgpu::Instance>,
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
    Frame { pending: usize },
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
        };
        Arc::new(MapView {
            pack,
            inner: Mutex::new(Inner {
                camera,
                motion: Motion::idle(),
                dark,
                day: Style::day(),
                night: Style::night(),
                previous_frame_nanos: None,
                frames_rendered: 0,
                failed_acquires: 0,
                surface: None,
                gpu: None,
                instance: None,
            }),
        })
    }

    /// Draws into the native window `window_id` (from
    /// `NativeWindows.acquire`) from now on. The window is taken out of the
    /// registry whatever happens: on error it is released at once.
    pub fn attach_surface(&self, window_id: u64, width: u32, height: u32) -> Result<(), MapError> {
        let window = take_window(window_id).ok_or(MapError::NoWindow)?;
        self.lock().attach(window, width, height)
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
    }

    /// Drops the wgpu surface, then releases its native window. The camera,
    /// device and tile cache are kept for the next attach.
    pub fn detach_surface(&self) {
        let mut inner = self.lock();
        // Drops the surface first, then the window (field order).
        inner.surface = None;
        inner.previous_frame_nanos = None;
    }

    pub fn set_dark(&self, dark: bool) {
        self.lock().dark = dark;
    }

    /// Steps the motion to `frame_time_nanos` (Choreographer frame time) and
    /// draws a frame if a surface is attached. Returns true while another
    /// frame is needed: a motion is running or tiles are still pending.
    /// Without a surface nothing is drawn and no tile can be pending.
    pub fn render_frame(&self, frame_time_nanos: i64) -> bool {
        let mut guard = self.lock();
        let inner = &mut *guard;
        let dt = inner.previous_frame_nanos.map_or(0.0, |previous| {
            frame_time_nanos.saturating_sub(previous) as f64 / 1e9
        });
        // `Motion::step` clamps dt (negative counts as 0, long gaps are cut).
        inner.motion.step(&mut inner.camera, dt);
        let more = match inner.draw(self.pack.loaded()) {
            Drawn::Frame { pending } => {
                inner.failed_acquires = 0;
                pending > 0
            }
            Drawn::Retry => {
                inner.failed_acquires += 1;
                inner.failed_acquires <= MAX_ACQUIRE_RETRIES
            }
            Drawn::Nothing => false,
        } || inner.motion.is_active();
        inner.previous_frame_nanos = more.then_some(frame_time_nanos);
        more
    }

    /// The camera zoom, for tests. The center is never exposed.
    pub fn camera_zoom(&self) -> f64 {
        self.lock().camera.zoom
    }

    /// Frames drawn to a surface since creation.
    pub fn frames_rendered(&self) -> u64 {
        self.lock().frames_rendered
    }
}

impl Inner {
    fn attach(&mut self, window: PlatformWindow, width: u32, height: u32) -> Result<(), MapError> {
        // At most one surface: drop the old one (and its window) first.
        self.surface = None;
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
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    label: Some("brumie map"),
                    ..Default::default()
                }))
                .map_err(|_| MapError::NoAdapter)?;
            self.gpu = Some(Gpu {
                adapter,
                device,
                queue,
                renderer: None,
            });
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
            gpu.renderer = Some(MapRenderer::new(&gpu.device, config.format));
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

    /// Draws one frame into the attached surface, if any.
    fn draw(&mut self, source: &brumie_host::LoadedPack) -> Drawn {
        let (Some(s), Some(gpu)) = (self.surface.as_mut(), self.gpu.as_mut()) else {
            return Drawn::Nothing;
        };
        if s.reconfigure {
            s.configure(&gpu.device);
        }
        if !s.configured {
            return Drawn::Nothing;
        }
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
        let Some(renderer) = gpu.renderer.as_mut() else {
            return Drawn::Nothing;
        };
        // Draw for the texture actually acquired, as the viewer does.
        self.camera.width = frame.texture.width();
        self.camera.height = frame.texture.height();
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let style = if self.dark { &self.night } else { &self.day };
        let outcome = renderer.render(
            &gpu.device,
            &gpu.queue,
            &view,
            &self.camera,
            style,
            source,
            MAX_NEW_TILES_PER_FRAME,
        );
        gpu.queue.present(frame);
        self.frames_rendered += 1;
        Drawn::Frame {
            pending: outcome.pending_tiles,
        }
    }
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

#[cfg(all(test, feature = "dev-key"))]
mod tests {
    use super::*;
    use crate::pack::open_pack;
    use std::path::Path;

    fn map() -> Arc<MapView> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/clermont.brumiepack");
        let pack = open_pack(path.to_str().unwrap().to_string()).expect("fixture opens");
        MapView::new(pack, 2.75, false)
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
}
