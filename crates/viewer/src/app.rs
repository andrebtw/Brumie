// SPDX-License-Identifier: GPL-3.0-or-later
//! The window: GPU setup, input handling and the frame loop.
//!
//! Nothing here prints or logs map positions (project rule 1).

use crate::overlay::{Overlay, attribution_text, status_line};
use crate::pack_source::LoadedPack;
use brumie_core::style::Style;
use brumie_core::view::Camera;
use brumie_render_wgpu::MapRenderer;
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::Key;
use winit::window::{Window, WindowId};

/// Zoom levels per mouse wheel line.
const ZOOM_PER_LINE: f64 = 0.5;
/// Pixels of touchpad scroll per zoom level.
const PIXELS_PER_ZOOM: f64 = 200.0;

/// Picks an adapter: hardware first, then the software fallback.
fn pick_adapter(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
) -> Result<wgpu::Adapter, String> {
    for fallback in [false, true] {
        let found = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: fallback,
            compatible_surface: Some(surface),
            apply_limit_buckets: false,
        }));
        if let Ok(adapter) = found {
            let info = adapter.get_info();
            eprintln!(
                "GPU adapter: {} ({:?}, software: {})",
                info.name,
                info.backend,
                fallback || info.device_type == wgpu::DeviceType::Cpu
            );
            return Ok(adapter);
        }
    }
    Err("no usable GPU adapter (hardware or software) found".to_string())
}

struct Gfx {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    map: MapRenderer,
    overlay: Overlay,
}

pub struct App {
    pack: LoadedPack,
    status: String,
    attribution: String,
    camera: Camera,
    day: Style,
    night: Style,
    is_night: bool,
    cursor: Option<PhysicalPosition<f64>>,
    dragging: bool,
    gfx: Option<Gfx>,
    error: Option<String>,
}

impl App {
    pub fn new(pack: LoadedPack) -> Self {
        let (center, zoom) = pack.start_view();
        Self {
            status: status_line(pack.is_official(), pack.manifest()),
            attribution: attribution_text(pack.manifest()),
            camera: Camera {
                center,
                zoom,
                width: 1,
                height: 1,
            },
            pack,
            day: Style::day(),
            night: Style::night(),
            is_night: false,
            cursor: None,
            dragging: false,
            gfx: None,
            error: None,
        }
    }

    /// Opens the window and runs until it closes. `Err` is a startup failure.
    pub fn run(mut self) -> Result<(), String> {
        let event_loop = EventLoop::new().map_err(|e| format!("cannot start event loop: {e}"))?;
        event_loop
            .run_app(&mut self)
            .map_err(|e| format!("event loop failed: {e}"))?;
        self.error.map_or(Ok(()), Err)
    }

    fn init_gfx(&self, event_loop: &ActiveEventLoop) -> Result<Gfx, String> {
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title("Brumie viewer")
                        .with_inner_size(winit::dpi::LogicalSize::new(1024.0, 720.0)),
                )
                .map_err(|e| format!("cannot create window: {e}"))?,
        );
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| format!("cannot create surface: {e}"))?;
        let adapter = pick_adapter(&instance, &surface)?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("brumie viewer"),
            ..Default::default()
        }))
        .map_err(|e| format!("cannot open GPU device: {e}"))?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("surface is not supported by the adapter")?;
        // Prefer a non-sRGB surface so map colors are written as authored.
        let caps = surface.get_capabilities(&adapter);
        if let Some(f) = caps.formats.iter().copied().find(|f| !f.has_srgb_suffix()) {
            config.format = f;
        }
        surface.configure(&device, &config);
        let map = MapRenderer::new(&device, config.format);
        let overlay = Overlay::new(&device, config.format);
        Ok(Gfx {
            window,
            surface,
            config,
            device,
            queue,
            map,
            overlay,
        })
    }

    fn redraw(&mut self) {
        let Some(g) = self.gfx.as_mut() else { return };
        let size = g.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        if (size.width, size.height) != (g.config.width, g.config.height) {
            g.config.width = size.width;
            g.config.height = size.height;
            g.surface.configure(&g.device, &g.config);
        }
        let frame = match g.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                g.surface.configure(&g.device, &g.config);
                f
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                g.surface.configure(&g.device, &g.config);
                g.window.request_redraw();
                return;
            }
            _ => return,
        };
        self.camera.width = size.width;
        self.camera.height = size.height;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let style = if self.is_night {
            &self.night
        } else {
            &self.day
        };
        g.map
            .render(&g.device, &g.queue, &view, &self.camera, style, &self.pack);
        g.overlay.draw(
            &g.device,
            &g.queue,
            &view,
            (size.width, size.height),
            g.window.scale_factor() as f32,
            self.is_night,
            &self.status,
            &self.attribution,
        );
        g.window.pre_present_notify();
        g.queue.present(frame);
    }

    fn request_redraw(&self) {
        if let Some(g) = &self.gfx {
            g.window.request_redraw();
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        match self.init_gfx(event_loop) {
            Ok(g) => {
                g.window.request_redraw();
                self.gfx = Some(g);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.request_redraw();
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                self.dragging = state == ElementState::Pressed;
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                self.dragging = false;
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.dragging
                    && let Some(prev) = self.cursor
                {
                    self.camera
                        .pan_pixels((position.x - prev.x) as f32, (position.y - prev.y) as f32);
                    self.request_redraw();
                }
                self.cursor = Some(position);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let levels = match delta {
                    MouseScrollDelta::LineDelta(_, y) => f64::from(y) * ZOOM_PER_LINE,
                    MouseScrollDelta::PixelDelta(p) => p.y / PIXELS_PER_ZOOM,
                };
                let at = self.cursor.map_or(
                    [
                        self.camera.width as f32 / 2.0,
                        self.camera.height as f32 / 2.0,
                    ],
                    |c| [c.x as f32, c.y as f32],
                );
                self.camera.zoom_at(levels.exp2(), at);
                self.request_redraw();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                if let Key::Character(c) = &event.logical_key
                    && c.eq_ignore_ascii_case("n")
                {
                    self.is_night = !self.is_night;
                    self.request_redraw();
                }
            }
            _ => {}
        }
    }
}
