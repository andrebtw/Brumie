// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

use brumie_core::geo::TileId;
use brumie_core::pmtiles::PmTiles;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(pm) = PmTiles::open(data) else { return };
    for z in 0..=2u8 {
        for x in 0..(1u32 << z) {
            for y in 0..(1u32 << z) {
                let _ = pm.tile(TileId { z, x, y });
            }
        }
    }
    // 32 ids derived from the input with an LCG; deliberately includes invalid ones.
    let mut s = data.iter().fold(0x9e37_79b9_7f4a_7c15u64, |a, &b| {
        a.wrapping_mul(6364136223846793005).wrapping_add(u64::from(b) + 1)
    });
    for _ in 0..32 {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let z = ((s >> 59) as u8) % 33;
        let x = (s >> 8) as u32 & if z < 32 { (1u32 << z).wrapping_sub(1) } else { u32::MAX };
        let y = (s >> 28) as u32 & if z < 32 { (1u32 << z).wrapping_sub(1) } else { u32::MAX };
        let _ = pm.tile(TileId { z, x, y });
    }
    // 32 more ids that are always valid: z within the header's zoom range, x/y inside 2^z.
    let h = pm.header();
    let (lo, hi) = (h.min_zoom.min(31), h.max_zoom.min(31));
    if lo <= hi {
        for _ in 0..32 {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let z = lo + ((s >> 56) as u8) % (hi - lo + 1);
            let mask = (1u32 << z) - 1;
            let x = (s >> 8) as u32 & mask;
            let y = (s >> 28) as u32 & mask;
            let _ = pm.tile(TileId { z, x, y });
        }
    }
});
