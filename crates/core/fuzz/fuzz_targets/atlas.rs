// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

use brumie_core::atlas::{FontWeight, GlyphAtlas, IconKind};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(a) = GlyphAtlas::parse(data) else {
        return;
    };
    let (w, h) = a.size();
    assert_eq!(a.pixels().len(), usize::from(w) * usize::from(h));
    for weight in [FontWeight::SemiBold, FontWeight::Bold] {
        for c in ['A', 'V', ' ', 'é', '\u{0}', '\u{10FFFF}'] {
            if let Some(g) = a.glyph(weight, c) {
                assert!(u32::from(g.rect.x) + u32::from(g.rect.w) <= u32::from(w));
                assert!(u32::from(g.rect.y) + u32::from(g.rect.h) <= u32::from(h));
            }
            let _ = a.kerning(weight, c, 'V');
        }
    }
    for k in [
        IconKind::Fallback,
        IconKind::Disc,
        IconKind::Pharmacy,
        IconKind::Grocery,
        IconKind::Bakery,
        IconKind::Restaurant,
        IconKind::Fuel,
        IconKind::Parking,
    ] {
        if let Some(r) = a.icon(k) {
            assert!(u32::from(r.x) + u32::from(r.w) <= u32::from(w));
            assert!(u32::from(r.y) + u32::from(r.h) <= u32::from(h));
        }
    }
});
