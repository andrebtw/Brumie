// SPDX-License-Identifier: GPL-3.0-or-later
//! The window: GPU setup, input handling and the frame loop.
//!
//! Nothing here prints or logs map positions (project rule 1).

use crate::overlay::{Overlay, attribution_text, status_line};
use crate::routing_ui::{ChoicesRequest, RouteUi, UiKey};
use crate::search_ui::{SearchKey, SearchOutcome, SearchUi};
use brumie_core::geo::{project, unproject};
use brumie_core::style::Style;
use brumie_core::view::Camera;
use brumie_host::{Job, JobResult, LoadedPack, RoutingWorkers};
use brumie_render_wgpu::MapRenderer;
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

/// Zoom levels per mouse wheel line.
const ZOOM_PER_LINE: f64 = 0.5;
/// Pixels of touchpad scroll per zoom level.
const PIXELS_PER_ZOOM: f64 = 200.0;

/// What wakes the event loop besides the window.
#[derive(Debug)]
pub enum UserEvent {
    /// A routing worker has a result to collect.
    Routing,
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
    pack: Arc<LoadedPack>,
    workers: RoutingWorkers,
    status: String,
    attribution: String,
    camera: Camera,
    day: Style,
    night: Style,
    is_night: bool,
    cursor: Option<PhysicalPosition<f64>>,
    dragging: bool,
    route_ui: RouteUi,
    search: SearchUi,
    gfx: Option<Gfx>,
    error: Option<String>,
}

impl App {
    fn new(pack: Arc<LoadedPack>, workers: RoutingWorkers) -> Self {
        let (center, zoom) = pack.start_view();
        Self {
            status: status_line(pack.is_official(), pack.manifest()),
            attribution: attribution_text(pack.manifest()),
            camera: Camera {
                center,
                zoom,
                width: 1,
                height: 1,
                pixel_ratio: 1.0,
            },
            pack,
            workers,
            day: Style::day(),
            night: Style::night(),
            is_night: false,
            cursor: None,
            dragging: false,
            route_ui: RouteUi::new(),
            search: SearchUi::new(),
            gfx: None,
            error: None,
        }
    }

    /// Opens the window and runs until it closes. `Err` is a startup failure.
    pub fn run(pack: LoadedPack) -> Result<(), String> {
        let event_loop = EventLoop::<UserEvent>::with_user_event()
            .build()
            .map_err(|e| format!("cannot start event loop: {e}"))?;
        let pack = Arc::new(pack);
        // The routing threads wake the loop through the proxy. It takes no
        // lock, so dropping the workers (which joins them) cannot deadlock.
        let proxy = event_loop.create_proxy();
        let workers = RoutingWorkers::spawn(
            pack.clone(),
            Arc::new(move || {
                let _ = proxy.send_event(UserEvent::Routing);
            }),
        );
        let mut app = Self::new(pack, workers);
        event_loop
            .run_app(&mut app)
            .map_err(|e| format!("event loop failed: {e}"))?;
        app.error.map_or(Ok(()), Err)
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
        // WGPU_BACKEND and the other wgpu variables are read here.
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
                Box::new(event_loop.owned_display_handle()),
            ));
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| format!("cannot create surface: {e}"))?;
        let adapter = crate::adapter::pick(&instance, &surface)?;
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
        eprintln!(
            "surface: {}x{} px, scale factor {}",
            config.width,
            config.height,
            window.scale_factor()
        );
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
            // Sizes only, never map positions: helps check the window fits
            // the screen (the attribution sits in its bottom-right corner).
            eprintln!(
                "surface: {}x{} px, scale factor {}",
                size.width,
                size.height,
                g.window.scale_factor()
            );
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
        // Draw for the texture actually acquired, so the map fills it and
        // the overlay's bottom-right anchor is its real corner.
        let target = (frame.texture.width(), frame.texture.height());
        self.camera.width = target.0;
        self.camera.height = target.1;
        self.camera.pixel_ratio = g.window.scale_factor();
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let style = if self.is_night {
            &self.night
        } else {
            &self.day
        };
        // The viewer prepares every visible tile at once (no budget).
        g.map.render(
            &g.device,
            &g.queue,
            &view,
            &self.camera,
            style,
            &*self.pack,
            usize::MAX,
        );
        g.overlay.draw(
            &g.device,
            &g.queue,
            &view,
            target,
            g.window.scale_factor() as f32,
            self.is_night,
            &self.status,
            &self.attribution,
            &self.route_ui.cards(),
            self.search.view().as_ref(),
        );
        g.window.pre_present_notify();
        g.queue.present(frame);
    }

    /// Sends the route lines to the renderer and redraws.
    fn routes_changed(&mut self) {
        if let Some(g) = self.gfx.as_mut() {
            g.map.set_overlay_lines(self.route_ui.lines());
            g.window.request_redraw();
        }
    }

    /// Hands a choices request to the routing workers.
    fn submit(&self, req: ChoicesRequest) {
        self.workers.submit(Job::Choices {
            id: req.id,
            from: req.from,
            to: req.to,
            options: req.options,
        });
    }

    /// Collects every finished job. Choices go to the route screen; the
    /// navigation results have no drive to go to yet.
    fn drain_routing(&mut self) {
        let mut changed = false;
        while let Some(result) = self.workers.try_recv() {
            if let JobResult::Choices {
                id,
                result,
                search_ms,
            } = result
            {
                eprintln!("route choices: {search_ms} ms");
                changed |= self.route_ui.on_choices(id, result);
            }
        }
        if changed {
            self.routes_changed();
        }
    }

    fn right_click(&mut self) {
        // The click position stays in this function; it is never printed.
        let Some(c) = self.cursor else { return };
        let at = self.camera.screen_to_world([c.x as f32, c.y as f32]);
        let has_routing = self.pack.routing().is_some();
        if let Some(req) = self.route_ui.on_right_click(has_routing, at) {
            self.submit(req);
        }
        self.routes_changed();
    }

    /// Runs one key through `route_key` and acts on the result.
    fn handle_key(&mut self, named: Option<SearchKey>, text: Option<&str>) {
        // The reference for ranking is the map centre; it stays in this
        // function and is never printed.
        let reference = unproject(self.camera.center);
        match route_key(self.search.is_open(), named, text) {
            KeyAction::None => {}
            KeyAction::Open => {
                self.search.open(self.pack.search().is_some());
                self.request_redraw();
            }
            KeyAction::SearchText(t) => {
                let idx = self.pack.search();
                if self.search.on_text(idx.as_ref(), t, reference) {
                    self.request_redraw();
                }
            }
            KeyAction::Search(key) => {
                let idx = self.pack.search();
                match self.search.on_key(idx.as_ref(), key, reference) {
                    SearchOutcome::Ignored => {}
                    SearchOutcome::Changed => self.request_redraw(),
                    SearchOutcome::Picked(to) => self.pick_destination(to),
                }
            }
            KeyAction::ToggleNight => {
                self.is_night = !self.is_night;
                self.request_redraw();
            }
            KeyAction::Route(key) => {
                let has_routing = self.pack.routing().is_some();
                let (changed, req) = self.route_ui.on_key(has_routing, key);
                if let Some(req) = req {
                    self.submit(req);
                }
                if changed {
                    self.routes_changed();
                }
            }
        }
    }

    /// A search result was chosen: it is the destination, the start is the
    /// pending right-click or the map centre, and the map moves to it.
    fn pick_destination(&mut self, to: brumie_core::geo::LonLat) {
        let from = self
            .route_ui
            .pending_start()
            .unwrap_or_else(|| unproject(self.camera.center));
        if self.pack.routing().is_some() {
            let req = self.route_ui.set_route(from, to);
            self.submit(req);
        } else {
            self.route_ui.no_routing();
        }
        self.camera.center = project(to);
        self.routes_changed();
    }

    fn request_redraw(&self) {
        if let Some(g) = &self.gfx {
            g.window.request_redraw();
        }
    }
}

/// The route screen's key for a typed character, if it has one.
fn ui_key(c: &str) -> Option<UiKey> {
    if c.eq_ignore_ascii_case("t") {
        return Some(UiKey::Tolls);
    }
    if c.eq_ignore_ascii_case("h") {
        return Some(UiKey::Highways);
    }
    let d = c.parse::<u8>().ok()?;
    (1..=6).contains(&d).then_some(UiKey::Digit(d))
}

/// The typed text if it is printable: non-empty with no control character.
fn typed_text(text: &str) -> Option<&str> {
    (!text.is_empty() && !text.chars().any(char::is_control)).then_some(text)
}

/// True when a key press is acted on. Held-key repeats count only for
/// Backspace, Up and Down while the search box is open; everything else
/// (route toggles, Enter, Esc, typed text) acts once per press.
fn accepts_key(repeat: bool, search_open: bool, named: Option<SearchKey>) -> bool {
    !repeat
        || (search_open
            && matches!(
                named,
                Some(SearchKey::Backspace | SearchKey::Up | SearchKey::Down)
            ))
}

/// What a key press does.
#[derive(Debug, PartialEq)]
enum KeyAction<'a> {
    None,
    /// `/`: open the search box.
    Open,
    /// Text typed into the open box.
    SearchText(&'a str),
    /// A named key for the open box.
    Search(SearchKey),
    ToggleNight,
    Route(UiKey),
}

/// Decides where a key goes. While the search box is open it takes every
/// key: T, H, N and digits are text, never route toggles. While closed, `/`
/// opens it and the other keys act as before.
fn route_key<'a>(
    search_open: bool,
    named: Option<SearchKey>,
    text: Option<&'a str>,
) -> KeyAction<'a> {
    if search_open {
        if let Some(k) = named {
            return KeyAction::Search(k);
        }
        return text
            .and_then(typed_text)
            .map_or(KeyAction::None, KeyAction::SearchText);
    }
    let Some(c) = text else {
        return KeyAction::None;
    };
    if named.is_some() {
        return KeyAction::None;
    }
    if c == "/" {
        KeyAction::Open
    } else if c.eq_ignore_ascii_case("n") {
        KeyAction::ToggleNight
    } else {
        ui_key(c).map_or(KeyAction::None, KeyAction::Route)
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Routing => self.drain_routing(),
        }
    }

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
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => self.right_click(),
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
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let named = match &event.logical_key {
                    Key::Named(NamedKey::Backspace) => Some(SearchKey::Backspace),
                    Key::Named(NamedKey::ArrowUp) => Some(SearchKey::Up),
                    Key::Named(NamedKey::ArrowDown) => Some(SearchKey::Down),
                    Key::Named(NamedKey::Enter) => Some(SearchKey::Enter),
                    Key::Named(NamedKey::Escape) => Some(SearchKey::Escape),
                    _ => None,
                };
                if !accepts_key(event.repeat, self.search.is_open(), named) {
                    return;
                }
                // Characters come from the logical key; Space and other
                // named keys carry their text in `event.text`.
                let text = match &event.logical_key {
                    Key::Character(c) => Some(c.as_str()),
                    _ => event.text.as_deref(),
                };
                self.handle_key(named, text);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_screen_keys() {
        assert_eq!(ui_key("t"), Some(UiKey::Tolls));
        assert_eq!(ui_key("H"), Some(UiKey::Highways));
        assert_eq!(ui_key("3"), Some(UiKey::Digit(3)));
        assert_eq!(ui_key("7"), None);
        assert_eq!(ui_key("n"), None);
    }

    #[test]
    fn typed_text_drops_control_chars() {
        assert_eq!(typed_text("a"), Some("a"));
        assert_eq!(typed_text("é"), Some("é"));
        assert_eq!(typed_text(" "), Some(" "));
        assert_eq!(typed_text(""), None);
        assert_eq!(typed_text("\r"), None);
        assert_eq!(typed_text("\u{8}"), None);
        assert_eq!(typed_text("\u{7f}"), None);
        assert_eq!(typed_text("a\u{1b}"), None);
    }

    #[test]
    fn open_box_takes_every_key() {
        // T, H, N, digits and any text go to the box, never to the route
        // screen or the night toggle.
        for t in ["t", "T", "h", "n", "N", "1", "6", "/", "é", " "] {
            assert_eq!(
                route_key(true, None, Some(t)),
                KeyAction::SearchText(t),
                "{t}"
            );
        }
        // Control text is ignored.
        assert_eq!(route_key(true, None, Some("\r")), KeyAction::None);
        assert_eq!(route_key(true, None, None), KeyAction::None);
        // Named keys go to on_key, whatever text they carry.
        for k in [
            SearchKey::Backspace,
            SearchKey::Up,
            SearchKey::Down,
            SearchKey::Enter,
            SearchKey::Escape,
        ] {
            assert_eq!(route_key(true, Some(k), Some("\r")), KeyAction::Search(k));
            assert_eq!(route_key(true, Some(k), None), KeyAction::Search(k));
        }
    }

    #[test]
    fn only_editing_keys_repeat_in_the_open_box() {
        let all = [
            None,
            Some(SearchKey::Backspace),
            Some(SearchKey::Up),
            Some(SearchKey::Down),
            Some(SearchKey::Enter),
            Some(SearchKey::Escape),
        ];
        // First presses always count.
        for open in [true, false] {
            for k in all {
                assert!(accepts_key(false, open, k), "{open} {k:?}");
            }
        }
        // Held Backspace, Up and Down repeat while the box is open.
        for k in [SearchKey::Backspace, SearchKey::Up, SearchKey::Down] {
            assert!(accepts_key(true, true, Some(k)), "{k:?}");
        }
        // Held Enter, Escape and text do not, nor anything while closed
        // (route toggles must not repeat).
        for k in [None, Some(SearchKey::Enter), Some(SearchKey::Escape)] {
            assert!(!accepts_key(true, true, k), "{k:?}");
        }
        for k in all {
            assert!(!accepts_key(true, false, k), "closed {k:?}");
        }
    }

    #[test]
    fn closed_box_keys_behave_as_before() {
        assert_eq!(route_key(false, None, Some("/")), KeyAction::Open);
        assert_eq!(route_key(false, None, Some("n")), KeyAction::ToggleNight);
        assert_eq!(route_key(false, None, Some("N")), KeyAction::ToggleNight);
        assert_eq!(
            route_key(false, None, Some("t")),
            KeyAction::Route(UiKey::Tolls)
        );
        assert_eq!(
            route_key(false, None, Some("H")),
            KeyAction::Route(UiKey::Highways)
        );
        assert_eq!(
            route_key(false, None, Some("3")),
            KeyAction::Route(UiKey::Digit(3))
        );
        assert_eq!(route_key(false, None, Some("7")), KeyAction::None);
        assert_eq!(route_key(false, None, Some("x")), KeyAction::None);
        // Named keys do nothing while the box is closed.
        assert_eq!(
            route_key(false, Some(SearchKey::Enter), Some("\r")),
            KeyAction::None
        );
        assert_eq!(
            route_key(false, Some(SearchKey::Escape), None),
            KeyAction::None
        );
    }
}
