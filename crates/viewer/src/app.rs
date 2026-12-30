// SPDX-License-Identifier: GPL-3.0-or-later
//! The window: GPU setup, input handling and the frame loop.
//!
//! Nothing here prints or logs map positions (project rule 1).

use crate::drive_ui::{Drive, DriveKey};
use crate::overlay::{Overlay, attribution_text, status_line};
use crate::routing_ui::{CardView, ChoicesRequest, RouteUi, UiKey};
use crate::search_ui::{SearchKey, SearchOutcome, SearchUi};
use brumie_core::atlas::GlyphAtlas;
use brumie_core::geo::{project, unproject};
use brumie_core::labels::{Detail, PriceTags};
use brumie_core::style::Style;
use brumie_core::view::{Camera, CameraPose, EASE_S, FollowCamera, Motion};
use brumie_host::{Job, JobResult, LoadedPack, RoutingWorkers};
use brumie_render_wgpu::{MapRenderer, TileFeed, TilePrep};
use std::sync::Arc;
use std::time::Instant;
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

/// Degrees of rotation or tilt per pixel of Shift-drag.
const DEG_PER_DRAG_PX: f64 = 0.25;
/// Degrees of one `q`/`e` press.
const ROTATE_STEP_DEG: f64 = 15.0;
/// Degrees of one `r`/`f` press.
const TILT_STEP_DEG: f64 = 10.0;

/// A camera key (search box closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CameraKey {
    /// `c`: follow mode on or off.
    Follow,
    /// `q`: bearing -15 degrees.
    RotateLeft,
    /// `e`: bearing +15 degrees.
    RotateRight,
    /// `r`: tilt +10 degrees.
    TiltUp,
    /// `f`: tilt -10 degrees.
    TiltDown,
    /// `x`: north up and flat.
    NorthUp,
}

/// The pose a rotate or tilt key asks for (`None` for `c`).
fn camera_target(pose: CameraPose, key: CameraKey) -> Option<CameraPose> {
    let mut to = pose;
    match key {
        CameraKey::Follow => return None,
        CameraKey::RotateLeft => to.bearing_deg -= ROTATE_STEP_DEG,
        CameraKey::RotateRight => to.bearing_deg += ROTATE_STEP_DEG,
        CameraKey::TiltUp => to.pitch_deg += TILT_STEP_DEG,
        CameraKey::TiltDown => to.pitch_deg -= TILT_STEP_DEG,
        CameraKey::NorthUp => {
            to.bearing_deg = 0.0;
            to.pitch_deg = 0.0;
        }
    }
    Some(to)
}

/// Follow mode: the camera keeps the puck low on the screen, heading up.
#[derive(Default)]
struct Follow {
    on: bool,
    camera: FollowCamera,
}

impl Follow {
    /// Turns follow mode on; the camera glides in rather than snapping.
    fn enter(&mut self) {
        self.on = true;
        self.camera.reset();
    }

    /// Any manual camera move ends follow mode.
    fn leave(&mut self) {
        self.on = false;
    }
}

/// A left-button drag by `(dx, dy)` pixels: pans, or with Shift rotates
/// (horizontal) and tilts (vertical). Either way follow mode ends.
///
/// Signs: dragging right turns the map clockwise under the mouse, so the
/// bearing decreases by 0.25 degrees per pixel; dragging up tilts more.
fn drag_camera(camera: &mut Camera, follow: &mut Follow, dx: f64, dy: f64, shift: bool) {
    follow.leave();
    if shift {
        let center = [camera.width as f32 / 2.0, camera.height as f32 / 2.0];
        camera.rotate_about(-dx * DEG_PER_DRAG_PX, center);
        camera.tilt_by(-dy * DEG_PER_DRAG_PX);
    } else {
        camera.pan_pixels(dx as f32, dy as f32);
    }
}

/// Label detail: the everyday subset while a drive runs, all of it otherwise.
fn label_detail(driving: bool) -> Detail {
    if driving {
        Detail::Driving
    } else {
        Detail::Browsing
    }
}

/// Sample fuel prices for the `p` key (made-up text, to look at the price
/// pills): alternate stations get a fresh price, the others an old one. No
/// prices while `on` is false.
fn sample_prices(fuel_ids: &[u64], on: bool) -> PriceTags {
    if !on {
        return PriceTags::default();
    }
    PriceTags::new(
        fuel_ids
            .iter()
            .enumerate()
            .map(|(i, &id)| {
                let text = if i % 2 == 0 {
                    "1,79 €"
                } else {
                    "1,85 € · 3 j"
                };
                (id, text.to_string())
            })
            .collect(),
    )
}

/// What wakes the event loop besides the window.
#[derive(Debug)]
pub enum UserEvent {
    /// A routing worker has a result to collect.
    Routing,
    /// The tile worker finished a tile: draw it.
    Tiles,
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
    /// Parsed once at startup; `None` when the pack has none (no labels).
    atlas: Option<Arc<GlyphAtlas>>,
    /// `p`: sample fuel prices shown.
    sample_prices: bool,
    /// The fuel ids the current price tags were made for.
    priced_ids: Vec<u64>,
    workers: RoutingWorkers,
    tiles: TilePrep,
    status: String,
    attribution: String,
    camera: Camera,
    day: Style,
    night: Style,
    is_night: bool,
    cursor: Option<PhysicalPosition<f64>>,
    dragging: bool,
    /// Shift is held.
    shift: bool,
    follow: Follow,
    /// Eased camera moves (rotate and tilt keys).
    motion: Motion,
    /// Where the running eased move ends: repeated key presses add up.
    ease_goal: CameraPose,
    last_frame: Option<Instant>,
    route_ui: RouteUi,
    search: SearchUi,
    /// The simulated drive, while one runs.
    drive: Option<Drive>,
    /// Seed of the next drive's GPS noise.
    drive_seed: u64,
    gfx: Option<Gfx>,
    error: Option<String>,
}

impl App {
    fn new(pack: Arc<LoadedPack>, workers: RoutingWorkers, tiles: TilePrep) -> Self {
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
                bearing_deg: 0.0,
                pitch_deg: 0.0,
            },
            atlas: pack.atlas().map(Arc::new),
            sample_prices: false,
            priced_ids: Vec::new(),
            pack,
            workers,
            tiles,
            day: Style::day(),
            night: Style::night(),
            is_night: false,
            cursor: None,
            dragging: false,
            shift: false,
            follow: Follow::default(),
            motion: Motion::idle(),
            ease_goal: CameraPose {
                center,
                zoom,
                bearing_deg: 0.0,
                pitch_deg: 0.0,
            },
            last_frame: None,
            route_ui: RouteUi::new(),
            search: SearchUi::new(),
            drive: None,
            drive_seed: 1,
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
        let tile_proxy = proxy.clone();
        let workers = RoutingWorkers::spawn(
            pack.clone(),
            Arc::new(move || {
                let _ = proxy.send_event(UserEvent::Routing);
            }),
        );
        let tiles = TilePrep::spawn(
            pack.clone(),
            Arc::new(move || {
                let _ = tile_proxy.send_event(UserEvent::Tiles);
            }),
        );
        let mut app = Self::new(pack, workers, tiles);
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
        let mut map = MapRenderer::new(&device, config.format);
        if let Some(atlas) = &self.atlas {
            map.set_atlas(&device, &queue, atlas.clone());
        }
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
        self.tick_drive();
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
        // While driving, the panel replaces the route cards.
        let cards = match &self.drive {
            Some(d) => vec![CardView {
                text: d.panel().join("\n"),
                swatch: None,
                selected: false,
            }],
            None => self.route_ui.cards(),
        };
        self.camera.width = target.0;
        self.camera.height = target.1;
        self.camera.pixel_ratio = g.window.scale_factor();
        let now = Instant::now();
        let dt = self
            .last_frame
            .replace(now)
            .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
        let motion_active = self.motion.step(&mut self.camera, dt);
        // The drive's lines and puck follow the simulator's clock, so they
        // are rebuilt every frame; the follow camera uses the same pose.
        let mut follow_busy = false;
        if let Some(d) = self.drive.as_mut() {
            let (overlay, input) = d.frame(&self.camera, self.is_night);
            g.map.set_overlay(overlay);
            if self.follow.on
                && let Some(input) = input
            {
                self.follow.camera.step(&mut self.camera, &input, dt);
                follow_busy = !self.follow.camera.settled(&self.camera, &input);
            }
        } else {
            // The route lines are clipped and thinned for this camera.
            g.map.set_overlay(self.route_ui.overlay(&self.camera));
        }
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let style = if self.is_night {
            &self.night
        } else {
            &self.day
        };
        g.map.set_label_detail(label_detail(self.drive.is_some()));
        if self.sample_prices {
            let ids = g.map.fuel_feature_ids();
            if ids != self.priced_ids {
                g.map.set_price_tags(sample_prices(&ids, true));
                self.priced_ids = ids;
            }
        }
        // Tiles are prepared on the worker; the loop wakes when one is done.
        let outcome = g.map.render(
            &g.device,
            &g.queue,
            &view,
            &self.camera,
            style,
            TileFeed::Worker(&self.tiles),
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
            &cards,
            self.search.view().as_ref(),
        );
        g.window.pre_present_notify();
        g.queue.present(frame);
        // The car keeps moving until it arrives, an eased move runs, and
        // finished tiles left over after the upload budget need another
        // frame. Otherwise the loop waits for events.
        if self.drive.as_ref().is_some_and(Drive::active)
            || follow_busy
            || motion_active
            || g.map.has_ready_tiles(&self.tiles)
            || outcome.labels_animating
        {
            g.window.request_redraw();
        } else {
            self.last_frame = None;
        }
    }

    /// Sends the overlay (lines, puck, pin) to the renderer and redraws: the drive's while one
    /// runs, else the route choices.
    fn routes_changed(&mut self) {
        if let Some(g) = self.gfx.as_mut() {
            let overlay = match self.drive.as_mut() {
                Some(d) => d.frame(&self.camera, self.is_night).0,
                None => self.route_ui.overlay(&self.camera),
            };
            g.map.set_overlay(overlay);
            g.window.request_redraw();
        }
    }

    /// Moves the simulated car by the time since the last frame.
    fn tick_drive(&mut self) {
        let Some(d) = self.drive.as_mut() else { return };
        if d.tick(Instant::now(), &self.workers) {
            self.drive_changed();
        }
    }

    /// After the drive's state changed: the car follows a new route, and
    /// the lines are sent again.
    fn drive_changed(&mut self) {
        let Some(d) = self.drive.as_mut() else { return };
        if d.needs_follow() {
            // Graph lookups only, no route search.
            if let Some(src) = self.pack.routing() {
                d.follow(&src);
            }
        }
        self.routes_changed();
    }

    /// `d`: stops the drive, or starts one on the selected route. Stopping
    /// stops the driver: its queued jobs never start, and late results of
    /// its running ones are dropped.
    fn start_stop(&mut self) {
        if let Some(d) = self.drive.take() {
            d.stop(&self.workers);
            self.follow.leave();
            self.routes_changed();
            return;
        }
        let (Some(route), Some(trip), Some(src)) = (
            self.route_ui.selected_route(),
            self.route_ui.trip(),
            self.pack.routing(),
        ) else {
            return;
        };
        let seed = self.drive_seed;
        self.drive_seed += 1;
        self.drive = Some(Drive::start(
            &src,
            route.clone(),
            trip,
            &self.workers,
            seed,
            Instant::now(),
        ));
        // The camera glides to the puck, not snaps.
        self.motion.stop();
        self.follow.enter();
        self.routes_changed();
    }

    /// A camera key: `c` toggles follow mode (while driving), the rest move
    /// the camera by an eased step and end follow mode.
    fn camera_key(&mut self, key: CameraKey) {
        let base = if self.motion.is_active() {
            self.ease_goal
        } else {
            self.camera.pose()
        };
        match camera_target(base, key) {
            None => {
                if self.follow.on {
                    self.follow.leave();
                } else if self.drive.is_some() {
                    self.motion.stop();
                    self.follow.enter();
                }
            }
            Some(to) => {
                self.follow.leave();
                self.motion.ease_to(&self.camera, to, EASE_S);
                self.ease_goal = to;
            }
        }
        self.request_redraw();
    }

    /// A drive key other than `d`, while a drive runs.
    fn drive_key(&mut self, key: DriveKey) {
        let Some(d) = self.drive.as_mut() else { return };
        let Some(src) = self.pack.routing() else {
            return;
        };
        if d.key(key, &src, &self.workers) {
            self.drive_changed();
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

    /// Collects every finished job. Choices go to the route screen, the
    /// navigation results to the drive (dropped when none runs).
    fn drain_routing(&mut self) {
        let mut changed = false;
        let mut drive_changed = false;
        while let Some(result) = self.workers.try_recv() {
            match result {
                JobResult::Choice {
                    id,
                    route_type,
                    route,
                    search_ms,
                } => {
                    eprintln!("route choice: {search_ms} ms");
                    changed |= self.route_ui.on_choice(id, route_type, route);
                }
                JobResult::ChoicesDone { id, error } => {
                    changed |= self.route_ui.on_choices_done(id, error);
                }
                // Plans and replaced requests are the phone's: not used here.
                JobResult::Route { .. } | JobResult::Superseded { .. } => {}
                nav => {
                    if let Some(d) = self.drive.as_mut() {
                        d.accept(nav, &self.workers);
                        drive_changed = true;
                    }
                }
            }
        }
        if drive_changed {
            self.drive_changed();
        } else if changed {
            self.routes_changed();
        }
    }

    fn right_click(&mut self) {
        // The click position stays in this function; it is never printed.
        let Some(c) = self.cursor else { return };
        let Some(at) = self.camera.screen_to_world([c.x as f32, c.y as f32]) else {
            return;
        };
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
        let mut action = route_key(self.search.is_open(), named, text);
        if self.drive.is_some() {
            action = while_driving(action);
        }
        match action {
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
                // The route casing has a color for each.
                self.routes_changed();
            }
            KeyAction::TogglePrices => {
                self.sample_prices = !self.sample_prices;
                if let Some(g) = self.gfx.as_mut()
                    && !self.sample_prices
                {
                    g.map.set_price_tags(PriceTags::default());
                    self.priced_ids.clear();
                }
                self.request_redraw();
            }
            KeyAction::Camera(key) => self.camera_key(key),
            KeyAction::Drive(DriveKey::StartStop) => self.start_stop(),
            KeyAction::Drive(key) => self.drive_key(key),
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
#[derive(Clone, Debug, PartialEq)]
enum KeyAction<'a> {
    None,
    /// `/`: open the search box.
    Open,
    /// Text typed into the open box.
    SearchText(&'a str),
    /// A named key for the open box.
    Search(SearchKey),
    ToggleNight,
    /// `p`: sample fuel prices on or off.
    TogglePrices,
    Route(UiKey),
    Drive(DriveKey),
    Camera(CameraKey),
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
    } else if c.eq_ignore_ascii_case("p") {
        KeyAction::TogglePrices
    } else if let Some(k) = drive_key(c) {
        KeyAction::Drive(k)
    } else if let Some(k) = camera_key(c) {
        KeyAction::Camera(k)
    } else {
        ui_key(c).map_or(KeyAction::None, KeyAction::Route)
    }
}

/// The drive key for a typed character. Shift+W gives "W" (turn off).
fn drive_key(c: &str) -> Option<DriveKey> {
    Some(match c {
        "d" | "D" => DriveKey::StartStop,
        "+" | "=" => DriveKey::Faster,
        "-" => DriveKey::Slower,
        "g" | "G" => DriveKey::Gps,
        "w" => DriveKey::MissTurn,
        "W" => DriveKey::TurnOff,
        _ => return None,
    })
}

/// The camera key for a typed character.
fn camera_key(c: &str) -> Option<CameraKey> {
    Some(match c {
        "c" | "C" => CameraKey::Follow,
        "q" | "Q" => CameraKey::RotateLeft,
        "e" | "E" => CameraKey::RotateRight,
        "r" | "R" => CameraKey::TiltUp,
        "f" | "F" => CameraKey::TiltDown,
        "x" | "X" => CameraKey::NorthUp,
        _ => return None,
    })
}

/// A key action while a drive runs: `t` is the drive's toll toggle, and
/// the route screen's other keys do nothing (its cards are hidden).
fn while_driving(action: KeyAction<'_>) -> KeyAction<'_> {
    match action {
        KeyAction::Route(UiKey::Tolls) => KeyAction::Drive(DriveKey::Tolls),
        KeyAction::Route(_) => KeyAction::None,
        other => other,
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Routing => self.drain_routing(),
            UserEvent::Tiles => self.request_redraw(),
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
            WindowEvent::Focused(false) => self.shift = false,
            WindowEvent::ModifiersChanged(m) => self.shift = m.state().shift_key(),
            WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                self.dragging = false;
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.dragging
                    && let Some(prev) = self.cursor
                {
                    self.motion.stop();
                    drag_camera(
                        &mut self.camera,
                        &mut self.follow,
                        position.x - prev.x,
                        position.y - prev.y,
                        self.shift,
                    );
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
                self.motion.stop();
                self.follow.leave();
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
    fn price_key_toggles_samples() {
        assert_eq!(route_key(false, None, Some("p")), KeyAction::TogglePrices);
        assert_eq!(route_key(false, None, Some("P")), KeyAction::TogglePrices);
        // Typed into the search box it is text.
        assert_eq!(route_key(true, None, Some("p")), KeyAction::SearchText("p"));
        // Still works during a drive.
        assert_eq!(
            while_driving(KeyAction::TogglePrices),
            KeyAction::TogglePrices
        );
        let off = sample_prices(&[10, 11, 12], false);
        assert_eq!(off.get(10), None);
        let on = sample_prices(&[10, 11, 12], true);
        assert_eq!(on.get(10), Some("1,79 €"));
        assert_eq!(on.get(11), Some("1,85 € · 3 j"));
        assert_eq!(on.get(12), Some("1,79 €"));
        assert_eq!(on.get(99), None);
    }

    #[test]
    fn drive_sets_driving_detail() {
        assert_eq!(label_detail(true), Detail::Driving);
        assert_eq!(label_detail(false), Detail::Browsing);
    }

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
        assert_eq!(route_key(false, None, Some("z")), KeyAction::None);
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

    #[test]
    fn drive_keys() {
        for (t, k) in [
            ("d", DriveKey::StartStop),
            ("D", DriveKey::StartStop),
            ("+", DriveKey::Faster),
            ("=", DriveKey::Faster),
            ("-", DriveKey::Slower),
            ("g", DriveKey::Gps),
            ("G", DriveKey::Gps),
            ("w", DriveKey::MissTurn),
            ("W", DriveKey::TurnOff),
        ] {
            assert_eq!(route_key(false, None, Some(t)), KeyAction::Drive(k), "{t}");
            // The open search box still takes them as text.
            assert_eq!(route_key(true, None, Some(t)), KeyAction::SearchText(t));
        }
        // `t` toggles the route screen's tolls, or the drive's while driving.
        for t in ["t", "T"] {
            let a = route_key(false, None, Some(t));
            assert_eq!(a, KeyAction::Route(UiKey::Tolls));
            assert_eq!(while_driving(a), KeyAction::Drive(DriveKey::Tolls));
        }
        // While driving, the route screen's other keys do nothing; drive,
        // search and night keys are unchanged.
        for k in [UiKey::Highways, UiKey::Digit(1), UiKey::Digit(6)] {
            assert_eq!(while_driving(KeyAction::Route(k)), KeyAction::None);
        }
        for a in [
            KeyAction::Drive(DriveKey::StartStop),
            KeyAction::Drive(DriveKey::MissTurn),
            KeyAction::Open,
            KeyAction::ToggleNight,
            KeyAction::SearchText("t"),
            KeyAction::Search(SearchKey::Enter),
            KeyAction::None,
        ] {
            assert_eq!(while_driving(a.clone()), a);
        }
    }

    #[test]
    fn camera_keys_map() {
        for (t, k) in [
            ("c", CameraKey::Follow),
            ("C", CameraKey::Follow),
            ("q", CameraKey::RotateLeft),
            ("e", CameraKey::RotateRight),
            ("r", CameraKey::TiltUp),
            ("f", CameraKey::TiltDown),
            ("x", CameraKey::NorthUp),
        ] {
            assert_eq!(route_key(false, None, Some(t)), KeyAction::Camera(k), "{t}");
            // Also while driving; the open search box takes them as text.
            assert_eq!(while_driving(KeyAction::Camera(k)), KeyAction::Camera(k));
            assert_eq!(route_key(true, None, Some(t)), KeyAction::SearchText(t));
        }
        let at = |bearing_deg, pitch_deg| CameraPose {
            center: project(brumie_core::geo::LonLat {
                lon: 3.0,
                lat: 45.0,
            }),
            zoom: 12.0,
            bearing_deg,
            pitch_deg,
        };
        let to = |key, p| camera_target(p, key).expect("a pose");
        assert_eq!(to(CameraKey::RotateLeft, at(0.0, 0.0)).bearing_deg, -15.0);
        assert_eq!(to(CameraKey::RotateRight, at(10.0, 0.0)).bearing_deg, 25.0);
        assert_eq!(to(CameraKey::TiltUp, at(0.0, 20.0)).pitch_deg, 30.0);
        assert_eq!(to(CameraKey::TiltDown, at(0.0, 20.0)).pitch_deg, 10.0);
        let n = to(CameraKey::NorthUp, at(77.0, 33.0));
        assert_eq!((n.bearing_deg, n.pitch_deg), (0.0, 0.0));
        assert!(camera_target(at(0.0, 0.0), CameraKey::Follow).is_none());
    }

    #[test]
    fn drag_leaves_follow_mode() {
        let mut camera = Camera {
            center: project(brumie_core::geo::LonLat {
                lon: 3.0,
                lat: 45.0,
            }),
            zoom: 12.0,
            width: 800,
            height: 600,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 30.0,
        };
        let mut follow = Follow::default();
        follow.enter();
        assert!(follow.on);
        drag_camera(&mut camera, &mut follow, 10.0, 5.0, false);
        assert!(!follow.on, "a drag ends follow mode");

        // Shift-drag right by 40 px: bearing -10 degrees; up by 20 px: +5 tilt.
        follow.enter();
        drag_camera(&mut camera, &mut follow, 40.0, -20.0, true);
        assert!(!follow.on);
        let p = camera.pose();
        assert!((p.bearing_deg - 350.0).abs() < 1e-6, "{}", p.bearing_deg);
        assert!((p.pitch_deg - 35.0).abs() < 1e-6, "{}", p.pitch_deg);
    }
}
