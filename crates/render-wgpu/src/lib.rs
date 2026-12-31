// SPDX-License-Identifier: GPL-3.0-or-later
//! wgpu map renderer: tessellates MVT tiles from the core and draws them.
//! The core never depends on this crate.

pub mod cache;
pub mod overlay;
pub mod prep;
pub mod tessellate;
mod text;

pub use cache::{CacheKey, MAX_CACHED_TILES, TileCache};
pub use overlay::{
    MIN_ACCURACY_RADIUS_PX, MapOverlay, PlacePin, PositionDot, Puck, RouteTag, place_pin_box,
};
pub use prep::{PREP_RESULTS_CAP, PrepJob, PreparedTile, TilePrep};
pub use tessellate::{
    Casing, DrawRange, MAX_OVERLAY_POINTS, MAX_OVERLAY_RUNS, MESH_EXTENT, OverlayLine,
    TILE_VERTEX_BUDGET, TILE_WORK_BUDGET, TileMesh, Vertex, tessellate_overlay, tessellate_tile,
};

use brumie_core::atlas::{FontWeight, GlyphAtlas};
use brumie_core::geo::{TileId, WorldPoint, tile_origin, tile_size};
use brumie_core::labels::{
    Detail, FADE_MS, Keepout, LabelCandidate, LabelKind, MAX_MARKERS, PlaceInput, Placer, PoiClass,
    PriceTags, Sprite, layout_tag,
};
use brumie_core::pmtiles::PmTiles;
use brumie_core::style::{LabelPalette, Rgba, Style, TextPaint};
use brumie_core::view::{Camera, MAX_CAMERA_ZOOM, MAX_PITCH_DEG, MAX_VISIBLE_TILES};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use wgpu::util::DeviceExt;

/// MSAA sample count of the map pass.
const SAMPLE_COUNT: u32 = 4;

/// Wall time per frame spent uploading prepared tiles in worker mode. At
/// least one upload is done when any is ready.
pub const UPLOAD_BUDGET_MS: f64 = 2.0;

/// What one [`MapRenderer::render`] call left for later frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderOutcome {
    /// Visible tiles not prepared yet because of the frame's tile budget.
    /// Draw another frame while this is not 0.
    pub pending_tiles: usize,
    /// Tiles uploaded to the GPU (or prepared, in inline mode) this frame.
    pub uploaded_tiles: usize,
    /// Some label is fading in or out: draw another frame while true.
    pub labels_animating: bool,
    /// Time spent placing labels this frame, in microseconds (0 without an
    /// atlas).
    pub label_micros: u32,
}

/// Size of a route tag's text, logical px.
const TAG_TEXT_PX: f32 = 15.0;

/// Longest time step a label fade advances by in one frame (s), so a frame
/// after a long pause does not jump.
const MAX_LABEL_DT_S: f32 = 0.1;

/// Where a frame gets its tiles from.
pub enum TileFeed<'a> {
    /// Tiles are prepared inside `render` (tests and reference images), at
    /// most `max_new_tiles` of them; `usize::MAX` prepares every visible tile.
    Inline {
        source: &'a dyn TileSource,
        max_new_tiles: usize,
    },
    /// Tiles come from a worker thread; `render` uploads what is ready
    /// within [`UPLOAD_BUDGET_MS`] and asks for the missing ones.
    Worker(&'a TilePrep),
}

/// Where the renderer gets decompressed MVT tiles from.
pub trait TileSource {
    fn tile(&self, id: TileId) -> Option<Vec<u8>>;
    /// `(min_zoom, max_zoom)` of the available tiles.
    fn zoom_range(&self) -> (u8, u8);
}

/// A PMTiles archive (for example a pack's map section). Read errors count as
/// missing tiles.
impl TileSource for PmTiles<'_> {
    fn tile(&self, id: TileId) -> Option<Vec<u8>> {
        PmTiles::tile(self, id).ok().flatten()
    }
    fn zoom_range(&self) -> (u8, u8) {
        let h = self.header();
        (h.min_zoom, h.max_zoom)
    }
}

/// Style zoom for a camera zoom: `floor(zoom)` clamped to `0..=20`.
fn style_zoom(zoom: f64) -> u8 {
    if zoom.is_nan() {
        0
    } else {
        zoom.clamp(0.0, MAX_CAMERA_ZOOM).floor() as u8
    }
}

/// Whether a mesh's vertex and index buffers each fit in `max_buffer_size`
/// bytes.
fn fits_in_buffers(vertices: usize, indices: usize, max_buffer_size: u64) -> bool {
    let bytes = |n: usize, size: usize| (n as u64).checked_mul(size as u64);
    let v = bytes(vertices, core::mem::size_of::<Vertex>());
    let i = bytes(indices, core::mem::size_of::<u32>());
    matches!((v, i), (Some(v), Some(i)) if v <= max_buffer_size && i <= max_buffer_size)
}

/// Fraction of the screen height, from the top, covered by the haze of a
/// tilted view.
pub const HAZE_HEIGHT: f32 = 0.38;

/// Uniform slot of the ground overlays (lines drawn in local px).
const GROUND_SLOT: u64 = MAX_VISIBLE_TILES as u64;
/// Uniform slot of the screen-space overlays (haze, pin, puck), after the ground ones.
const SCREEN_SLOT: u64 = GROUND_SLOT + 1;

/// A clip rect that keeps everything.
const NO_CLIP: [f32; 4] = [-f32::MAX, -f32::MAX, f32::MAX, f32::MAX];

/// The uniform of every draw.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DrawUniform {
    /// Column-major 3x3 matrix (columns padded to vec4) from mesh units to
    /// clip space `(x, y, w)`.
    m: [[f32; 4]; 3],
    /// `x0, y0, x1, y1` in mesh units; fragments outside are discarded.
    clip: [f32; 4],
    srgb_target: f32,
    _pad: [f32; 3],
}

impl DrawUniform {
    fn new(m: [[f32; 3]; 3], clip: [f32; 4], srgb: bool) -> Self {
        let col = |c: [f32; 3]| [c[0], c[1], c[2], 0.0];
        DrawUniform {
            m: [col(m[0]), col(m[1]), col(m[2])],
            clip,
            srgb_target: if srgb { 1.0 } else { 0.0 },
            _pad: [0.0; 3],
        }
    }
}

/// Column-major matrix from screen px (origin top left) to clip space.
fn screen_to_clip(width: u32, height: u32) -> [[f32; 3]; 3] {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    [[2.0 / w, 0.0, 0.0], [0.0, -2.0 / h, 0.0], [-1.0, 1.0, 1.0]]
}

/// `request`'s area in `mesh`'s units (`0..MESH_EXTENT` across `mesh`),
/// intersected with `mesh`'s own area: where a stand-in mesh may draw for a
/// requested tile. A tile's own mesh gets `[0, 0, MESH_EXTENT, MESH_EXTENT]`.
fn stand_in_clip(mesh: TileId, request: TileId) -> [f32; 4] {
    let (mz, rz) = (i32::from(mesh.z.min(31)), i32::from(request.z.min(31)));
    // Mesh units per request tile.
    let k = f64::from(MESH_EXTENT) * 2f64.powi(mz - rz);
    let x0 = f64::from(request.x) * k - f64::from(mesh.x) * f64::from(MESH_EXTENT);
    let y0 = f64::from(request.y) * k - f64::from(mesh.y) * f64::from(MESH_EXTENT);
    let e = f64::from(MESH_EXTENT);
    [
        x0.clamp(0.0, e) as f32,
        y0.clamp(0.0, e) as f32,
        (x0 + k).clamp(0.0, e) as f32,
        (y0 + k).clamp(0.0, e) as f32,
    ]
}

/// The screen-space overlay mesh, in screen px: the haze of a tilted view,
/// a quad over the top [`HAZE_HEIGHT`] of the screen from `background` at
/// alpha `pitch / MAX_PITCH_DEG` at the top edge to alpha 0. Empty when flat.
fn screen_mesh(camera: &Camera, background: Rgba) -> TileMesh {
    let mut mesh = TileMesh::default();
    let pitch = camera.effective_pitch();
    let alpha = (pitch / MAX_PITCH_DEG * 255.0).round() as u8;
    if alpha == 0 {
        return mesh;
    }
    let (w, h) = (camera.width as f32, camera.height as f32 * HAZE_HEIGHT);
    let [r, g, b, _] = background.0;
    let top = [r, g, b, alpha];
    let bottom = [r, g, b, 0];
    mesh.vertices = vec![
        Vertex {
            pos: [0.0, 0.0],
            color: top,
        },
        Vertex {
            pos: [w, 0.0],
            color: top,
        },
        Vertex {
            pos: [w, h],
            color: bottom,
        },
        Vertex {
            pos: [0.0, h],
            color: bottom,
        },
    ];
    mesh.indices = vec![0, 1, 2, 0, 2, 3];
    mesh
}

/// A tile's mesh on the GPU.
struct GpuTile {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

/// A prepared tile in the cache: its mesh (`None`: nothing to draw) and its
/// label candidates, kept even without a mesh.
struct CachedTile {
    gpu: Option<GpuTile>,
    labels: Vec<LabelCandidate>,
}

/// Reused GPU buffers of a mesh rebuilt every frame (an overlay). They only
/// grow, and never past what the mesh's budget allows: for the ground
/// overlay [`tessellate::OVERLAY_VERTEX_BUDGET`] (about 1.1 M vertices,
/// 13 MiB of vertices and a few times that of indices, each rounded up to a
/// power of two).
struct FrameBuffers {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    vertex_cap: u64,
    index_cap: u64,
}

impl FrameBuffers {
    /// Uploads `mesh` into `slot` (growing it as needed) and returns the
    /// index count to draw, 0 for nothing.
    fn upload(
        slot: &mut Option<FrameBuffers>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &TileMesh,
        label: &str,
    ) -> u32 {
        let Ok(index_count) = u32::try_from(mesh.indices.len()) else {
            return 0;
        };
        if index_count == 0
            || !fits_in_buffers(
                mesh.vertices.len(),
                mesh.indices.len(),
                device.limits().max_buffer_size,
            )
        {
            return 0;
        }
        let vbytes: &[u8] = bytemuck::cast_slice(&mesh.vertices);
        let ibytes: &[u8] = bytemuck::cast_slice(&mesh.indices);
        let (vneed, ineed) = (vbytes.len() as u64, ibytes.len() as u64);
        if slot
            .as_ref()
            .is_none_or(|o| o.vertex_cap < vneed || o.index_cap < ineed)
        {
            let vertex_cap = vneed.next_power_of_two().max(1 << 12);
            let index_cap = ineed.next_power_of_two().max(1 << 12);
            let make = |size, usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage: usage | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            };
            *slot = Some(FrameBuffers {
                vertices: make(vertex_cap, wgpu::BufferUsages::VERTEX),
                indices: make(index_cap, wgpu::BufferUsages::INDEX),
                vertex_cap,
                index_cap,
            });
        }
        let o = slot.as_ref().expect("created above");
        queue.write_buffer(&o.vertices, 0, vbytes);
        queue.write_buffer(&o.indices, 0, ibytes);
        index_count
    }

    /// Draws the indices in `indices` with the uniform at `uniform_offset`.
    fn draw<'p>(
        &self,
        pass: &mut wgpu::RenderPass<'p>,
        bind_group: &wgpu::BindGroup,
        uniform_offset: u32,
        indices: std::ops::Range<u32>,
    ) {
        if indices.is_empty() {
            return;
        }
        pass.set_bind_group(0, bind_group, &[uniform_offset]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(indices, 0, 0..1);
    }
}

struct Msaa {
    view: wgpu::TextureView,
    size: (u32, u32),
}

pub struct MapRenderer {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    uniform_stride: u64,
    bind_group: wgpu::BindGroup,
    staging: Vec<u8>,
    msaa: Option<Msaa>,
    cache: TileCache<CachedTile>,
    style: StyleGeneration,
    overlay: MapOverlay,
    /// The ground overlay mesh (lines, in local px).
    ground: Option<FrameBuffers>,
    /// The screen-space overlay mesh (haze and markers, in screen px).
    screen: Option<FrameBuffers>,
    /// The route tags' sprites, rebuilt every frame.
    tag_sprites: Vec<Sprite>,
    /// The keys last given to the worker, to skip identical `want` calls.
    last_wanted: Vec<CacheKey>,
    /// The generation drawn, which lags `StyleGeneration` during a style
    /// switch (see `MapRenderer::render`), and its background.
    shown: Option<Shown>,
    /// How long a style switch may wait for the new tiles; `None` waits for
    /// as long as it takes (tests, so the result never depends on wall time).
    switch_timeout: Option<Duration>,
    /// Label sprites from the glyph atlas, drawn above the haze.
    text: text::TextPass,
    /// Sprites set by [`MapRenderer::set_test_sprites`].
    test_sprites: Vec<Sprite>,
    /// Places the labels of the drawn tiles every frame.
    placer: Placer,
    /// The tiles of the last drawn frame, for [`MapRenderer::label_at`].
    label_sources: Vec<LabelSource>,
    label_detail: Detail,
    prices: PriceTags,
    label_fade: Duration,
    /// The label colors of the style drawn (lags during a style switch).
    label_palette: LabelPalette,
    /// The overlay lines labels avoid; `half_width_px` is refreshed every
    /// frame from `keepout_half_logical` times the pixel ratio.
    keepouts: Vec<Keepout>,
    keepout_half_logical: Vec<f32>,
    /// When the last frame was drawn, for the label fades.
    last_frame: Option<Instant>,
    /// Fixed label time step for tests (see `set_label_frame_time`).
    fixed_label_dt: Option<Duration>,
    /// Screen boxes of the UI over the map (see `set_covered_boxes`).
    covered: Vec<[f32; 4]>,
}

/// The place name or POI under a tap (see [`MapRenderer::label_at`]).
#[derive(Clone, PartialEq)]
pub struct TappedLabel {
    pub kind: LabelKind,
    /// Empty for an unnamed fuel station or parking.
    pub text: String,
    pub pos: WorldPoint,
    pub feature_id: Option<u64>,
}

impl std::fmt::Debug for TappedLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TappedLabel")
            .field("kind", &self.kind)
            .field("text", &"<hidden>")
            .field("pos", &"<hidden>")
            .field("feature_id", &"<hidden>")
            .finish()
    }
}

/// Markers labels keep clear of that the renderer draws itself (puck,
/// destination pin); the UI's boxes take the rest of [`MAX_MARKERS`].
const DRAWN_MARKERS: usize = 2;
/// UI boxes over the map that labels keep clear of, at most.
pub const MAX_COVERED_BOXES: usize = MAX_MARKERS - DRAWN_MARKERS;

/// Where the labels of one visible tile come from: the cached tile whose
/// mesh is drawn there, and the requested tile (an ancestor standing in
/// gives only the candidates inside it).
#[derive(Clone, Copy)]
struct LabelSource {
    mesh: CacheKey,
    request: TileId,
}

/// Screen bounds `[x0, y0, x1, y1]` of a mesh's vertices; `None` if empty.
fn mesh_bounds(mesh: &TileMesh) -> Option<[f32; 4]> {
    let first = mesh.vertices.first()?.pos;
    let init = [first[0], first[1], first[0], first[1]];
    Some(mesh.vertices.iter().fold(init, |b, v| {
        [
            b[0].min(v.pos[0]),
            b[1].min(v.pos[1]),
            b[2].max(v.pos[0]),
            b[3].max(v.pos[1]),
        ]
    }))
}

/// What [`MapRenderer::prepare_overlays`] uploaded.
struct OverlayDraws {
    /// Index count of the ground overlay.
    ground: u32,
    /// Index count of the haze (the first indices of the screen mesh).
    haze: u32,
    /// Index count of the whole screen mesh.
    screen: u32,
    /// Screen boxes of the drawn pin and puck, for the label placement.
    markers: [[f32; 4]; DRAWN_MARKERS],
    marker_count: usize,
}

#[derive(Clone, Copy)]
struct Shown {
    generation: u64,
    background: Rgba,
    /// When the shown generation started to lag behind.
    lagging_since: Option<Instant>,
}

/// Longest a style switch keeps drawing the old style (ms).
pub const STYLE_SWITCH_MAX_MS: u64 = 1000;

/// Counts style and pixel ratio changes so cached tiles of an old style or
/// ratio are never reused.
#[derive(Default)]
struct StyleGeneration {
    last: Option<Arc<Style>>,
    pixel_ratio: f32,
    generation: u64,
}

impl StyleGeneration {
    /// Returns the generation of `style` at `pixel_ratio`, bumping it when
    /// either differs from the previous call.
    fn update(&mut self, style: &Style, pixel_ratio: f32) -> u64 {
        if self.last.as_deref() != Some(style) || self.pixel_ratio != pixel_ratio {
            if self.last.is_some() {
                self.generation += 1;
            }
            self.last = Some(Arc::new(style.clone()));
            self.pixel_ratio = pixel_ratio;
        }
        self.generation
    }

    /// The style last given to `update`.
    fn current(&self) -> Option<Arc<Style>> {
        self.last.clone()
    }
}

impl MapRenderer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("brumie map shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let uniform_size = size_of::<DrawUniform>() as u64;
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment);
        let uniform_stride = uniform_size.div_ceil(align) * align;
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("brumie draw uniforms"),
            // One slot per visible tile, then the ground and the
            // screen-space overlays.
            size: uniform_stride * (SCREEN_SLOT + 1),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("brumie tile layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(uniform_size),
                },
                count: None,
            }],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("brumie tile bind group"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniforms,
                    offset: 0,
                    size: wgpu::BufferSize::new(uniform_size),
                }),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("brumie map pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let vertex_attributes = wgpu::vertex_attr_array![0 => Float32x2, 1 => Unorm8x4];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("brumie map pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex_attributes,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: SAMPLE_COUNT,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        MapRenderer {
            format,
            pipeline,
            uniforms,
            uniform_stride,
            bind_group,
            staging: Vec::with_capacity(uniform_stride as usize * MAX_VISIBLE_TILES),
            msaa: None,
            cache: TileCache::new(),
            style: StyleGeneration::default(),
            overlay: MapOverlay::default(),
            ground: None,
            screen: None,
            tag_sprites: Vec::new(),
            last_wanted: Vec::new(),
            shown: None,
            switch_timeout: Some(Duration::from_millis(STYLE_SWITCH_MAX_MS)),
            text: text::TextPass::new(device, format, SAMPLE_COUNT),
            test_sprites: Vec::new(),
            placer: Placer::new(),
            label_sources: Vec::new(),
            label_detail: Detail::Browsing,
            prices: PriceTags::default(),
            label_fade: Duration::from_millis(u64::from(FADE_MS)),
            label_palette: Style::day().labels,
            keepouts: Vec::new(),
            keepout_half_logical: Vec::new(),
            last_frame: None,
            fixed_label_dt: None,
            covered: Vec::with_capacity(MAX_COVERED_BOXES),
        }
    }

    /// Screen boxes `[x0, y0, x1, y1]` (px) of the UI drawn over the map
    /// (status bar, buttons, attribution): labels keep clear of them. Boxes
    /// that are not finite or have no area are dropped; the first
    /// [`MAX_COVERED_BOXES`] are kept. Replaces the previous set.
    pub fn set_covered_boxes(&mut self, boxes: &[[f32; 4]]) {
        self.covered.clear();
        self.covered.extend(
            boxes
                .iter()
                .filter(|b| b.iter().all(|v| v.is_finite()) && b[2] > b[0] && b[3] > b[1])
                .take(MAX_COVERED_BOXES),
        );
    }

    /// Which labels show: [`Detail::Browsing`] (the default) or the
    /// everyday subset of [`Detail::Driving`].
    pub fn set_label_detail(&mut self, d: Detail) {
        self.label_detail = d;
    }

    /// Fuel prices shown next to fuel stations, by POI feature id.
    pub fn set_price_tags(&mut self, tags: PriceTags) {
        self.prices = tags;
    }

    /// How long a label takes to fade in or out; zero snaps. The default is
    /// [`FADE_MS`].
    pub fn set_label_fade(&mut self, fade: Duration) {
        self.label_fade = fade;
    }

    /// Advances label fades by `dt` per frame instead of the wall time
    /// between frames (`None`: wall time), so tests do not depend on timing.
    #[doc(hidden)]
    pub fn set_label_frame_time(&mut self, dt: Option<Duration>) {
        self.fixed_label_dt = dt;
    }

    /// The label time step of this frame, in s: the time since the last
    /// frame (0 for the first), at most [`MAX_LABEL_DT_S`].
    fn label_dt(&mut self) -> f32 {
        let now = Instant::now();
        let last = self.last_frame.replace(now);
        let dt = match self.fixed_label_dt {
            Some(d) => d,
            None => last.map_or(Duration::ZERO, |t| now.saturating_duration_since(t)),
        };
        dt.as_secs_f32().clamp(0.0, MAX_LABEL_DT_S)
    }

    /// Uploads the pack's glyph atlas (an R8Unorm texture), replacing any
    /// previous one. Labels are drawn only once an atlas is set.
    pub fn set_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        atlas: Arc<GlyphAtlas>,
    ) {
        self.text.set_atlas(device, queue, atlas);
    }

    /// The place name or POI drawn in the last frame under `at` (screen
    /// px), within `slop_px` of its box; see [`Placer::hit`].
    pub fn label_at(&self, at: [f32; 2], slop_px: f32) -> Option<TappedLabel> {
        let hit = self.placer.hit(at, slop_px)?;
        // The placer keeps no text: it is read back from the drawn tiles.
        // Equal names share a key, so the nearest one is the label hit.
        let off = |c: &LabelCandidate| {
            c.anchor().map_or(f64::INFINITY, |p| {
                (p.x - hit.world.x).abs() + (p.y - hit.world.y).abs()
            })
        };
        let c = self
            .label_sources
            .iter()
            .filter_map(|s| self.cache.peek(&s.mesh))
            .flat_map(|t| &t.labels)
            .filter(|c| c.key == hit.key && c.kind == hit.kind)
            .min_by(|a, b| off(a).total_cmp(&off(b)))?;
        Some(TappedLabel {
            kind: c.kind,
            text: c.text.clone(),
            pos: hit.world,
            feature_id: c.feature_id,
        })
    }

    /// Feature ids of the fuel stations among the cached tiles of the shown
    /// style (sorted, unique, no positions). The viewer's sample prices use
    /// them; ids of tiles no longer visible may linger until evicted.
    pub fn fuel_feature_ids(&self) -> Vec<u64> {
        let Some(shown) = self.shown else {
            return Vec::new();
        };
        let mut ids: Vec<u64> = self
            .cache
            .iter()
            .filter(|(k, _)| k.generation == shown.generation)
            .flat_map(|(_, t)| t.labels.iter())
            .filter(|c| matches!(c.kind, LabelKind::Poi(PoiClass::Fuel)))
            .filter_map(|c| c.feature_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Sprites drawn after the placed labels, for reference images.
    #[doc(hidden)]
    pub fn set_test_sprites(&mut self, sprites: Vec<Sprite>) {
        self.test_sprites = sprites;
    }

    /// The target format given to [`MapRenderer::new`].
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Sets how long a style switch waits for the new tiles before showing
    /// the new style anyway (`None`: no limit). The default is
    /// [`STYLE_SWITCH_MAX_MS`].
    pub fn set_style_switch_timeout(&mut self, timeout: Option<Duration>) {
        self.switch_timeout = timeout;
    }

    /// Sets what is drawn above the map: ground lines in order (the last
    /// one is on top), then the haze, the labels, the position, the place
    /// pins, the destination pin, the puck and the route tags (see
    /// [`MapOverlay`]). Lines are re-tessellated in local px on every frame,
    /// markers in screen px.
    /// Labels keep clear of the lines with `avoid_labels`, by half the
    /// casing's width (or the line's, without casing).
    pub fn set_overlay(&mut self, overlay: MapOverlay) {
        self.keepouts.clear();
        self.keepout_half_logical.clear();
        for l in overlay.lines.iter().filter(|l| l.avoid_labels) {
            let half = l.casing.map_or(l.width_px, |c| c.width_px) / 2.0;
            self.keepout_half_logical.push(half);
            self.keepouts.push(Keepout {
                points: l.points.clone(),
                half_width_px: half,
            });
        }
        self.overlay = overlay;
    }

    /// Tessellates the ground and screen-space overlays for `camera` and
    /// uploads them with their uniforms (index counts 0 for nothing).
    fn prepare_overlays(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        camera: &Camera,
        background: Rgba,
        srgb: bool,
    ) -> OverlayDraws {
        let ground = if self.overlay.lines.is_empty() {
            0
        } else {
            let mesh = tessellate_overlay(&self.overlay.lines, camera);
            FrameBuffers::upload(
                &mut self.ground,
                device,
                queue,
                &mesh,
                "brumie ground overlay",
            )
        };
        if ground > 0 {
            let m = camera.local_to_clip().map(|c| c.map(|v| v as f32));
            let u = DrawUniform::new(m, NO_CLIP, srgb);
            queue.write_buffer(
                &self.uniforms,
                self.uniform_stride * GROUND_SLOT,
                bytemuck::bytes_of(&u),
            );
        }
        let mut mesh = screen_mesh(camera, background);
        let haze = mesh.indices.len() as u32;
        let mut markers = [[0.0; 4]; DRAWN_MARKERS];
        let mut marker_count = 0;
        let nav = self.overlay.nav_color;
        if let Some(p) = self.overlay.position {
            overlay::append(&mut mesh, overlay::position_mesh(camera, p, nav));
        }
        overlay::append(
            &mut mesh,
            overlay::place_pins_mesh(camera, &self.overlay.pins),
        );
        let pin = self.overlay.pin.map(|p| overlay::pin_mesh(camera, p, nav));
        let puck = self
            .overlay
            .puck
            .map(|p| overlay::puck_mesh(camera, p, nav));
        for m in [pin, puck].into_iter().flatten() {
            if let Some(b) = mesh_bounds(&m) {
                markers[marker_count] = b;
                marker_count += 1;
            }
            overlay::append(&mut mesh, m);
        }
        let screen = FrameBuffers::upload(
            &mut self.screen,
            device,
            queue,
            &mesh,
            "brumie screen overlay",
        );
        if screen > 0 {
            let u = DrawUniform::new(screen_to_clip(camera.width, camera.height), NO_CLIP, srgb);
            queue.write_buffer(
                &self.uniforms,
                self.uniform_stride * SCREEN_SLOT,
                bytemuck::bytes_of(&u),
            );
        }
        OverlayDraws {
            ground,
            haze: haze.min(screen),
            screen,
            markers,
            marker_count,
        }
    }

    /// Lays out the route tags of the overlay for `camera`; none without an
    /// atlas.
    fn layout_tags(&mut self, camera: &Camera) {
        self.tag_sprites.clear();
        let Some(atlas) = self.text.atlas() else {
            return;
        };
        let paint = TextPaint {
            size_px: TAG_TEXT_PX,
            weight: FontWeight::Bold,
            ..self.label_palette.price_text
        };
        let scale = camera.effective_pixel_ratio() as f32;
        for tag in &self.overlay.tags {
            if let Some(at) = camera.world_to_screen(tag.pos) {
                layout_tag(
                    atlas,
                    &paint,
                    &tag.text,
                    at,
                    scale,
                    tag.fill,
                    tag.ink,
                    &mut self.tag_sprites,
                );
            }
        }
    }

    /// (Re)creates the multisampled color target when the size changes.
    fn ensure_msaa(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        if self.msaa.as_ref().is_none_or(|m| m.size != size) {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("brumie msaa"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: SAMPLE_COUNT,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            self.msaa = Some(Msaa {
                view: tex.create_view(&Default::default()),
                size,
            });
        }
    }

    /// Uploads a prepared mesh. `None` if the mesh does not fit the device's
    /// buffer limits.
    fn upload(device: &wgpu::Device, mesh: &TileMesh) -> Option<GpuTile> {
        // The tessellation budget keeps meshes far below these limits, but an
        // over-limit buffer would raise a wgpu validation error, which panics
        // by default: skip the tile instead.
        let index_count = u32::try_from(mesh.indices.len()).ok()?;
        if !fits_in_buffers(
            mesh.vertices.len(),
            mesh.indices.len(),
            device.limits().max_buffer_size,
        ) {
            return None;
        }
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("brumie tile vertices"),
            contents: bytemuck::cast_slice(&mesh.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("brumie tile indices"),
            contents: bytemuck::cast_slice(&mesh.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        Some(GpuTile {
            vertices,
            indices,
            index_count,
        })
    }

    /// True when a prepared tile waits in `prep` to be uploaded.
    pub fn has_ready_tiles(&self, prep: &TilePrep) -> bool {
        prep.has_results()
    }

    /// Draws one frame into `target`, which must be `camera.width` ×
    /// `camera.height` pixels in the format given to [`MapRenderer::new`].
    ///
    /// With [`TileFeed::Inline`], prepares (decodes, tessellates, uploads) at
    /// most `max_new_tiles` uncached tiles, the most central first. With
    /// [`TileFeed::Worker`], uploads the tiles the worker finished (within
    /// [`UPLOAD_BUDGET_MS`]) and asks it for the visible ones still missing.
    /// The visible tiles that are not cached yet are counted in
    /// [`RenderOutcome::pending_tiles`] and drawn this frame from cached
    /// meshes of the same area at another zoom (same tile at another style
    /// zoom, an ancestor, or children of the same style generation) where
    /// there are some.
    ///
    /// Once an atlas is set, the label candidates of the tiles drawn (an
    /// ancestor standing in gives only those inside the requested tile)
    /// are placed every frame, clear of the `avoid_labels` lines and the
    /// markers, and drawn above the haze. While a label fades,
    /// [`RenderOutcome::labels_animating`] asks for another frame.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        camera: &Camera,
        style: &Style,
        feed: TileFeed<'_>,
    ) -> RenderOutcome {
        if camera.width == 0 || camera.height == 0 {
            return RenderOutcome::default();
        }
        let pixel_ratio = camera.effective_pixel_ratio() as f32;
        let generation = self.style.update(style, pixel_ratio);
        let zs = style_zoom(camera.zoom);
        let (lo, hi) = match &feed {
            TileFeed::Inline { source, .. } => source.zoom_range(),
            TileFeed::Worker(prep) => prep.zoom_range(),
        };
        let requests = camera.visible_tiles(lo, hi);
        let (w, h) = (camera.width, camera.height);
        let srgb = self.format != self.format.remove_srgb_suffix();

        let mut pending_tiles = 0;
        let mut uploaded_tiles = 0;
        match feed {
            TileFeed::Inline {
                source,
                max_new_tiles,
            } => {
                // Prepare missing tiles, at most `max_new_tiles` of them.
                // `requests` is sorted nearest the camera first (smallest
                // depth), so the budget goes to the nearest tiles; the rest
                // wait for later frames. Visible tiles are never evicted by
                // stand-ins: those are only kept alive (touched) while
                // visible tiles plus stand-ins fit in the cache.
                let mut budget = max_new_tiles;
                for req in &requests {
                    let key = CacheKey {
                        tile: req.source,
                        generation,
                        style_zoom: zs,
                    };
                    if self.cache.get(&key).is_none() {
                        if budget == 0 {
                            pending_tiles += 1;
                            continue;
                        }
                        budget -= 1;
                        let built = prep::build_tile(source, req.source, style, zs, pixel_ratio);
                        let gpu = built.mesh.and_then(|m| Self::upload(device, &m));
                        let labels = built.labels;
                        self.cache.insert(key, CachedTile { gpu, labels });
                        uploaded_tiles += 1;
                    }
                }
            }
            TileFeed::Worker(prep) => {
                // Upload what is ready until the time budget is spent. Only
                // tiles that are visible now, in the current style, go into
                // the cache: anything else would evict a visible tile.
                let started = Instant::now();
                let budget = Duration::from_secs_f64(UPLOAD_BUDGET_MS / 1000.0);
                while let Some(done) = prep.try_recv() {
                    let wanted = done.key.generation == generation
                        && done.key.style_zoom == zs
                        && requests.iter().any(|r| r.source == done.key.tile);
                    if wanted {
                        let gpu = done.mesh.and_then(|m| Self::upload(device, &m));
                        let labels = done.labels;
                        self.cache.insert(done.key, CachedTile { gpu, labels });
                        uploaded_tiles += 1;
                    }
                    if started.elapsed() >= budget {
                        break;
                    }
                }
                // Ask for every visible tile still missing, nearest first.
                let mut jobs = Vec::new();
                for req in &requests {
                    let key = CacheKey {
                        tile: req.source,
                        generation,
                        style_zoom: zs,
                    };
                    if self.cache.get(&key).is_none() {
                        pending_tiles += 1;
                        if let Some(style) = self.style.current() {
                            jobs.push(PrepJob {
                                key,
                                style,
                                pixel_ratio,
                            });
                        }
                    }
                }
                let keys: Vec<CacheKey> = jobs.iter().map(|j| j.key).collect();
                if keys != self.last_wanted {
                    prep.want(jobs);
                    self.last_wanted = keys;
                }
            }
        }

        // Per-tile transforms and clip rects. In Plan 1 `source == draw`;
        // the mesh is in source-tile units placed at the draw tile. A visible
        // tile that is not prepared yet is filled, clipped to its own area,
        // with cached meshes of another zoom (see `fallback_tiles`), so a
        // whole-zoom crossing under a tile budget leaves no empty squares.
        // With an unlimited budget no tile is pending and nothing changes.
        // Clipping happens in the fragment shader, in mesh units, so it
        // follows the tile through any bearing and pitch.
        //
        // Style switch: after a style (or pixel ratio) change the previous
        // generation stays on screen, background included, until every
        // visible tile has a mesh of the new one (or the timeout passed), then
        // the new one shows everywhere in one frame.
        let shown = self.shown_generation(generation, style, &requests, zs);
        let (draw_gen, background) = (shown.generation, shown.background);
        let mut draws: Vec<(CacheKey, u32)> = Vec::with_capacity(MAX_VISIBLE_TILES);
        // At most one per request plus one per draw, so bounded by twice
        // `MAX_VISIBLE_TILES`.
        let mut label_sources: Vec<LabelSource> = Vec::with_capacity(requests.len());
        let mut kept_stand_ins = 0;
        self.staging.clear();
        let extent = f64::from(MESH_EXTENT);
        for (i, req) in requests.iter().enumerate() {
            let key = CacheKey {
                tile: req.source,
                generation: draw_gen,
                style_zoom: zs,
            };
            let meshes = match self.cache.peek(&key) {
                Some(t) => {
                    // A tile's own labels count even when it has no mesh.
                    label_sources.push(LabelSource {
                        mesh: key,
                        request: req.draw,
                    });
                    if t.gpu.is_none() {
                        continue;
                    }
                    [Some(key), None, None, None]
                }
                // Fallbacks assume `source == draw`, true until world copies.
                None if req.draw == req.source => {
                    fallback_tiles(&self.cache, |t| t.gpu.is_some(), req.source, draw_gen, zs)
                }
                None => continue,
            };
            // One uniform slot stays free for each later visible tile, so
            // fallbacks never push a prepared tile out of the frame.
            let reserved = requests.len() - i - 1;
            for mesh in meshes.into_iter().flatten() {
                if draws.len() + reserved >= MAX_VISIBLE_TILES {
                    break;
                }
                let clip = stand_in_clip(mesh.tile, req.draw);
                if clip[2] <= clip[0] || clip[3] <= clip[1] {
                    continue;
                }
                let u = DrawUniform::new(camera.tile_clip_matrix(mesh.tile, extent), clip, srgb);
                let offset = self.staging.len() as u32;
                self.staging.extend_from_slice(bytemuck::bytes_of(&u));
                self.staging
                    .resize(offset as usize + self.uniform_stride as usize, 0);
                // A stand-in drawn is a stand-in worth keeping, unless that
                // would make it more recent than a visible tile and let an
                // insert evict one of those.
                if requests.len() + kept_stand_ins < MAX_CACHED_TILES {
                    self.cache.touch(&mesh);
                    kept_stand_ins += 1;
                }
                draws.push((mesh, offset));
                if mesh != key {
                    label_sources.push(LabelSource {
                        mesh,
                        request: req.draw,
                    });
                }
            }
        }
        if !self.staging.is_empty() {
            queue.write_buffer(&self.uniforms, 0, &self.staging);
        }

        let overlays = self.prepare_overlays(device, queue, camera, background, srgb);
        let (ground_indices, haze_indices, screen_indices) =
            (overlays.ground, overlays.haze, overlays.screen);

        // Labels: the candidates of every drawn tile, nearest tile first,
        // placed against the route and the markers. Without an atlas
        // nothing is placed.
        self.layout_tags(camera);
        let dt_s = self.label_dt();
        let fade_s = self.label_fade.as_secs_f32();
        let mut labels_animating = false;
        let mut label_micros = 0u32;
        let placed: &[Sprite] = match self.text.atlas().cloned() {
            None => &[],
            Some(atlas) => {
                for (k, half) in self.keepouts.iter_mut().zip(&self.keepout_half_logical) {
                    k.half_width_px = half * pixel_ratio;
                }
                let stand_in = |s: &LabelSource| s.mesh.tile.z < s.request.z;
                // An ancestor's candidates outside the requested tile belong
                // to the neighbouring requests: keep only those inside.
                let clipped: Vec<Vec<LabelCandidate>> = label_sources
                    .iter()
                    .filter(|s| stand_in(s))
                    .map(|s| {
                        self.cache.peek(&s.mesh).map_or_else(Vec::new, |t| {
                            labels_inside(&t.labels, s.request).cloned().collect()
                        })
                    })
                    .collect();
                let mut clipped = clipped.iter();
                let tiles: Vec<&[LabelCandidate]> = label_sources
                    .iter()
                    .filter_map(|s| {
                        if stand_in(s) {
                            clipped.next().map(Vec::as_slice)
                        } else {
                            self.cache.peek(&s.mesh).map(|t| t.labels.as_slice())
                        }
                    })
                    .collect();
                let input = PlaceInput {
                    camera,
                    atlas: &atlas,
                    palette: &self.label_palette,
                    detail: self.label_detail,
                    tiles: &tiles,
                    route: &self.keepouts,
                    markers: &overlays.markers[..overlays.marker_count],
                    covered: &self.covered,
                    destination: self.overlay.pin,
                    prices: &self.prices,
                    dt_s,
                    fade_s,
                };
                let placing = Instant::now();
                let sprites = self.placer.place(&input);
                label_micros = u32::try_from(placing.elapsed().as_micros()).unwrap_or(u32::MAX);
                // Every drawn label has sprites carrying its opacity, so this
                // is `Placer::animating`, plus labels just placed at opacity
                // 0 (no time passed yet), which also need another frame.
                labels_animating = fade_s > 0.0 && sprites.iter().any(|s| s.opacity < 1.0);
                sprites
            }
        };
        let (text_indices, tag_indices) = self.text.prepare(
            queue,
            &[placed, &self.test_sprites],
            &self.tag_sprites,
            screen_to_clip(w, h),
            srgb,
        );
        let clear = clear_color(background, srgb);
        self.ensure_msaa(device, (w, h));
        let msaa = &self.msaa.as_ref().expect("created above").view;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("brumie map frame"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("brumie map pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: msaa,
                    depth_slice: None,
                    resolve_target: Some(target),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            for (key, offset) in &draws {
                let Some(CachedTile {
                    gpu: Some(tile), ..
                }) = self.cache.peek(key)
                else {
                    continue;
                };
                pass.set_bind_group(0, &self.bind_group, &[*offset]);
                pass.set_vertex_buffer(0, tile.vertices.slice(..));
                pass.set_index_buffer(tile.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..tile.index_count, 0, 0..1);
            }
            // Ground overlays, the haze, labels, the markers, then the tags.
            let ground = (self.uniform_stride * GROUND_SLOT) as u32;
            let screen = (self.uniform_stride * SCREEN_SLOT) as u32;
            if let Some(b) = &self.ground {
                b.draw(&mut pass, &self.bind_group, ground, 0..ground_indices);
            }
            if let Some(b) = &self.screen {
                b.draw(&mut pass, &self.bind_group, screen, 0..haze_indices);
            }
            if text_indices > 0 {
                self.text.draw(&mut pass, 0..text_indices);
                pass.set_pipeline(&self.pipeline);
            }
            if let Some(b) = &self.screen {
                b.draw(
                    &mut pass,
                    &self.bind_group,
                    screen,
                    haze_indices..screen_indices,
                );
            }
            self.text
                .draw(&mut pass, text_indices..text_indices + tag_indices);
        }
        queue.submit([encoder.finish()]);
        self.label_sources = label_sources;
        RenderOutcome {
            pending_tiles,
            uploaded_tiles,
            labels_animating,
            label_micros,
        }
    }
}

/// The candidates of `labels` whose anchor lies in `tile`'s area.
fn labels_inside(labels: &[LabelCandidate], tile: TileId) -> impl Iterator<Item = &LabelCandidate> {
    let (o, s) = (tile_origin(tile), tile_size(tile.z));
    labels.iter().filter(move |c| {
        c.anchor()
            .is_some_and(|p| p.x >= o.x && p.x < o.x + s && p.y >= o.y && p.y < o.y + s)
    })
}

impl MapRenderer {
    /// The generation to draw this frame and its background. A new
    /// generation is adopted once every visible tile has a mesh of it, when
    /// the switch timed out, or when there is no old mesh to keep showing.
    fn shown_generation(
        &mut self,
        generation: u64,
        style: &Style,
        requests: &[brumie_core::view::TileRequest],
        zs: u8,
    ) -> Shown {
        let now = Instant::now();
        let mut shown = self.shown.unwrap_or(Shown {
            generation,
            background: style.background,
            lagging_since: None,
        });
        if shown.generation != generation {
            let since = *shown.lagging_since.get_or_insert(now);
            let timed_out = self
                .switch_timeout
                .is_some_and(|t| now.saturating_duration_since(since) >= t);
            let all_ready = requests.iter().all(|r| {
                let key = CacheKey {
                    tile: r.source,
                    generation,
                    style_zoom: zs,
                };
                self.cache.peek(&key).is_some()
            });
            let old_visible = self
                .cache
                .iter()
                .any(|(k, v)| k.generation == shown.generation && v.gpu.is_some());
            if timed_out || all_ready || !old_visible {
                shown = Shown {
                    generation,
                    background: style.background,
                    lagging_since: None,
                };
            }
        } else {
            shown.background = style.background;
        }
        if shown.generation == generation && self.label_palette != style.labels {
            self.label_palette = style.labels.clone();
        }
        self.shown = Some(shown);
        shown
    }
}

/// Cached meshes that can stand in for `tile` while it waits for the tile
/// budget, all of style `generation`: the same tile prepared at another
/// style zoom or, failing that, its nearest cached ancestor (the closest
/// tile zoom first, then the closest style zoom); with neither, its cached
/// children, up to four. Each is drawn clipped to `tile`'s area. Only reads
/// the cache, so it adds no memory and never changes what is evicted.
/// `has_mesh` tells cached values with something to draw.
fn fallback_tiles<V>(
    cache: &TileCache<V>,
    has_mesh: impl Fn(&V) -> bool,
    tile: TileId,
    generation: u64,
    zs: u8,
) -> [Option<CacheKey>; 4] {
    let usable = |k: &CacheKey, v: &V| k.generation == generation && has_mesh(v);
    let mut cover: Option<(CacheKey, (u8, u8))> = None;
    let mut children: [Option<(CacheKey, u8)>; 4] = [None; 4];
    for (k, v) in cache.iter() {
        if !usable(k, v) {
            continue;
        }
        let t = k.tile;
        let style_gap = k.style_zoom.abs_diff(zs);
        if t.z <= tile.z {
            let d = tile.z - t.z;
            if d < 32 && tile.x >> d == t.x && tile.y >> d == t.y {
                let score = (d, style_gap);
                if cover.is_none_or(|(_, best)| score < best) {
                    cover = Some((*k, score));
                }
            }
        } else if t.z == tile.z + 1 && t.x >> 1 == tile.x && t.y >> 1 == tile.y {
            let slot = &mut children[((t.x & 1) + 2 * (t.y & 1)) as usize];
            if slot.is_none_or(|(_, best)| style_gap < best) {
                *slot = Some((*k, style_gap));
            }
        }
    }
    if let Some((k, _)) = cover {
        return [Some(k), None, None, None];
    }
    children.map(|c| c.map(|(k, _)| k))
}

fn clear_color(c: Rgba, srgb: bool) -> wgpu::Color {
    let ch = |v: u8| {
        let f = f64::from(v) / 255.0;
        if srgb {
            if f <= 0.04045 {
                f / 12.92
            } else {
                ((f + 0.055) / 1.055).powf(2.4)
            }
        } else {
            f
        }
    };
    let [r, g, b, a] = c.0;
    wgpu::Color {
        r: ch(r),
        g: ch(g),
        b: ch(b),
        a: f64::from(a) / 255.0,
    }
}

/// Backend of the headless test device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadlessBackend {
    /// The CPU fallback adapter (lavapipe/llvmpipe on Linux) on Vulkan, so
    /// results do not depend on the host GPU. Used by the reference images.
    Vulkan,
    /// The default OpenGL adapter. GL implements some operations (such as
    /// MSAA resolves) differently, so a few tests also run there.
    Gl,
}

/// A headless device on `backend`. `None` if there is none.
fn headless_device(backend: HeadlessBackend) -> Option<(wgpu::Device, wgpu::Queue)> {
    let (backends, force_fallback_adapter) = match backend {
        HeadlessBackend::Vulkan => (wgpu::Backends::VULKAN, true),
        HeadlessBackend::Gl => (wgpu::Backends::GL, false),
    };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::None,
        force_fallback_adapter,
        ..Default::default()
    }))
    .ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("brumie headless"),
        ..Default::default()
    }))
    .ok()
}

type SharedDevice = OnceLock<Option<Mutex<(wgpu::Device, wgpu::Queue)>>>;

/// One headless device per backend and process, used by one caller at a
/// time: lavapipe was seen to crash (SIGSEGV, about 1 run in 20) when
/// parallel tests each created their own Vulkan instance and device.
static HEADLESS_VULKAN: SharedDevice = OnceLock::new();
static HEADLESS_GL: SharedDevice = OnceLock::new();

/// Test helper: renders one frame with the headless Vulkan fallback device
/// and returns it as tightly packed RGBA8 (`width * height * 4` bytes).
/// `None` if no adapter is available.
pub fn render_to_rgba(camera: &Camera, style: &Style, source: &dyn TileSource) -> Option<Vec<u8>> {
    render_to_rgba_on(HeadlessBackend::Vulkan, camera, style, source)
}

/// [`render_to_rgba`] with an overlay drawn above the map.
pub fn render_to_rgba_with_overlay(
    camera: &Camera,
    style: &Style,
    source: &dyn TileSource,
    overlay: MapOverlay,
) -> Option<Vec<u8>> {
    render_headless(HeadlessBackend::Vulkan, camera, style, source, overlay)
}

/// [`render_to_rgba`] on a chosen backend. The target starts zeroed
/// (transparent black), so pixels the frame never wrote have alpha 0.
pub fn render_to_rgba_on(
    backend: HeadlessBackend,
    camera: &Camera,
    style: &Style,
    source: &dyn TileSource,
) -> Option<Vec<u8>> {
    render_headless(backend, camera, style, source, MapOverlay::default())
}

/// [`render_to_rgba`] with `atlas` set and `sprites` given to
/// [`MapRenderer::set_test_sprites`].
pub fn render_to_rgba_with_sprites(
    camera: &Camera,
    style: &Style,
    source: &dyn TileSource,
    atlas: Arc<GlyphAtlas>,
    sprites: Vec<Sprite>,
) -> Option<Vec<u8>> {
    let labels = Some(HeadlessLabels {
        atlas,
        sprites,
        detail: Detail::Browsing,
        prices: PriceTags::default(),
        covered: Vec::new(),
    });
    render_headless_with(
        HeadlessBackend::Vulkan,
        camera,
        style,
        source,
        MapOverlay::default(),
        labels,
    )
}

/// [`render_to_rgba`] with `overlay`, `atlas` set and labels placed at
/// `detail` with `prices`, fades off (one frame shows the settled labels).
pub fn render_to_rgba_with_labels(
    camera: &Camera,
    style: &Style,
    source: &dyn TileSource,
    overlay: MapOverlay,
    atlas: Arc<GlyphAtlas>,
    detail: Detail,
    prices: PriceTags,
) -> Option<Vec<u8>> {
    render_to_rgba_with_covered_labels(camera, style, source, overlay, atlas, detail, prices, &[])
}

/// [`render_to_rgba_with_labels`] with `covered` given to
/// [`MapRenderer::set_covered_boxes`].
#[allow(clippy::too_many_arguments)]
pub fn render_to_rgba_with_covered_labels(
    camera: &Camera,
    style: &Style,
    source: &dyn TileSource,
    overlay: MapOverlay,
    atlas: Arc<GlyphAtlas>,
    detail: Detail,
    prices: PriceTags,
    covered: &[[f32; 4]],
) -> Option<Vec<u8>> {
    let labels = Some(HeadlessLabels {
        atlas,
        sprites: Vec::new(),
        detail,
        prices,
        covered: covered.to_vec(),
    });
    render_headless_with(
        HeadlessBackend::Vulkan,
        camera,
        style,
        source,
        overlay,
        labels,
    )
}

/// Label settings of a headless frame.
struct HeadlessLabels {
    atlas: Arc<GlyphAtlas>,
    /// Given to [`MapRenderer::set_test_sprites`].
    sprites: Vec<Sprite>,
    detail: Detail,
    prices: PriceTags,
    /// Given to [`MapRenderer::set_covered_boxes`].
    covered: Vec<[f32; 4]>,
}

fn render_headless(
    backend: HeadlessBackend,
    camera: &Camera,
    style: &Style,
    source: &dyn TileSource,
    overlay: MapOverlay,
) -> Option<Vec<u8>> {
    render_headless_with(backend, camera, style, source, overlay, None)
}

fn render_headless_with(
    backend: HeadlessBackend,
    camera: &Camera,
    style: &Style,
    source: &dyn TileSource,
    overlay: MapOverlay,
    labels: Option<HeadlessLabels>,
) -> Option<Vec<u8>> {
    with_headless_device(backend, |device, queue| {
        let target = HeadlessTarget::new(device, camera);
        let mut renderer = MapRenderer::new(device, HeadlessTarget::FORMAT);
        renderer.set_style_switch_timeout(None);
        renderer.set_overlay(overlay);
        if let Some(l) = labels {
            renderer.set_atlas(device, queue, l.atlas);
            renderer.set_test_sprites(l.sprites);
            renderer.set_label_detail(l.detail);
            renderer.set_price_tags(l.prices);
            renderer.set_label_fade(Duration::ZERO);
            renderer.set_covered_boxes(&l.covered);
        }
        renderer.render(
            device,
            queue,
            &target.view,
            &target.camera,
            style,
            TileFeed::Inline {
                source,
                max_new_tiles: usize::MAX,
            },
        );
        target.read(device, queue)
    })
}

/// One frame of [`render_budgeted_frames`].
pub struct BudgetedFrame {
    /// [`RenderOutcome::pending_tiles`] of this frame.
    pub pending_tiles: usize,
    /// The frame as tightly packed RGBA8.
    pub rgba: Vec<u8>,
}

/// Test helper: renders frames of one camera with one renderer on the
/// headless Vulkan fallback device, preparing at most `max_new_tiles` tiles
/// per frame, until no tile is pending or `max_frames` frames were drawn.
/// `None` if no adapter is available.
pub fn render_budgeted_frames(
    camera: &Camera,
    style: &Style,
    source: &dyn TileSource,
    max_new_tiles: usize,
    max_frames: usize,
) -> Option<Vec<BudgetedFrame>> {
    with_headless_device(HeadlessBackend::Vulkan, |device, queue| {
        let target = HeadlessTarget::new(device, camera);
        let mut renderer = MapRenderer::new(device, HeadlessTarget::FORMAT);
        renderer.set_style_switch_timeout(None);
        let mut frames = Vec::new();
        while frames.len() < max_frames {
            let outcome = renderer.render(
                device,
                queue,
                &target.view,
                &target.camera,
                style,
                TileFeed::Inline {
                    source,
                    max_new_tiles,
                },
            );
            frames.push(BudgetedFrame {
                pending_tiles: outcome.pending_tiles,
                rgba: target.read(device, queue),
            });
            if outcome.pending_tiles == 0 {
                break;
            }
        }
        frames
    })
}

/// Test helper: renders frames of one camera with a worker-fed renderer on
/// the headless Vulkan fallback device until no tile is pending (at most
/// `max_frames` frames, 1 ms apart) and returns the last frame. `None` if no
/// adapter is available or tiles are still pending after `max_frames`.
pub fn render_worker_frames(
    camera: &Camera,
    style: &Style,
    source: Arc<dyn TileSource + Send + Sync>,
    max_frames: usize,
) -> Option<Vec<u8>> {
    with_headless_device(HeadlessBackend::Vulkan, |device, queue| {
        let target = HeadlessTarget::new(device, camera);
        let mut renderer = MapRenderer::new(device, HeadlessTarget::FORMAT);
        renderer.set_style_switch_timeout(None);
        let prep = TilePrep::spawn(source, Arc::new(|| {}));
        for _ in 0..max_frames {
            let outcome = renderer.render(
                device,
                queue,
                &target.view,
                &target.camera,
                style,
                TileFeed::Worker(&prep),
            );
            if outcome.pending_tiles == 0 {
                return Some(target.read(device, queue));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    })?
}

/// Test helper: renders one frame per `(camera, max_new_tiles)` step with
/// one renderer (so its tile cache carries over between steps) on the
/// headless Vulkan fallback device. Every camera is resized to the first
/// one's size. `None` if no adapter is available.
pub fn render_frame_sequence(
    steps: &[(Camera, usize)],
    style: &Style,
    source: &dyn TileSource,
) -> Option<Vec<BudgetedFrame>> {
    let steps: Vec<(Camera, usize, Style)> =
        steps.iter().map(|(c, n)| (*c, *n, style.clone())).collect();
    render_styled_frame_sequence(&steps, source)
}

/// [`render_frame_sequence`] with a style per step. The style switch never
/// times out, so the frames do not depend on wall time.
pub fn render_styled_frame_sequence(
    steps: &[(Camera, usize, Style)],
    source: &dyn TileSource,
) -> Option<Vec<BudgetedFrame>> {
    let first = steps.first()?.0;
    with_headless_device(HeadlessBackend::Vulkan, |device, queue| {
        let target = HeadlessTarget::new(device, &first);
        let mut renderer = MapRenderer::new(device, HeadlessTarget::FORMAT);
        renderer.set_style_switch_timeout(None);
        let mut frames = Vec::with_capacity(steps.len());
        for (camera, max_new_tiles, style) in steps {
            let camera = Camera {
                width: target.camera.width,
                height: target.camera.height,
                ..*camera
            };
            let outcome = renderer.render(
                device,
                queue,
                &target.view,
                &camera,
                style,
                TileFeed::Inline {
                    source,
                    max_new_tiles: *max_new_tiles,
                },
            );
            frames.push(BudgetedFrame {
                pending_tiles: outcome.pending_tiles,
                rgba: target.read(device, queue),
            });
        }
        frames
    })
}

/// Runs `f` with the shared headless device of `backend`. `None` if there is
/// no such device.
fn with_headless_device<T>(
    backend: HeadlessBackend,
    f: impl FnOnce(&wgpu::Device, &wgpu::Queue) -> T,
) -> Option<T> {
    let cell = match backend {
        HeadlessBackend::Vulkan => &HEADLESS_VULKAN,
        HeadlessBackend::Gl => &HEADLESS_GL,
    };
    let shared = cell
        .get_or_init(|| headless_device(backend).map(Mutex::new))
        .as_ref()?;
    let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&guard.0, &guard.1))
}

/// An offscreen RGBA8 target the size of a camera (at least 1 × 1).
struct HeadlessTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// The camera resized to the target.
    camera: Camera,
}

impl HeadlessTarget {
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

    fn new(device: &wgpu::Device, camera: &Camera) -> Self {
        let (w, h) = (camera.width.max(1), camera.height.max(1));
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("brumie headless target"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        HeadlessTarget {
            texture,
            view,
            camera: Camera {
                width: w,
                height: h,
                ..*camera
            },
        }
    }

    /// Copies the target back as tightly packed RGBA8.
    fn read(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<u8> {
        let (w, h) = (self.camera.width, self.camera.height);
        let row = w * 4;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("brumie readback"),
            size: u64::from(padded) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map readback buffer"));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("wait for GPU");
        let data = slice.get_mapped_range().expect("mapped readback");
        let mut out = Vec::with_capacity((row * h) as usize);
        for r in 0..h as usize {
            let start = r * padded as usize;
            out.extend_from_slice(&data[start..start + row as usize]);
        }
        drop(data);
        readback.unmap();
        out
    }
}

#[cfg(test)]
mod label_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_generation_bumps_only_on_change() {
        let mut g = StyleGeneration::default();
        let day = Style::day();
        assert_eq!(g.update(&day, 1.0), 0);
        assert_eq!(g.update(&Style::day(), 1.0), 0);
        assert_eq!(g.update(&Style::night(), 1.0), 1);
        assert_eq!(g.update(&Style::night(), 1.0), 1);
        assert_eq!(g.update(&day, 1.0), 2);
        // A new pixel ratio is a new generation too.
        assert_eq!(g.update(&day, 3.0), 3);
        assert_eq!(g.update(&day, 3.0), 3);
    }

    #[test]
    fn buffers_over_the_device_limit_are_refused() {
        let max = 256 << 20;
        let v = core::mem::size_of::<Vertex>();
        assert!(fits_in_buffers(max as usize / v, max as usize / 4, max));
        assert!(!fits_in_buffers(max as usize / v + 1, 6, max));
        assert!(!fits_in_buffers(3, max as usize / 4 + 1, max));
        assert!(!fits_in_buffers(usize::MAX, 6, u64::MAX));
        // A full vertex budget fits wgpu's default limit with room to spare.
        assert!(fits_in_buffers(
            tessellate::TILE_VERTEX_BUDGET,
            6 * tessellate::TILE_VERTEX_BUDGET,
            max
        ));
    }

    fn ck(z: u8, x: u32, y: u32, generation: u64, style_zoom: u8) -> CacheKey {
        CacheKey {
            tile: TileId { z, x, y },
            generation,
            style_zoom,
        }
    }

    #[test]
    fn fallback_prefers_same_tile_then_nearest_ancestor() {
        let t = TileId {
            z: 14,
            x: 8330,
            y: 5860,
        };
        let mut c: TileCache<Option<()>> = TileCache::new();
        c.insert(ck(12, 8330 >> 2, 5860 >> 2, 0, 12), Some(()));
        c.insert(ck(13, 8330 >> 1, 5860 >> 1, 0, 13), Some(()));
        // Another style generation and an empty tile never stand in.
        c.insert(ck(14, 8330, 5860, 1, 15), Some(()));
        c.insert(ck(14, 8330, 5860, 0, 17), None);
        assert_eq!(
            fallback_tiles(&c, Option::is_some, t, 0, 14),
            [Some(ck(13, 4165, 2930, 0, 13)), None, None, None]
        );
        // The same tile at another style zoom wins; the closest style zoom first.
        c.insert(ck(14, 8330, 5860, 0, 12), Some(()));
        c.insert(ck(14, 8330, 5860, 0, 15), Some(()));
        assert_eq!(
            fallback_tiles(&c, Option::is_some, t, 0, 14),
            [Some(ck(14, 8330, 5860, 0, 15)), None, None, None]
        );
    }

    #[test]
    fn fallback_uses_children_without_a_cover() {
        let t = TileId {
            z: 13,
            x: 4165,
            y: 2930,
        };
        let mut c: TileCache<Option<()>> = TileCache::new();
        c.insert(ck(14, 8330, 5860, 0, 14), Some(()));
        c.insert(ck(14, 8331, 5861, 0, 14), Some(()));
        c.insert(ck(14, 8331, 5861, 0, 15), Some(()));
        // Not a child of `t`, and a grandchild: both ignored.
        c.insert(ck(14, 8332, 5860, 0, 14), Some(()));
        c.insert(ck(15, 16660, 11720, 0, 15), Some(()));
        assert_eq!(
            fallback_tiles(&c, Option::is_some, t, 0, 13),
            [
                Some(ck(14, 8330, 5860, 0, 14)),
                None,
                None,
                Some(ck(14, 8331, 5861, 0, 14)),
            ]
        );
        assert_eq!(fallback_tiles(&c, Option::is_some, t, 1, 13), [None; 4]);
    }

    #[test]
    fn stand_in_clips_to_the_requested_tile() {
        let t = |z, x, y| TileId { z, x, y };
        let e = MESH_EXTENT;
        // Its own mesh: the whole extent.
        assert_eq!(stand_in_clip(t(14, 5, 9), t(14, 5, 9)), [0.0, 0.0, e, e]);
        // An ancestor two levels up: the requested quarter of a quarter.
        assert_eq!(
            stand_in_clip(t(12, 1, 2), t(14, 5, 9)),
            [e / 4.0, e / 4.0, e / 2.0, e / 2.0]
        );
        // A child: the request covers it whole, kept to its own extent.
        assert_eq!(stand_in_clip(t(15, 11, 18), t(14, 5, 9)), [0.0, 0.0, e, e]);
    }

    #[test]
    fn haze_only_when_tilted() {
        let camera = Camera {
            center: brumie_core::geo::WorldPoint { x: 0.5, y: 0.5 },
            zoom: 14.0,
            width: 200,
            height: 100,
            pixel_ratio: 1.0,
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        };
        let bg = Rgba([10, 20, 30, 255]);
        assert!(screen_mesh(&camera, bg).indices.is_empty());
        let tilted = Camera {
            pitch_deg: 30.0,
            ..camera
        };
        let mesh = screen_mesh(&tilted, bg);
        assert_eq!(mesh.indices.len(), 6);
        for v in &mesh.vertices {
            let expected = if v.pos[1] == 0.0 { 128 } else { 0 };
            assert_eq!(v.color, [10, 20, 30, expected]);
            assert!(v.pos[1] == 0.0 || (v.pos[1] - 100.0 * HAZE_HEIGHT).abs() < 1e-4);
        }
        let steepest = Camera {
            pitch_deg: 89.0,
            ..camera
        };
        assert_eq!(screen_mesh(&steepest, bg).vertices[0].color[3], 255);
    }

    #[test]
    fn style_zoom_is_floor_clamped() {
        assert_eq!(style_zoom(15.9), 15);
        assert_eq!(style_zoom(-3.0), 0);
        assert_eq!(style_zoom(42.0), 20);
        assert_eq!(style_zoom(f64::NAN), 0);
        assert_eq!(style_zoom(f64::INFINITY), 20);
    }
}
