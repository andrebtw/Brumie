// SPDX-License-Identifier: GPL-3.0-or-later
//! Glyph atlas pack section: a signed-distance-field atlas of Figtree glyphs,
//! kerning pairs and POI icon sprites, built by the packer and drawn by the
//! label renderer.
//!
//! The section is untrusted input. Every count is checked against its cap and
//! against the bytes left before anything is allocated, and the pixel stream
//! is inflated into a buffer of exactly `width × height` bytes.
//!
//! Layout (little endian):
//!
//! ```text
//! 0   "BRAT"  version u16 (1)  em_px u8 (32)  spread_px u8 (6)
//! 8   width u16  height u16  glyph_count u32  kern_count u32  icon_count u16
//! 22  glyph records, 15 bytes: weight u8, codepoint u32, x u16, y u16, w u8,
//!     h u8, left i8, top i8, advance u16 (1/64 px). Sorted by (weight, codepoint).
//!     kern records, 11 bytes: weight u8, left u32, right u32, adjust i16 (1/64 px).
//!     Sorted by (weight, left, right).
//!     icon records, 9 bytes: kind u8, x u16, y u16, w u16, h u16. Sorted by kind.
//!     zlib stream inflating to exactly width × height bytes, then nothing.
//! ```
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::DecompressorOxide;
use miniz_oxide::inflate::core::decompress;
use miniz_oxide::inflate::core::inflate_flags::{
    TINFL_FLAG_PARSE_ZLIB_HEADER, TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
};

#[cfg(feature = "write")]
mod write;
#[cfg(feature = "write")]
pub use write::{AtlasParts, write_atlas};

/// Em size the glyph boxes and advances are measured at, in pixels.
pub const GLYPH_EM_PX: u8 = 32;
/// Distance-field spread around each glyph, in pixels.
pub const SDF_SPREAD_PX: u8 = 6;
pub const MAX_ATLAS_SIDE: u16 = 2048;
pub const MAX_GLYPHS: u32 = 8192;
pub const MAX_KERN_PAIRS: u32 = 65536;

const MAGIC: &[u8; 4] = b"BRAT";
const VERSION: u16 = 1;
const GLYPH_LEN: usize = 15;
const KERN_LEN: usize = 11;
const ICON_LEN: usize = 9;
const ICON_KINDS: usize = 8;

/// Figtree weights in the atlas (wght 600 and 700).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FontWeight {
    SemiBold = 0,
    Bold = 1,
}

impl FontWeight {
    fn from_u8(b: u8) -> Option<FontWeight> {
        match b {
            0 => Some(FontWeight::SemiBold),
            1 => Some(FontWeight::Bold),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum IconKind {
    Fallback = 0,
    Disc = 1,
    Pharmacy = 2,
    Grocery = 3,
    Bakery = 4,
    Restaurant = 5,
    Fuel = 6,
    Parking = 7,
}

impl IconKind {
    fn from_u8(b: u8) -> Option<IconKind> {
        Some(match b {
            0 => IconKind::Fallback,
            1 => IconKind::Disc,
            2 => IconKind::Pharmacy,
            3 => IconKind::Grocery,
            4 => IconKind::Bakery,
            5 => IconKind::Restaurant,
            6 => IconKind::Fuel,
            7 => IconKind::Parking,
            _ => return None,
        })
    }
}

/// A pixel rectangle in the atlas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

/// One glyph: its box in the atlas and its metrics at [`GLYPH_EM_PX`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphInfo {
    pub rect: Rect,
    /// Box origin from the pen, x right.
    pub left: i8,
    /// Box origin from the baseline, y up.
    pub top: i8,
    pub advance: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtlasError {
    Truncated,
    BadMagic,
    UnsupportedVersion(u16),
    BadHeader,
    BadTable,
    BadPixels,
}

impl fmt::Display for AtlasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AtlasError::Truncated => f.write_str("glyph atlas is truncated"),
            AtlasError::BadMagic => f.write_str("not a glyph atlas"),
            AtlasError::UnsupportedVersion(v) => write!(f, "unsupported glyph atlas version {v}"),
            AtlasError::BadHeader => f.write_str("glyph atlas header is inconsistent"),
            AtlasError::BadTable => f.write_str("glyph atlas table is malformed"),
            AtlasError::BadPixels => f.write_str("glyph atlas pixels are malformed"),
        }
    }
}

/// A parsed glyph atlas.
#[derive(Clone)]
pub struct GlyphAtlas {
    width: u16,
    height: u16,
    pixels: Vec<u8>,
    glyphs: Vec<((u8, u32), GlyphInfo)>,
    kerning: Vec<((u8, u32, u32), f32)>,
    icons: [Option<Rect>; ICON_KINDS],
}

impl fmt::Debug for GlyphAtlas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GlyphAtlas")
            .field("size", &(self.width, self.height))
            .field("glyphs", &self.glyphs.len())
            .field("kern_pairs", &self.kerning.len())
            .finish()
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], AtlasError> {
        if self.0.len() < n {
            return Err(AtlasError::Truncated);
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, AtlasError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, AtlasError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn i16(&mut self) -> Result<i16, AtlasError> {
        Ok(self.u16()? as i16)
    }
    fn u32(&mut self) -> Result<u32, AtlasError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

fn rect_inside(r: &Rect, width: u16, height: u16) -> bool {
    u32::from(r.x) + u32::from(r.w) <= u32::from(width)
        && u32::from(r.y) + u32::from(r.h) <= u32::from(height)
}

impl GlyphAtlas {
    /// Parses and validates an atlas section.
    pub fn parse(bytes: &[u8]) -> Result<GlyphAtlas, AtlasError> {
        let mut r = Reader(bytes);
        if r.take(4)? != MAGIC {
            return Err(AtlasError::BadMagic);
        }
        let version = r.u16()?;
        if version != VERSION {
            return Err(AtlasError::UnsupportedVersion(version));
        }
        let em = r.u8()?;
        let spread = r.u8()?;
        let width = r.u16()?;
        let height = r.u16()?;
        let glyph_count = r.u32()?;
        let kern_count = r.u32()?;
        let icon_count = r.u16()?;
        if em != GLYPH_EM_PX
            || spread != SDF_SPREAD_PX
            || width == 0
            || height == 0
            || width > MAX_ATLAS_SIDE
            || height > MAX_ATLAS_SIDE
            || glyph_count > MAX_GLYPHS
            || kern_count > MAX_KERN_PAIRS
            || usize::from(icon_count) > ICON_KINDS
        {
            return Err(AtlasError::BadHeader);
        }
        // Caps hold, so these sizes fit; check them against the bytes left
        // before reserving anything.
        let tables = glyph_count as usize * GLYPH_LEN
            + kern_count as usize * KERN_LEN
            + usize::from(icon_count) * ICON_LEN;
        if r.0.len() < tables {
            return Err(AtlasError::Truncated);
        }

        let mut glyphs: Vec<((u8, u32), GlyphInfo)> = Vec::with_capacity(glyph_count as usize);
        for _ in 0..glyph_count {
            let weight = r.u8()?;
            let cp = r.u32()?;
            let rect = Rect {
                x: r.u16()?,
                y: r.u16()?,
                w: u16::from(r.u8()?),
                h: u16::from(r.u8()?),
            };
            let left = r.u8()? as i8;
            let top = r.u8()? as i8;
            let advance = f32::from(r.u16()?) / 64.0;
            if FontWeight::from_u8(weight).is_none()
                || char::from_u32(cp).is_none()
                || !rect_inside(&rect, width, height)
            {
                return Err(AtlasError::BadTable);
            }
            let key = (weight, cp);
            if glyphs.last().is_some_and(|(k, _)| *k >= key) {
                return Err(AtlasError::BadTable);
            }
            glyphs.push((
                key,
                GlyphInfo {
                    rect,
                    left,
                    top,
                    advance,
                },
            ));
        }

        let mut kerning: Vec<((u8, u32, u32), f32)> = Vec::with_capacity(kern_count as usize);
        for _ in 0..kern_count {
            let weight = r.u8()?;
            let left = r.u32()?;
            let right = r.u32()?;
            let adjust = f32::from(r.i16()?) / 64.0;
            if FontWeight::from_u8(weight).is_none()
                || char::from_u32(left).is_none()
                || char::from_u32(right).is_none()
            {
                return Err(AtlasError::BadTable);
            }
            let key = (weight, left, right);
            if kerning.last().is_some_and(|(k, _)| *k >= key) {
                return Err(AtlasError::BadTable);
            }
            kerning.push((key, adjust));
        }

        let mut icons = [None; ICON_KINDS];
        let mut last_kind: Option<u8> = None;
        for _ in 0..icon_count {
            let kind = r.u8()?;
            let rect = Rect {
                x: r.u16()?,
                y: r.u16()?,
                w: r.u16()?,
                h: r.u16()?,
            };
            if IconKind::from_u8(kind).is_none()
                || !rect_inside(&rect, width, height)
                || last_kind.is_some_and(|k| k >= kind)
            {
                return Err(AtlasError::BadTable);
            }
            last_kind = Some(kind);
            icons[usize::from(kind)] = Some(rect);
        }

        // At most 2048 × 2048 = 4 MiB.
        let expected = usize::from(width) * usize::from(height);
        let mut pixels = vec![0u8; expected];
        let mut state = Box::new(DecompressorOxide::new());
        let (status, consumed, produced) = decompress(
            &mut state,
            r.0,
            &mut pixels,
            0,
            TINFL_FLAG_PARSE_ZLIB_HEADER | TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
        );
        if status != TINFLStatus::Done || produced != expected || consumed != r.0.len() {
            return Err(AtlasError::BadPixels);
        }

        Ok(GlyphAtlas {
            width,
            height,
            pixels,
            glyphs,
            kerning,
            icons,
        })
    }

    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// `width × height` bytes, one per pixel, 128 on the glyph edge.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn glyph(&self, w: FontWeight, c: char) -> Option<&GlyphInfo> {
        let key = (w as u8, c as u32);
        let i = self.glyphs.binary_search_by(|(k, _)| k.cmp(&key)).ok()?;
        Some(&self.glyphs[i].1)
    }

    /// Kerning adjustment in pixels at [`GLYPH_EM_PX`], 0 when the pair has none.
    pub fn kerning(&self, w: FontWeight, left: char, right: char) -> f32 {
        let key = (w as u8, left as u32, right as u32);
        match self.kerning.binary_search_by(|(k, _)| k.cmp(&key)) {
            Ok(i) => self.kerning[i].1,
            Err(_) => 0.0,
        }
    }

    pub fn icon(&self, k: IconKind) -> Option<Rect> {
        self.icons[k as usize]
    }

    /// A fake atlas for tests: every char of U+0020..=U+024F in both weights,
    /// one pixel each, fixed advance, no kerning, every icon.
    #[cfg(any(test, feature = "test-util"))]
    pub fn test_monospace(advance: f32) -> GlyphAtlas {
        let one = Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        };
        let info = GlyphInfo {
            rect: one,
            left: 0,
            top: 0,
            advance,
        };
        let mut glyphs = Vec::new();
        for weight in 0..2u8 {
            for cp in 0x20..=0x24Fu32 {
                glyphs.push(((weight, cp), info));
            }
        }
        let icons = [Some(one); ICON_KINDS];
        GlyphAtlas {
            width: 1,
            height: 1,
            pixels: vec![255],
            glyphs,
            kerning: Vec::new(),
            icons,
        }
    }
}

#[cfg(test)]
mod tests;
