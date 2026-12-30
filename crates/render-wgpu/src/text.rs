// SPDX-License-Identifier: GPL-3.0-or-later
//! Label sprites: SDF glyphs and icons from the pack's glyph atlas, drawn as
//! rotated screen-space quads in the map pass.
//!
//! Buffers are sized once for [`MAX_PLACED_SPRITES`]; the atlas texture is
//! uploaded once per [`TextPass::set_atlas`]. Without an atlas nothing is
//! drawn.

use brumie_core::atlas::{GlyphAtlas, SDF_SPREAD_PX};
use brumie_core::labels::{MAX_PLACED_SPRITES, Sprite};
use std::sync::Arc;

/// SDF value on the glyph edge (the atlas stores 128 there).
const EDGE: f32 = 128.0 / 255.0;
/// SDF units per atlas px of distance: the atlas stores
/// `128 + d × 127 / SDF_SPREAD_PX` for a distance `d` in atlas px.
const UNITS_PER_ATLAS_PX: f32 = 127.0 / (255.0 * SDF_SPREAD_PX as f32);

const VERTICES_PER_SPRITE: usize = 4;
const INDICES_PER_SPRITE: usize = 6;

/// One sprite corner.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct TextVertex {
    /// Screen px, y down.
    pos: [f32; 2],
    /// Normalized atlas coordinates.
    uv: [f32; 2],
    fill: [u8; 4],
    halo: [u8; 4],
    /// SDF value of the halo's outer edge, then the sprite's opacity.
    params: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TextUniform {
    /// Column-major screen px to clip matrix, columns padded to vec4.
    m: [[f32; 4]; 3],
    srgb_target: f32,
    _pad: [f32; 3],
}

/// The corners of a `size` box centered on `center`, rotated by
/// `rotation_rad` clockwise on a y-down screen, in the order top left, top
/// right, bottom right, bottom left (before rotation).
pub(crate) fn quad_corners(center: [f32; 2], size: [f32; 2], rotation_rad: f32) -> [[f32; 2]; 4] {
    let (s, c) = rotation_rad.sin_cos();
    let (hw, hh) = (size[0] / 2.0, size[1] / 2.0);
    [[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]]
        .map(|[x, y]| [center[0] + c * x - s * y, center[1] + s * x + c * y])
}

/// SDF value of the halo's outer edge for a sprite: `halo_px` screen px
/// outside the glyph edge. Screen px per atlas px comes from the height,
/// which every sprite scales uniformly (the pill middle is stretched in x
/// only). Clamped to the spread the atlas encodes.
pub(crate) fn halo_threshold(sprite: &Sprite) -> f32 {
    let px_per_atlas_px = sprite.size[1] / f32::from(sprite.uv.h.max(1));
    let has_halo = px_per_atlas_px > 0.0 && sprite.halo_px > 0.0;
    if !has_halo {
        return EDGE;
    }
    let halo_atlas_px = sprite.halo_px / px_per_atlas_px;
    (EDGE - halo_atlas_px * UNITS_PER_ATLAS_PX).max(0.0)
}

/// Appends the 4 vertices of `sprite` to `out`. Atlas size in px.
fn push_sprite(out: &mut Vec<TextVertex>, sprite: &Sprite, atlas: (u16, u16)) {
    let (aw, ah) = (f32::from(atlas.0), f32::from(atlas.1));
    let r = sprite.uv;
    let (u0, v0) = (f32::from(r.x) / aw, f32::from(r.y) / ah);
    let (u1, v1) = (f32::from(r.x + r.w) / aw, f32::from(r.y + r.h) / ah);
    let uvs = [[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
    let params = [halo_threshold(sprite), sprite.opacity.clamp(0.0, 1.0)];
    let corners = quad_corners(sprite.center, sprite.size, sprite.rotation_rad);
    for (pos, uv) in corners.into_iter().zip(uvs) {
        out.push(TextVertex {
            pos,
            uv,
            fill: sprite.fill.0,
            halo: sprite.halo.0,
            params,
        });
    }
}

/// Whether `sprite` draws anything and fits in an atlas of `atlas` px.
fn drawable(sprite: &Sprite, atlas: (u16, u16)) -> bool {
    let r = sprite.uv;
    r.w > 0
        && r.h > 0
        && u32::from(r.x) + u32::from(r.w) <= u32::from(atlas.0)
        && u32::from(r.y) + u32::from(r.h) <= u32::from(atlas.1)
        && sprite.opacity > 0.0
        && sprite.size.iter().all(|v| v.is_finite() && *v > 0.0)
        && sprite.center.iter().all(|v| v.is_finite())
        && sprite.rotation_rad.is_finite()
}

struct Atlas {
    atlas: Arc<GlyphAtlas>,
    bind_group: wgpu::BindGroup,
}

/// The label pipeline and its buffers.
pub(crate) struct TextPass {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    atlas: Option<Atlas>,
    /// Reused per frame, at most [`MAX_PLACED_SPRITES`] × 4 vertices.
    staging: Vec<TextVertex>,
}

impl TextPass {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat, samples: u32) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("brumie text shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("text.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("brumie text layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<TextUniform>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("brumie text pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![
            0 => Float32x2, 1 => Float32x2, 2 => Unorm8x4, 3 => Unorm8x4, 4 => Float32x2
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("brumie text pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<TextVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("brumie atlas sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("brumie text uniform"),
            size: size_of::<TextUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("brumie text vertices"),
            size: (MAX_PLACED_SPRITES * VERTICES_PER_SPRITE * size_of::<TextVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // The index pattern never changes: written once here.
        let pattern: Vec<u32> = (0..MAX_PLACED_SPRITES as u32)
            .flat_map(|i| {
                let v = i * VERTICES_PER_SPRITE as u32;
                [v, v + 1, v + 2, v, v + 2, v + 3]
            })
            .collect();
        let indices = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("brumie text indices"),
                contents: bytemuck::cast_slice(&pattern),
                usage: wgpu::BufferUsages::INDEX,
            },
        );
        TextPass {
            pipeline,
            layout,
            sampler,
            uniform,
            vertices,
            indices,
            atlas: None,
            staging: Vec::with_capacity(MAX_PLACED_SPRITES * VERTICES_PER_SPRITE),
        }
    }

    /// Uploads `atlas` as an R8Unorm texture, replacing any previous one. An
    /// empty atlas or one over the device's texture limit is dropped (no
    /// labels).
    pub(crate) fn set_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        atlas: Arc<GlyphAtlas>,
    ) {
        self.atlas = None;
        let (w, h) = atlas.size();
        let max = device.limits().max_texture_dimension_2d;
        if w == 0 || h == 0 || u32::from(w.max(h)) > max {
            return;
        }
        let size = wgpu::Extent3d {
            width: u32::from(w),
            height: u32::from(h),
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("brumie glyph atlas"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.write_texture(
            texture.as_image_copy(),
            atlas.pixels(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(u32::from(w)),
                rows_per_image: Some(u32::from(h)),
            },
            size,
        );
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("brumie text bind group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.atlas = Some(Atlas { atlas, bind_group });
    }

    /// The atlas set by [`TextPass::set_atlas`], if it was kept.
    pub(crate) fn atlas(&self) -> Option<&Arc<GlyphAtlas>> {
        self.atlas.as_ref().map(|a| &a.atlas)
    }

    /// Uploads the drawable sprites of `below`'s layers, then of `above`, in
    /// order and at most [`MAX_PLACED_SPRITES`] together (`above` keeps its
    /// room), with the screen-to-clip matrix `m`; returns the index counts of
    /// the two parts, 0 without an atlas.
    pub(crate) fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        below: &[&[Sprite]],
        above: &[Sprite],
        m: [[f32; 3]; 3],
        srgb: bool,
    ) -> (u32, u32) {
        let Some(atlas) = &self.atlas else {
            return (0, 0);
        };
        let size = atlas.atlas.size();
        self.staging.clear();
        let room = MAX_PLACED_SPRITES
            - above
                .iter()
                .filter(|s| drawable(s, size))
                .take(MAX_PLACED_SPRITES)
                .count();
        for s in below
            .iter()
            .flat_map(|l| l.iter())
            .filter(|s| drawable(s, size))
            .take(room)
        {
            push_sprite(&mut self.staging, s, size);
        }
        let below_vertices = self.staging.len();
        for s in above
            .iter()
            .filter(|s| drawable(s, size))
            .take(MAX_PLACED_SPRITES)
        {
            push_sprite(&mut self.staging, s, size);
        }
        if self.staging.is_empty() {
            return (0, 0);
        }
        let col = |c: [f32; 3]| [c[0], c[1], c[2], 0.0];
        let u = TextUniform {
            m: [col(m[0]), col(m[1]), col(m[2])],
            srgb_target: if srgb { 1.0 } else { 0.0 },
            _pad: [0.0; 3],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(&self.staging));
        let indices =
            |vertices: usize| (vertices / VERTICES_PER_SPRITE * INDICES_PER_SPRITE) as u32;
        (
            indices(below_vertices),
            indices(self.staging.len() - below_vertices),
        )
    }

    /// Draws the `indices` of what [`TextPass::prepare`] uploaded, with the
    /// text pipeline.
    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, indices: std::ops::Range<u32>) {
        let Some(atlas) = &self.atlas else {
            return;
        };
        if indices.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &atlas.bind_group, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(indices, 0, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::atlas::Rect;
    use brumie_core::style::Rgba;

    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4
    }

    #[test]
    fn quad_rotates_about_center() {
        let c = [100.0, 50.0];
        let flat = quad_corners(c, [20.0, 10.0], 0.0);
        assert!(close(flat[0], [90.0, 45.0]) && close(flat[2], [110.0, 55.0]));
        // +90°: the right edge (top right, bottom right) becomes the bottom
        // edge, running from right to left.
        let q = quad_corners(c, [20.0, 10.0], core::f32::consts::FRAC_PI_2);
        assert!(close(q[1], [105.0, 60.0]), "{:?}", q[1]);
        assert!(close(q[2], [95.0, 60.0]), "{:?}", q[2]);
        // The center stays put.
        let mid = [(q[0][0] + q[2][0]) / 2.0, (q[0][1] + q[2][1]) / 2.0];
        assert!(close(mid, c));
    }

    fn sprite(uv_h: u16, height: f32, halo_px: f32) -> Sprite {
        Sprite {
            uv: Rect {
                x: 0,
                y: 0,
                w: 1,
                h: uv_h,
            },
            center: [0.0, 0.0],
            size: [100.0, height],
            rotation_rad: 0.0,
            fill: Rgba([0, 0, 0, 255]),
            halo: Rgba([255, 255, 255, 255]),
            halo_px,
            opacity: 1.0,
        }
    }

    #[test]
    fn halo_threshold_follows_the_atlas_encoding() {
        // 2 screen px per atlas px, 3 px halo: 1.5 atlas px outside the edge,
        // where the atlas stores 128 − 1.5 × 127 / 6.
        let t = halo_threshold(&sprite(10, 20.0, 3.0));
        let want = (128.0 - 1.5 * 127.0 / 6.0) / 255.0;
        assert!((t - want).abs() < 1e-6, "{t} vs {want}");
        // No halo: the halo edge is the fill edge.
        assert_eq!(halo_threshold(&sprite(10, 20.0, 0.0)), EDGE);
        // Wider than the spread: clamped at the encoded range.
        assert_eq!(halo_threshold(&sprite(10, 10.0, 100.0)), 0.0);
    }
}
