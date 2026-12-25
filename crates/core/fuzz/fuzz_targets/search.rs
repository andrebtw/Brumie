// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

use brumie_core::search::SearchIndex;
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
    let _ = ix.block_start(0);
    let _ = ix.block_start(u32::MAX);
});
