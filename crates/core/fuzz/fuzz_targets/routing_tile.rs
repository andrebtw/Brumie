// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

use brumie_core::routing::{RoutingSection, TileView};
use libfuzzer_sys::fuzz_target;

fn walk(t: &TileView) {
    for i in 0..t.node_count().min(256) {
        let _ = t.node(i);
        let _ = t.transitions(i).count();
        if let Some(r) = t.node_edges(i) {
            for e in r {
                let _ = t.edge(e);
            }
        }
    }
    for e in 0..t.edge_count().min(256) {
        let _ = t.edge(e);
        if let Some(info) = t.edge_info(e) {
            let _ = (info.name.len(), info.road_ref.len());
            let _ = info.shape().count();
            let _ = info.lanes().count();
        }
        // The single-pass shape reader agrees with edge_info.
        let stored = t.edge_shape(e).and_then(|s| {
            let mut pts: Vec<_> = s.points().collect();
            if s.reversed {
                pts.reverse();
            }
            (pts.len() == usize::from(s.count)).then_some(pts)
        });
        let info = t.edge_info(e).map(|i| i.shape().collect::<Vec<_>>());
        assert!(stored == info, "edge_shape disagrees with edge_info");
    }
    // Out-of-range indices.
    let _ = (t.node(u32::MAX), t.node_edges(u32::MAX), t.edge(u32::MAX), t.edge_info(u32::MAX));
    let _ = t.edge_shape(u32::MAX).map(|s| s.points().count());
    let _ = t.transitions(u32::MAX).count();
}

fuzz_target!(|data: &[u8]| {
    if let Ok(t) = TileView::parse(data) {
        walk(&t);
    }
    if let Ok(s) = RoutingSection::open(data) {
        // Look up the keys the directory itself names, plus misses.
        for i in 0..64usize {
            let o = 12 + i * 20;
            let Some(e) = data.get(o..o + 8) else { break };
            let tile = u32::from_le_bytes([e[4], e[5], e[6], e[7]]);
            if let Some(bytes) = s.tile(e[0], tile) {
                if let Ok(t) = TileView::parse(bytes) {
                    walk(&t);
                }
            }
            let _ = s.tile(e[0], tile.wrapping_add(1));
        }
    }
});
