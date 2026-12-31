// SPDX-License-Identifier: GPL-3.0-or-later
//! The places of one category nearest to a point.

use alloc::collections::BinaryHeap;
use alloc::vec::Vec;

use super::format::{Postings, SearchIndex};
use super::query::{MAX_POSTINGS_SCANNED, distance_cos};
use crate::geo::LonLat;

/// Most places [`nearest_in_category`] returns.
pub const MAX_NEARBY: usize = 100;

/// The `max` (at most [`MAX_NEARBY`]) places of `category` nearest to
/// `reference`, as entry ids, nearest first.
///
/// Reads the entries indexed under the category's first word, at most
/// [`MAX_POSTINGS_SCANNED`]; those with the word in their name only are left
/// out. Allocates for `max` places whatever the index holds.
pub fn nearest_in_category(
    index: &SearchIndex,
    category: u16,
    reference: LonLat,
    max: usize,
) -> Vec<u32> {
    let max = max.min(MAX_NEARBY);
    let word = super::category(category).and_then(|c| c.words.first());
    let Some(postings) = word.and_then(|w| postings_of(index, w.as_bytes())) else {
        return Vec::new();
    };
    if max == 0 {
        return Vec::new();
    }
    let cos_lat = libm::cos(reference.lat.to_radians());
    // (millimetres, id), the farthest on top.
    let mut nearest: BinaryHeap<(u64, u32)> = BinaryHeap::with_capacity(max);
    let ids = index.postings(postings).take(MAX_POSTINGS_SCANNED as usize);
    for (id, _) in ids {
        let Some(e) = index.entry(id).filter(|e| e.category == category) else {
            continue;
        };
        let mm = (distance_cos(reference, e.pos, cos_lat) * 1000.0) as u64;
        if nearest.len() < max {
            nearest.push((mm, id));
        } else if let Some(mut farthest) = nearest.peek_mut()
            && (mm, id) < *farthest
        {
            *farthest = (mm, id);
        }
    }
    let sorted = nearest.into_sorted_vec();
    sorted.into_iter().map(|(_, id)| id).collect()
}

/// The posting list of `token`, which is in normal form.
fn postings_of(index: &SearchIndex, token: &[u8]) -> Option<Postings> {
    let mut dict = index.dict();
    while let Some((t, postings)) = dict.next() {
        // The tokens are in ascending order.
        if t >= token {
            return (t == token).then_some(postings);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::{BuildEntry, EntryKind, IndexBuilder};
    use alloc::string::String;
    use alloc::vec;

    const HERE: LonLat = LonLat {
        lon: 3.08,
        lat: 45.77,
    };

    fn add(b: &mut IndexBuilder, name: &str, category: u16, east: f64) -> u32 {
        b.add(BuildEntry {
            kind: EntryKind::Place,
            category,
            commune: None,
            pos: LonLat {
                lon: HERE.lon + east,
                lat: HERE.lat,
            },
            name: name.into(),
            detail: String::new(),
            street: String::new(),
            house: None,
            features: vec![],
            search_context: vec![],
            numbers: vec![],
        })
    }

    #[test]
    fn nearest_in_category_is_sorted_and_capped() {
        let mut b = IndexBuilder::new();
        for i in 0..300_u32 {
            // Shuffled distances, on both sides.
            let far = f64::from((i * 7) % 300 + 1) * 1e-4;
            add(&mut b, "", 8, if i % 2 == 0 { far } else { -far });
            // Nearer, and found by the same word.
            add(&mut b, "Parking de la Pharmacie", 29, 1e-6);
        }
        let bytes = b.finish();
        let ix = SearchIndex::open(&bytes).unwrap();
        let east = |id: &u32| (ix.entry(*id).unwrap().pos.lon - HERE.lon).abs();

        let all = nearest_in_category(&ix, 8, HERE, usize::MAX);
        assert_eq!(all.len(), MAX_NEARBY);
        assert!(all.iter().all(|&id| ix.entry(id).unwrap().category == 8));
        assert!(all.windows(2).all(|w| east(&w[0]) < east(&w[1])));
        // The nearest 100 of the 300, not any 100.
        assert!((east(&all[99]) - 100e-4).abs() < 1e-6);

        assert_eq!(nearest_in_category(&ix, 8, HERE, 3), all[..3]);
        assert!(nearest_in_category(&ix, 8, HERE, 0).is_empty());
    }

    #[test]
    fn nearest_in_category_without_places() {
        let mut b = IndexBuilder::new();
        let bakery = add(&mut b, "", 1, 0.0);
        add(&mut b, "Rue du Musée", 0, 0.0);
        let bytes = b.finish();
        let ix = SearchIndex::open(&bytes).unwrap();
        assert_eq!(nearest_in_category(&ix, 1, HERE, 10), [bakery]);
        // No such place, a street with the word, no such category.
        for category in [8, 40, 0, u16::MAX] {
            assert!(nearest_in_category(&ix, category, HERE, 10).is_empty());
        }
    }
}
