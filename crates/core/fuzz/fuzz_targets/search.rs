// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

use brumie_core::geo::LonLat;
use brumie_core::search::{
    MAX_NEARBY, MAX_RESULTS, SearchIndex, SearchScratch, category_of_query, nearest_in_category,
    search,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(ix) = SearchIndex::open(data) else {
        return;
    };
    for i in 0..ix.entry_count().min(256) {
        let _ = ix.entry(i);
        let _ = ix.house_numbers(i).count();
    }
    // Out-of-range ids.
    let _ = (ix.entry(u32::MAX), ix.house_numbers(u32::MAX).count());
    let mut dict = ix.dict();
    let mut lists = 0;
    let mut seen = 0u32;
    let mut prev: Vec<u8> = Vec::new();
    while let Some((token, postings)) = dict.next() {
        assert!(!token.is_empty() && token.len() <= 48);
        assert!(seen == 0 || prev.as_slice() < token);
        prev.clear();
        prev.extend_from_slice(token);
        seen += 1;
        assert!(seen <= ix.token_count());
        if lists < 64 {
            lists += 1;
            let mut last = None;
            for (id, _) in ix.postings(postings).take(4096) {
                assert!(id < ix.entry_count());
                assert!(last.is_none_or(|l| l < id));
                last = Some(id);
            }
        }
    }
    // Feature ids from the input.
    for chunk in data.rchunks_exact(8).take(64) {
        let id = u64::from_le_bytes(chunk.try_into().unwrap());
        assert!(
            ix.entry_of_feature(id)
                .is_none_or(|e| e < ix.entry_count())
        );
    }
    let _ = ix.block_start(0);
    let _ = ix.block_start(u32::MAX);

    // Queries on the (possibly hostile) section never panic.
    let mut scratch = SearchScratch::new();
    let reference = LonLat {
        lon: 3.08,
        lat: 45.77,
    };
    // The input's tail (the head must hold the header) as a query of its own.
    let own = String::from_utf8_lossy(&data[data.len().saturating_sub(24)..]);
    for q in [
        "a",
        "rue de la",
        "12 jaude",
        // A separate suffix letter, and an 8+ letter word (distance 2).
        "10 b rue jaude",
        "boulengeire",
        &own,
    ] {
        let results = search(&ix, q, reference, &mut scratch, MAX_RESULTS);
        assert!(results.len() <= MAX_RESULTS);
        let _ = category_of_query(q);
    }
    for category in [0, 1, 45, u16::MAX] {
        let near = nearest_in_category(&ix, category, reference, MAX_NEARBY);
        assert!(near.len() <= MAX_NEARBY);
        assert!(
            near.iter()
                .all(|&id| ix.entry(id).is_some_and(|e| e.category == category))
        );
    }
});
