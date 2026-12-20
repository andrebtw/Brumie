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
});
