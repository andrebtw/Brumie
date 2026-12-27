// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

use brumie_core::geo::TileId;
use brumie_core::labels::{MAX_LABEL_CHARS, MAX_TILE_CANDIDATES, extract};
use brumie_core::mvt::{decode, decode_geometry};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(tile) = decode(data) {
        let labels = extract(&tile, TileId { z: 14, x: 8000, y: 5600 });
        assert!(labels.len() <= MAX_TILE_CANDIDATES);
        assert!(labels.iter().all(|l| l.text.chars().count() <= MAX_LABEL_CHARS));
        for layer in &tile.layers {
            for f in &layer.features {
                let _ = decode_geometry(f.kind, &f.geometry);
                let _ = layer.tag(f, "class");
            }
        }
    }
});
