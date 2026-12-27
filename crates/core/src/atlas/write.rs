// SPDX-License-Identifier: GPL-3.0-or-later
//! Glyph atlas writer, used by the packer tool and tests. Not part of the shipped core.

use alloc::vec::Vec;

use super::{FontWeight, GLYPH_EM_PX, GlyphInfo, IconKind, MAGIC, Rect, SDF_SPREAD_PX, VERSION};

/// Everything an atlas section holds.
#[derive(Debug, Clone)]
pub struct AtlasParts {
    pub width: u16,
    pub height: u16,
    /// `width × height` bytes.
    pub pixels: Vec<u8>,
    pub glyphs: Vec<(FontWeight, char, GlyphInfo)>,
    pub kerning: Vec<(FontWeight, char, char, f32)>,
    pub icons: Vec<(IconKind, Rect)>,
}

fn q64(v: f32) -> i32 {
    libm::roundf(v * 64.0) as i32
}

/// Serializes an atlas. Records are written in the order given: the caller
/// sorts them (glyphs by weight and codepoint, kerning by weight, left and
/// right, icons by kind), and the parser rejects anything else.
///
/// # Panics
/// If `pixels` is not `width × height` bytes, a glyph box is over 255 pixels,
/// or an advance or kerning value does not fit 1/64 px in 16 bits.
pub fn write_atlas(parts: &AtlasParts) -> Vec<u8> {
    assert_eq!(
        parts.pixels.len(),
        usize::from(parts.width) * usize::from(parts.height)
    );
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.push(GLYPH_EM_PX);
    out.push(SDF_SPREAD_PX);
    out.extend_from_slice(&parts.width.to_le_bytes());
    out.extend_from_slice(&parts.height.to_le_bytes());
    out.extend_from_slice(&(parts.glyphs.len() as u32).to_le_bytes());
    out.extend_from_slice(&(parts.kerning.len() as u32).to_le_bytes());
    out.extend_from_slice(&(parts.icons.len() as u16).to_le_bytes());
    for (w, c, g) in &parts.glyphs {
        out.push(*w as u8);
        out.extend_from_slice(&(*c as u32).to_le_bytes());
        out.extend_from_slice(&g.rect.x.to_le_bytes());
        out.extend_from_slice(&g.rect.y.to_le_bytes());
        out.push(u8::try_from(g.rect.w).expect("glyph wider than 255 px"));
        out.push(u8::try_from(g.rect.h).expect("glyph taller than 255 px"));
        out.push(g.left as u8);
        out.push(g.top as u8);
        let adv = u16::try_from(q64(g.advance)).expect("advance out of range");
        out.extend_from_slice(&adv.to_le_bytes());
    }
    for (w, l, r, adj) in &parts.kerning {
        out.push(*w as u8);
        out.extend_from_slice(&(*l as u32).to_le_bytes());
        out.extend_from_slice(&(*r as u32).to_le_bytes());
        let a = i16::try_from(q64(*adj)).expect("kerning out of range");
        out.extend_from_slice(&a.to_le_bytes());
    }
    for (k, r) in &parts.icons {
        out.push(*k as u8);
        for v in [r.x, r.y, r.w, r.h] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out.extend_from_slice(&miniz_oxide::deflate::compress_to_vec_zlib(
        &parts.pixels,
        6,
    ));
    out
}
