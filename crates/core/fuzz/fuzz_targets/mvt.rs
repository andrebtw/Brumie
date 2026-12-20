// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

use brumie_core::mvt::{decode, decode_geometry};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(tile) = decode(data) {
        for layer in &tile.layers {
            for f in &layer.features {
                let _ = decode_geometry(f.kind, &f.geometry);
                let _ = layer.tag(f, "class");
            }
        }
    }
});
