// SPDX-License-Identifier: GPL-3.0-or-later
//! Text overlay: pack status (top-left), attribution (bottom-right) and the
//! route cards (top-right, drawn first so the two labels stay on top).
//!
//! Text is shaped and rasterized on the CPU with cosmic-text (system fonts)
//! into a small RGBA bitmap per label, then drawn as a textured quad. The
//! bitmap is rebuilt only when its text, theme or scale changes.

use crate::routing_ui::CardView;
use crate::search_ui::SearchView;
use brumie_core::pack::Manifest;
use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache};
use wgpu::util::DeviceExt;

const FALLBACK_ATTRIBUTION: &str = "© OpenStreetMap contributors · © OpenMapTiles";

/// `20261223` as `2026-12-23`.
pub fn format_date(d: u32) -> String {
    format!("{:04}-{:02}-{:02}", d / 10_000, d / 100 % 100, d % 100)
}

/// The pack status line. "Signed by Brumie" only for an official key.
pub fn status_line(official: bool, m: &Manifest) -> String {
    let who = if official {
        "Signed by Brumie"
    } else {
        "Signed with development key"
    };
    format!(
        "{who} · verified · built {} · OSM {}",
        format_date(m.build_date),
        format_date(m.osm_date)
    )
}

/// The manifest's attribution, or the ODbL default when it is empty.
pub fn attribution_text(m: &Manifest) -> String {
    if m.attribution.trim().is_empty() {
        FALLBACK_ATTRIBUTION.to_string()
    } else {
        m.attribution.clone()
    }
}

/// CPU text rasterizer. Straight-alpha RGBA output on a translucent plate.
pub struct TextRaster {
    fonts: FontSystem,
    swash: SwashCache,
}

pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl TextRaster {
    pub fn new() -> Self {
        Self {
            fonts: FontSystem::new(),
            swash: SwashCache::new(),
        }
    }

    /// With a `swatch`, a color bar fills the left edge and the text moves
    /// right of it.
    pub fn rasterize(
        &mut self,
        text: &str,
        size_px: f32,
        fg: [u8; 3],
        plate: [u8; 4],
        swatch: Option<[u8; 3]>,
    ) -> Bitmap {
        let mut buf = Buffer::new_empty(Metrics::new(size_px, size_px * 1.3));
        buf.set_size(None, None);
        buf.set_text(
            text,
            &Attrs::new().family(Family::Name("Figtree")),
            Shaping::Advanced,
            None,
        );
        buf.shape_until_scroll(&mut self.fonts, false);
        let (mut text_w, mut text_h) = (0.0f32, 0.0f32);
        for run in buf.layout_runs() {
            text_w = text_w.max(run.line_w);
            text_h += run.line_height;
        }
        let pad = (size_px * 0.4).ceil();
        // Bar width plus a gap, when there is a swatch.
        let bar = if swatch.is_some() {
            (size_px * 0.5).ceil()
        } else {
            0.0
        };
        let indent = if swatch.is_some() { bar + pad } else { 0.0 };
        let width = (text_w + 2.0 * pad + indent).ceil().max(1.0) as u32;
        let height = (text_h + 2.0 * pad).ceil().max(1.0) as u32;
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..width * height {
            rgba.extend_from_slice(&plate);
        }
        if let Some(c) = swatch {
            for py in 0..height {
                for px in 0..(bar as u32).min(width) {
                    let i = (py as usize * width as usize + px as usize) * 4;
                    rgba[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 0xFF]);
                }
            }
        }
        let (padi, w, h) = (pad as i32, width as i32, height as i32);
        let padx = padi + indent as i32;
        buf.draw(
            &mut self.fonts,
            &mut self.swash,
            Color::rgb(fg[0], fg[1], fg[2]),
            |x, y, gw, gh, c| {
                let a = u32::from(c.a());
                if a == 0 {
                    return;
                }
                for py in (y + padi).max(0)..(y + padi + gh as i32).min(h) {
                    for px in (x + padx).max(0)..(x + padx + gw as i32).min(w) {
                        let i = (py as usize * width as usize + px as usize) * 4;
                        let dst = &mut rgba[i..i + 4];
                        let da = u32::from(dst[3]);
                        // Straight-alpha source-over.
                        let out_a = a * 255 + da * (255 - a);
                        if out_a == 0 {
                            continue;
                        }
                        for (k, s) in [c.r(), c.g(), c.b()].into_iter().enumerate() {
                            let num = u32::from(s) * a * 255 + u32::from(dst[k]) * da * (255 - a);
                            dst[k] = (num / out_a) as u8;
                        }
                        dst[3] = (out_a / 255) as u8;
                    }
                }
            },
        );
        Bitmap {
            width,
            height,
            rgba,
        }
    }
}

impl Default for TextRaster {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Anchor {
    TopLeft,
    BottomRight,
}

/// Where a `label`-sized bitmap goes on a `surface`-sized target, both in
/// physical pixels: `[x, y, width, height]`. The margin is 8 px × `scale`;
/// on a surface too small for the label, the margin shrinks and the label is
/// scaled down, so it always stays fully inside (the attribution must stay
/// visible on every map screen).
fn place_label(anchor: Anchor, surface: (u32, u32), label: (u32, u32), scale: f32) -> [f32; 4] {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let (sw, sh) = (surface.0.max(1) as f32, surface.1.max(1) as f32);
    let margin = (8.0 * scale).min(sw.min(sh) / 4.0);
    let (lw, lh) = (label.0.max(1) as f32, label.1.max(1) as f32);
    let fit = ((sw - 2.0 * margin) / lw)
        .min((sh - 2.0 * margin) / lh)
        .min(1.0);
    let (w, h) = (lw * fit, lh * fit);
    let (x, y) = match anchor {
        Anchor::TopLeft => (margin, margin),
        Anchor::BottomRight => (sw - w - margin, sh - h - margin),
    };
    [x, y, w, h]
}

/// Most result rows drawn under the query line.
const MAX_SEARCH_ROWS: usize = 8;
/// Navigation blue: the selected search row.
const NAV_BLUE: [u8; 3] = [0x2F, 0x6B, 0xFF];

/// Top of the search panel: under the status line, same margin as the labels.
fn search_panel_top(surface: (u32, u32), scale: f32, status_h: f32) -> f32 {
    let sc = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let margin = (8.0 * sc).min(surface.0.min(surface.1) as f32 / 4.0);
    margin + status_h + 4.0 * sc
}

/// Lowest y the search panel may reach: always above the attribution.
fn search_floor(surface: (u32, u32), scale: f32, attr_h: f32) -> f32 {
    let sc = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let margin = (8.0 * sc).min(surface.0.min(surface.1) as f32 / 4.0);
    surface.1 as f32 - margin - attr_h - 4.0 * sc
}

/// How many of the stacked labels (heights in order, `gap` between) fit
/// between `top` and `floor`.
fn rows_that_fit(top: f32, floor: f32, gap: f32, heights: &[f32]) -> usize {
    let mut y = top;
    for (i, h) in heights.iter().enumerate() {
        if y + h > floor {
            return i;
        }
        y += h + gap;
    }
    heights.len()
}

/// Text, night, scale bits, swatch color, selected, highlighted (blue plate,
/// used by the selected search row).
type LabelKey = (String, bool, u32, Option<[u8; 3]>, bool, bool);

struct Label {
    key: LabelKey,
    size: (u32, u32),
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

pub struct Overlay {
    raster: TextRaster,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    texture_format: wgpu::TextureFormat,
    status: Option<Label>,
    attribution: Option<Label>,
    cards: Vec<Option<Label>>,
    search: Vec<Option<Label>>,
}

impl Overlay {
    pub fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("brumie overlay shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("overlay.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("brumie overlay layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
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
            label: Some("brumie overlay pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("brumie overlay pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        // Text bitmaps hold sRGB-encoded colors: sample them as sRGB when the
        // surface is sRGB so the hardware re-encodes them on write.
        let texture_format = if surface_format.has_srgb_suffix() {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        Self {
            raster: TextRaster::new(),
            pipeline,
            layout,
            sampler,
            texture_format,
            status: None,
            attribution: None,
            cards: Vec::new(),
            search: Vec::new(),
        }
    }

    fn make_label(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: LabelKey,
        scale: f32,
    ) -> Label {
        // A selected card is opaque; the others let the map show through.
        let alpha = if key.4 { 0xFF } else { 0xD0 };
        let (fg, plate) = if key.5 {
            (
                [0xFF, 0xFF, 0xFF],
                [NAV_BLUE[0], NAV_BLUE[1], NAV_BLUE[2], 0xFF],
            )
        } else if key.1 {
            ([0xE6, 0xE8, 0xEB], [0x11, 0x14, 0x18, alpha])
        } else {
            ([0x11, 0x14, 0x18], [0xFF, 0xFF, 0xFF, alpha])
        };
        let text = if key.4 && !key.5 {
            format!("> {}", key.0)
        } else {
            key.0.clone()
        };
        let bmp = self.raster.rasterize(&text, 13.0 * scale, fg, plate, key.3);
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("brumie overlay label"),
                size: wgpu::Extent3d {
                    width: bmp.width,
                    height: bmp.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.texture_format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &bmp.rgba,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("brumie overlay quad"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("brumie overlay label group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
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
        Label {
            key,
            size: (bmp.width, bmp.height),
            uniform,
            bind_group,
        }
    }

    /// Builds and positions the card labels (stacked down from the top-right
    /// corner) and returns how many fit above the attribution; the rest are
    /// skipped, so the status and the attribution are never covered.
    fn place_cards(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        scale: f32,
        night: bool,
        cards: &[CardView],
    ) -> usize {
        let scale_bits = scale.to_bits();
        self.cards.resize_with(cards.len(), || None);
        let attr_h = self.attribution.as_ref().map_or(0.0, |l| l.size.1 as f32);
        let sc = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let margin = (8.0 * sc).min(size.0.min(size.1) as f32 / 4.0);
        let gap = 4.0 * sc;
        let (sw, sh) = (size.0 as f32, size.1 as f32);
        // Lowest y a card may reach: always above the attribution.
        let floor = sh - margin - attr_h - gap;
        let mut y = margin;
        let mut shown = 0;
        for (i, card) in cards.iter().enumerate() {
            let key = (
                card.text.clone(),
                night,
                scale_bits,
                card.swatch,
                card.selected,
                false,
            );
            if self.cards[i].as_ref().is_none_or(|l| l.key != key) {
                self.cards[i] = Some(self.make_label(device, queue, key, scale));
            }
            let label = self.cards[i].as_ref().expect("label was just built");
            // A card wider than the window is scaled down to fit.
            let fit = ((sw - 2.0 * margin) / label.size.0.max(1) as f32).min(1.0);
            let (w, h) = (label.size.0 as f32 * fit, label.size.1 as f32 * fit);
            if y + h > floor {
                break;
            }
            let x0 = sw - margin - w;
            let to_ndc = |x: f32, y: f32| [x / sw * 2.0 - 1.0, 1.0 - y / sh * 2.0];
            let (a, b) = (to_ndc(x0, y), to_ndc(x0 + w, y + h));
            let mut bytes = [0u8; 16];
            for (k, v) in [a[0], a[1], b[0], b[1]].iter().enumerate() {
                bytes[k * 4..k * 4 + 4].copy_from_slice(&v.to_ne_bytes());
            }
            queue.write_buffer(&label.uniform, 0, &bytes);
            y += h + gap;
            shown += 1;
        }
        shown
    }

    /// Builds and positions the search panel (left, under the status line):
    /// the query line, a notice, then the rows. Returns how many labels fit
    /// above the attribution.
    fn place_search(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        scale: f32,
        night: bool,
        view: &SearchView,
    ) -> usize {
        let scale_bits = scale.to_bits();
        let mut lines: Vec<(String, bool)> = vec![(format!("{}▌", view.query), false)];
        if let Some(n) = view.notice {
            lines.push((n.to_string(), false));
        }
        for (text, selected) in view.rows.iter().take(MAX_SEARCH_ROWS) {
            lines.push((text.clone(), *selected));
        }
        self.search.resize_with(lines.len(), || None);
        let sc = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let margin = (8.0 * sc).min(size.0.min(size.1) as f32 / 4.0);
        let gap = 4.0 * sc;
        let (sw, sh) = (size.0 as f32, size.1 as f32);
        let status_h = self.status.as_ref().map_or(0.0, |l| {
            place_label(Anchor::TopLeft, size, l.size, scale)[3]
        });
        let attr_h = self.attribution.as_ref().map_or(0.0, |l| l.size.1 as f32);
        let top = search_panel_top(size, scale, status_h);
        let floor = search_floor(size, scale, attr_h);
        for (i, (text, selected)) in lines.iter().enumerate() {
            // Row 0 is the query line, kept opaque like a selected card.
            let key = (text.clone(), night, scale_bits, None, i == 0, *selected);
            if self.search[i].as_ref().is_none_or(|l| l.key != key) {
                self.search[i] = Some(self.make_label(device, queue, key, scale));
            }
        }
        let heights: Vec<f32> = self
            .search
            .iter()
            .flatten()
            .map(|l| {
                let fit = ((sw - 2.0 * margin) / l.size.0.max(1) as f32).min(1.0);
                l.size.1 as f32 * fit
            })
            .collect();
        let shown = rows_that_fit(top, floor, gap, &heights);
        let mut y = top;
        for label in self.search.iter().flatten().take(shown) {
            let fit = ((sw - 2.0 * margin) / label.size.0.max(1) as f32).min(1.0);
            let (w, h) = (label.size.0 as f32 * fit, label.size.1 as f32 * fit);
            let to_ndc = |x: f32, y: f32| [x / sw * 2.0 - 1.0, 1.0 - y / sh * 2.0];
            let (a, b) = (to_ndc(margin, y), to_ndc(margin + w, y + h));
            let mut bytes = [0u8; 16];
            for (k, v) in [a[0], a[1], b[0], b[1]].iter().enumerate() {
                bytes[k * 4..k * 4 + 4].copy_from_slice(&v.to_ne_bytes());
            }
            queue.write_buffer(&label.uniform, 0, &bytes);
            y += h + gap;
        }
        shown
    }

    /// Draws the labels over `view`, which is `size` physical pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &wgpu::TextureView,
        size: (u32, u32),
        scale: f32,
        night: bool,
        status: &str,
        attribution: &str,
        cards: &[CardView],
        search: Option<&SearchView>,
    ) {
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        let scale_bits = scale.to_bits();
        for (anchor, text) in [
            (Anchor::TopLeft, status),
            (Anchor::BottomRight, attribution),
        ] {
            let key = (text.to_string(), night, scale_bits, None, false, false);
            let slot = if anchor == Anchor::TopLeft {
                &self.status
            } else {
                &self.attribution
            };
            if slot.as_ref().is_none_or(|l| l.key != key) {
                let label = self.make_label(device, queue, key, scale);
                if anchor == Anchor::TopLeft {
                    self.status = Some(label);
                } else {
                    self.attribution = Some(label);
                }
            }
            let label = if anchor == Anchor::TopLeft {
                self.status.as_ref()
            } else {
                self.attribution.as_ref()
            }
            .expect("label was just built");
            let [x0, y0, w, h] = place_label(anchor, size, label.size, scale);
            let to_ndc =
                |x: f32, y: f32| [x / size.0 as f32 * 2.0 - 1.0, 1.0 - y / size.1 as f32 * 2.0];
            let (a, b) = (to_ndc(x0, y0), to_ndc(x0 + w, y0 + h));
            let rect = [a[0], a[1], b[0], b[1]];
            let mut bytes = [0u8; 16];
            for (i, v) in rect.iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
            }
            queue.write_buffer(&label.uniform, 0, &bytes);
        }
        // The route cards stay hidden while the search box is open.
        let (shown, search_shown) = match search {
            Some(v) => (0, self.place_search(device, queue, size, scale, night, v)),
            None => (
                self.place_cards(device, queue, size, scale, night, cards),
                0,
            ),
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("brumie overlay"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("brumie overlay pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            for label in self.cards.iter().take(shown).flatten() {
                pass.set_bind_group(0, &label.bind_group, &[]);
                pass.draw(0..4, 0..1);
            }
            for label in self.search.iter().take(search_shown).flatten() {
                pass.set_bind_group(0, &label.bind_group, &[]);
                pass.draw(0..4, 0..1);
            }
            for label in [&self.status, &self.attribution].into_iter().flatten() {
                pass.set_bind_group(0, &label.bind_group, &[]);
                pass.draw(0..4, 0..1);
            }
        }
        queue.submit([encoder.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(attribution: &str) -> Manifest {
        Manifest {
            pack_id: "x".into(),
            build_date: 20261223,
            osm_date: 20261220,
            ban_date: 0,
            attribution: attribution.into(),
            sections: Vec::new(),
        }
    }

    #[test]
    fn dates_are_readable() {
        assert_eq!(format_date(20261223), "2026-12-23");
        assert_eq!(format_date(20260105), "2026-01-05");
    }

    #[test]
    fn status_wording_depends_on_key() {
        let m = manifest("a");
        assert_eq!(
            status_line(true, &m),
            "Signed by Brumie · verified · built 2026-12-23 · OSM 2026-12-20"
        );
        assert!(status_line(false, &m).starts_with("Signed with development key · verified"));
    }

    #[test]
    fn attribution_falls_back_when_empty() {
        assert_eq!(
            attribution_text(&manifest("")),
            "© OpenStreetMap contributors · © OpenMapTiles"
        );
        assert_eq!(
            attribution_text(&manifest("  ")),
            "© OpenStreetMap contributors · © OpenMapTiles"
        );
        assert_eq!(attribution_text(&manifest("© OSM x")), "© OSM x");
    }

    /// Asserts `r` lies inside a `surface`-sized target.
    fn assert_inside(r: [f32; 4], surface: (u32, u32)) {
        let [x, y, w, h] = r;
        let (sw, sh) = (surface.0 as f32, surface.1 as f32);
        assert!(w > 0.0 && h > 0.0, "{r:?} is empty");
        assert!(x >= 0.0 && y >= 0.0, "{r:?} starts outside {surface:?}");
        assert!(
            x + w <= sw + 1e-3 && y + h <= sh + 1e-3,
            "{r:?} ends outside {surface:?}"
        );
    }

    #[test]
    fn attribution_sits_bottom_right() {
        // The window from the manual check: 783 x 766 px at scale 1.
        let r = place_label(Anchor::BottomRight, (783, 766), (203, 29), 1.0);
        assert_eq!(r, [572.0, 729.0, 203.0, 29.0]);
        let r = place_label(Anchor::TopLeft, (783, 766), (500, 29), 1.0);
        assert_eq!(r, [8.0, 8.0, 500.0, 29.0]);
        // HiDPI: label and margin scale together.
        let r = place_label(Anchor::BottomRight, (2048, 1440), (406, 58), 2.0);
        assert_eq!(
            r,
            [2048.0 - 406.0 - 16.0, 1440.0 - 58.0 - 16.0, 406.0, 58.0]
        );
    }

    #[test]
    fn labels_stay_inside_any_surface() {
        let surfaces = [
            (1, 1),
            (40, 20),
            (150, 400),
            (783, 766),
            (1024, 720),
            (3840, 2160),
        ];
        for surface in surfaces {
            for scale in [0.0, 0.5, 1.0, 1.25, 2.0, 3.0, f32::NAN] {
                for anchor in [Anchor::TopLeft, Anchor::BottomRight] {
                    let s = if scale.is_finite() {
                        scale.max(0.5)
                    } else {
                        1.0
                    };
                    let label = ((203.0 * s) as u32, (29.0 * s) as u32);
                    assert_inside(place_label(anchor, surface, label, scale), surface);
                }
            }
        }
    }

    #[test]
    fn search_panel_stays_above_the_attribution() {
        let (size, scale) = ((800u32, 600u32), 1.0f32);
        let (status_h, line_h, attr_h) = (29.0f32, 29.0f32, 29.0f32);
        let top = search_panel_top(size, scale, status_h);
        let floor = search_floor(size, scale, attr_h);
        // Query line plus 8 rows, and a very long list.
        for n in [1usize, 5, 9, 40] {
            let heights = vec![line_h; n];
            let fit = rows_that_fit(top, floor, 4.0, &heights);
            assert!(fit >= 1 && fit <= n, "{n}: {fit}");
            let bottom = top + fit as f32 * line_h + (fit - 1) as f32 * 4.0;
            assert!(
                bottom <= floor,
                "{n}: panel ends at {bottom}, floor {floor}"
            );
            assert!(floor <= 600.0 - 8.0 - attr_h);
        }
        // A tiny window shows fewer rows and never overlaps.
        let heights = vec![line_h; 9];
        let fit = rows_that_fit(top, 100.0, 4.0, &heights);
        assert!(fit < 9);
        assert_eq!(rows_that_fit(top, 10.0, 4.0, &heights), 0);
    }

    #[test]
    fn rasterizes_text_with_system_fonts() {
        let mut r = TextRaster::new();
        let b = r.rasterize(
            "© OpenStreetMap contributors",
            13.0,
            [0, 0, 0],
            [255, 255, 255, 200],
            None,
        );
        assert!(b.width > 60 && b.height > 10);
        assert_eq!(b.rgba.len(), (b.width * b.height * 4) as usize);
        // Some pixel must have been darkened by glyph coverage.
        assert!(b.rgba.chunks(4).any(|p| p[0] < 128));
    }
}
