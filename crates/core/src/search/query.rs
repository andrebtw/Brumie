// SPDX-License-Identifier: GPL-3.0-or-later
//! Query engine: turns a typed query into ranked entries of a search section.
//!
//! # Steps
//!
//! 1. The query is cut to [`MAX_QUERY_BYTES`] and normalized with
//!    [`tokenize`]; words past [`MAX_QUERY_WORDS`] are dropped. The last word
//!    is still being typed: it is matched in its folded raw form (as a prefix)
//!    and, when it is an abbreviation, in its expanded form too.
//! 2. One dictionary pass ([`fuzzy::collect`]) gives each word at most
//!    [`MAX_WORD_CANDIDATES`] matching tokens, each with a [`Tier`].
//! 3. Up to two readings are intersected:
//!    * the **name reading**: every word is required, except stop words
//!      (unless the query holds nothing else);
//!    * the **house reading**, when the first word (else the last) is a house
//!      number (`12`, `12bis`, `12 b`) and other words remain: those other
//!      words, streets only, with the number looked up in the street's table.
//!      A number that is the last word is still being typed (it may be the
//!      start of `1945` in a street name): the house reading then pays the
//!      prefix tier, so on a tie the name reading wins. A separate letter
//!      after the number (`12 b`) may be the start of the street type
//!      (`12 r de la paix`): when the street lacks `12 B` but has `12`, `12`
//!      is found.
//!
//!    Each required word is a merged ascending stream over its candidates'
//!    posting lists (a heap of cursors); the streams are leapfrog-intersected.
//!    At most [`MAX_POSTINGS_SCANNED`] postings are decoded per query.
//! 4. Each match is scored: per required word, the best of its candidates
//!    containing the entry, `tier * 10 + 15` if that token is a context
//!    token. Lower is better. Order: score, then entry kind (commune, then
//!    street or locality, then place; a place whose own category words hold
//!    a query word comes first, and when a query word is a category word,
//!    other places rank with streets), then distance to the reference. An
//!    entry found by both readings keeps the name reading unless the house
//!    reading scores lower.
//!
//! # Memory
//!
//! Every buffer lives in a caller-owned [`SearchScratch`], sized once to the
//! caps; nothing grows with the index or the number of matches. Only the
//! query's own tokens and the returned results (at most [`MAX_RESULTS`]) are
//! allocated per call. Within the house reading, distance is measured to the
//! street's position so the number is looked up only for the final results.

use alloc::collections::BinaryHeap;
use alloc::collections::binary_heap::PeekMut;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Reverse;

use super::format::{Entry, EntryKind, Postings, PostingsCursor, SearchIndex};
use super::fuzzy::{self, MAX_WORD_CANDIDATES, Tier, WordQuery};
use super::{MAX_TOKEN_BYTES, expand, fold_into, is_category_word, is_stop_word, tokenize};
use crate::geo::LonLat;

/// Longest query in bytes; longer queries are cut at a char boundary.
pub const MAX_QUERY_BYTES: usize = 128;
/// Most query words used; later words are dropped.
pub const MAX_QUERY_WORDS: usize = 8;
/// Most results returned.
pub const MAX_RESULTS: usize = 16;
/// Most postings decoded by one query, over all readings.
pub const MAX_POSTINGS_SCANNED: u32 = 2_000_000;

/// Score of a word per tier step (exact 0, prefix 10, typo 20 or 30).
const TIER_WEIGHT: u8 = 10;
/// Added when a word matches a context token (commune name or postcode).
const CONTEXT_PENALTY: u8 = 15;
/// Most tokens `tokenize` can make from [`MAX_QUERY_BYTES`] bytes.
const MAX_TOKENS: usize = MAX_QUERY_BYTES / 2 + 1;
/// Room for the folded query (folding can lengthen a char).
const FOLDED_BYTES: usize = MAX_QUERY_BYTES * 4;
const SLOTS: usize = MAX_QUERY_WORDS * MAX_WORD_CANDIDATES;
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// One search result. Strings borrow the search section.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SearchResult<'a> {
    pub id: u32,
    pub entry: Entry<'a>,
    /// The house number's position when one was asked and the street has
    /// numbers (the nearest one when the number is missing), else the
    /// entry's position.
    pub pos: LonLat,
    /// The house number asked for, as `(number, suffix code)`.
    pub house: Option<(u16, u8)>,
    /// False when a house number was asked and the street lacks it.
    pub number_found: bool,
    /// Text score, lower is better.
    pub score: u32,
}

/// The current posting of one candidate list in a word's merged stream.
/// Ordered by id first, so a min-heap yields the smallest id.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Head {
    id: u32,
    score: u8,
    slot: u16,
}

#[derive(Clone, Copy, Default)]
struct Slot {
    cur: PostingsCursor,
    /// `tier * TIER_WEIGHT` of the candidate token.
    base: u8,
}

/// A match kept in the top list.
#[derive(Clone, Copy)]
struct Hit {
    id: u32,
    score: u32,
    rank: u8,
    dist: u32,
    house: Option<(u16, u8)>,
}

impl Hit {
    fn key(&self) -> (u32, u8, u32, u32) {
        (self.score, self.rank, self.dist, self.id)
    }
}

/// Intersection state: cursors, per-word heaps and the top list.
struct Scan {
    slots: Vec<Slot>,
    heaps: Vec<BinaryHeap<Reverse<Head>>>,
    top: Vec<Hit>,
    budget: u32,
}

/// Caller-owned buffers for [`search`], sized once to the caps and reused.
pub struct SearchScratch {
    tokens: Vec<String>,
    folded: String,
    cands: Vec<Vec<(Postings, Tier)>>,
    scan: Scan,
}

impl Default for SearchScratch {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchScratch {
    pub fn new() -> Self {
        SearchScratch {
            tokens: Vec::with_capacity(MAX_TOKENS),
            folded: String::with_capacity(FOLDED_BYTES),
            cands: (0..MAX_QUERY_WORDS)
                .map(|_| Vec::with_capacity(MAX_WORD_CANDIDATES))
                .collect(),
            scan: Scan {
                slots: alloc::vec![Slot::default(); SLOTS],
                heaps: (0..MAX_QUERY_WORDS)
                    .map(|_| BinaryHeap::with_capacity(MAX_WORD_CANDIDATES))
                    .collect(),
                top: Vec::with_capacity(MAX_RESULTS),
                budget: 0,
            },
        }
    }

    /// Sum of every buffer's capacity (the query's own token strings aside).
    #[cfg(test)]
    fn capacity_sum(&self) -> usize {
        self.tokens.capacity()
            + self.folded.capacity()
            + self.cands.capacity()
            + self.cands.iter().map(Vec::capacity).sum::<usize>()
            + self.scan.slots.capacity()
            + self.scan.heaps.capacity()
            + self
                .scan
                .heaps
                .iter()
                .map(BinaryHeap::capacity)
                .sum::<usize>()
            + self.scan.top.capacity()
    }
}

/// Searches `index` for `query`. Results are ranked best first; at most
/// `max_results` (clamped to [`MAX_RESULTS`]). `reference` orders results of
/// equal text score by distance.
pub fn search<'a>(
    index: &SearchIndex<'a>,
    query: &str,
    reference: LonLat,
    scratch: &mut SearchScratch,
    max_results: usize,
) -> Vec<SearchResult<'a>> {
    run(
        index,
        query,
        reference,
        scratch,
        max_results,
        MAX_POSTINGS_SCANNED,
    )
}

fn run<'a>(
    index: &SearchIndex<'a>,
    query: &str,
    reference: LonLat,
    scratch: &mut SearchScratch,
    max_results: usize,
    budget: u32,
) -> Vec<SearchResult<'a>> {
    let k = max_results.min(MAX_RESULTS);
    let SearchScratch {
        tokens,
        folded,
        cands,
        scan,
    } = scratch;
    scan.top.clear();
    scan.budget = budget;
    let query = cut(query, MAX_QUERY_BYTES);
    tokenize(query, tokens);
    let n = tokens.len().min(MAX_QUERY_WORDS);
    if k == 0 || n == 0 {
        return Vec::new();
    }
    // The last word is still being typed unless later words were dropped.
    let typing = tokens.len() <= MAX_QUERY_WORDS;
    fold_into(query, folded);
    let raw_last = cut(last_word(folded), MAX_TOKEN_BYTES);
    let words: [WordQuery; MAX_QUERY_WORDS] = core::array::from_fn(|i| {
        if i + 1 == n && typing && !raw_last.is_empty() {
            WordQuery {
                text: raw_last.as_bytes(),
                alt: expand(raw_last),
                is_last: true,
            }
        } else {
            WordQuery {
                text: tokens.get(i).map_or(&[], |t| t.as_bytes()),
                alt: None,
                is_last: false,
            }
        }
    });
    fuzzy::collect(index, &words[..n], &mut cands[..n]);

    let toks = &tokens[..n];
    let category = toks.iter().any(|t| is_category_word(t));
    let ctx = Ctx {
        index,
        cands,
        toks,
        reference,
        cos_lat: libm::cos(reference.lat.to_radians()),
        category,
        k,
    };
    let (order, m) = required(toks, cands, n, n);
    ctx.reading(scan, &order[..m], None, 0);
    let mut loose = false;
    if let Some(span) = house_span(toks) {
        loose = span.loose;
        let (order, m) = required(toks, cands, span.start, span.end);
        // A number still being typed may be the start of a name word.
        let penalty = if typing && span.end == n {
            u32::from(TIER_WEIGHT)
        } else {
            0
        };
        ctx.reading(scan, &order[..m], Some(span.house), penalty);
    }

    scan.top.sort_unstable_by_key(Hit::key);
    let mut out = Vec::with_capacity(scan.top.len());
    for h in &scan.top {
        let Some(entry) = index.entry(h.id) else {
            continue;
        };
        let (pos, number_found, house) = match h.house {
            Some(house) => {
                let (pos, found, house) = locate(index, h.id, entry.pos, house, loose);
                (pos, found, Some(house))
            }
            None => (entry.pos, true, None),
        };
        out.push(SearchResult {
            id: h.id,
            entry,
            pos,
            house,
            number_found,
            score: h.score,
        });
    }
    out
}

/// Cuts `s` to at most `max` bytes at a char boundary.
pub(super) fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// The last run of letters and digits in `s` (the raw last word, as
/// `tokenize` splits it).
pub(super) fn last_word(s: &str) -> &str {
    let s = s.trim_end_matches(|c: char| !c.is_alphanumeric());
    let start = s
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_alphanumeric())
        .map_or(0, |(i, c)| i + c.len_utf8());
    &s[start..]
}

/// The required words of a reading made of every word outside
/// `skip_start..skip_end`, cheapest first (fewest postings, by the
/// untrusted counts, which only order the work).
fn required(
    toks: &[String],
    cands: &[Vec<(Postings, Tier)>],
    skip_start: usize,
    skip_end: usize,
) -> ([usize; MAX_QUERY_WORDS], usize) {
    let kept = |i: &usize| *i < skip_start || *i >= skip_end;
    let all_stop = (0..toks.len()).filter(kept).all(|i| is_stop_word(&toks[i]));
    let mut order = [0; MAX_QUERY_WORDS];
    let mut m = 0;
    for i in (0..toks.len()).filter(kept) {
        if all_stop || !is_stop_word(&toks[i]) {
            order[m] = i;
            m += 1;
        }
    }
    let cost = |w: &usize| -> u64 { cands[*w].iter().map(|c| u64::from(c.0.count)).sum() };
    order[..m].sort_unstable_by_key(cost);
    (order, m)
}

/// `12`, `12bis`, `12b` as `(number, suffix code, digits only)`.
fn house_token(t: &str) -> Option<(u16, u8, bool)> {
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=4).contains(&digits) {
        return None;
    }
    let number = t[..digits].parse().ok()?;
    let rest = &t[digits..];
    Some((
        number,
        suffix_word(rest).or(rest.is_empty().then_some(0))?,
        rest.is_empty(),
    ))
}

/// Suffix code of a separate suffix word: `bis`, `ter`, `quater`,
/// `quinquies` or one letter.
fn suffix_word(t: &str) -> Option<u8> {
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    super::parse_suffix(t)
}

/// The words taken as a house number.
struct HouseSpan {
    start: usize,
    end: usize,
    /// `(number, suffix code)`.
    house: (u16, u8),
    /// A separate one-letter word was merged as the suffix (`12 b`): it may
    /// be the start of a street word instead (`12 r de la paix`).
    loose: bool,
}

/// The words taken as a house number: the first word if it qualifies, else
/// the last, and never every word. Digits followed by a separate suffix word
/// (`12 b`) are merged.
fn house_span(toks: &[String]) -> Option<HouseSpan> {
    let n = toks.len();
    if n < 2 {
        return None;
    }
    let merged = |start: usize, num: u16, word: &str| {
        let s = suffix_word(word)?;
        Some(HouseSpan {
            start,
            end: start + 2,
            house: (num, s),
            loose: word.len() == 1,
        })
    };
    let single = |i: usize, num: u16, suf: u8| HouseSpan {
        start: i,
        end: i + 1,
        house: (num, suf),
        loose: false,
    };
    if let Some((num, suf, digits_only)) = house_token(&toks[0]) {
        if digits_only
            && n > 2
            && let Some(span) = merged(0, num, &toks[1])
        {
            return Some(span);
        }
        return Some(single(0, num, suf));
    }
    if n > 2
        && let Some((num, _, true)) = house_token(&toks[n - 2])
        && let Some(span) = merged(n - 2, num, &toks[n - 1])
    {
        return Some(span);
    }
    let (num, suf, _) = house_token(&toks[n - 1])?;
    Some(single(n - 1, num, suf))
}

/// The position of `house` on street `id`, whether it exists and the house
/// returned. When `loose` and the lettered number is missing, the plain
/// number is found instead. Else the nearest number (by numeric distance),
/// else the street's position.
fn locate(
    index: &SearchIndex,
    id: u32,
    street: LonLat,
    house: (u16, u8),
    loose: bool,
) -> (LonLat, bool, (u16, u8)) {
    let mut best: Option<(u16, LonLat)> = None;
    let mut plain: Option<LonLat> = None;
    for h in index.house_numbers(id) {
        if (h.number, h.suffix) == house {
            return (h.pos, true, house);
        }
        if loose && plain.is_none() && (h.number, h.suffix) == (house.0, 0) {
            plain = Some(h.pos);
        }
        let d = h.number.abs_diff(house.0);
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, h.pos));
        }
    }
    if let Some(p) = plain {
        return (p, true, (house.0, 0));
    }
    (best.map_or(street, |(_, p)| p), false, house)
}

/// Equirectangular distance in metres; `cos_lat` is the cosine of `a`'s latitude.
pub(super) fn distance_cos(a: LonLat, b: LonLat, cos_lat: f64) -> f64 {
    let mut dlon = b.lon - a.lon;
    if dlon > 180.0 {
        dlon -= 360.0;
    } else if dlon < -180.0 {
        dlon += 360.0;
    }
    let x = dlon.to_radians() * cos_lat;
    let y = (b.lat - a.lat).to_radians();
    EARTH_RADIUS_M * libm::sqrt(x * x + y * y)
}

#[cfg(test)]
fn distance_m(a: LonLat, b: LonLat) -> f64 {
    distance_cos(a, b, libm::cos(a.lat.to_radians()))
}

/// The next posting of `slot` with id at least `target`, as `(id, score)`.
/// `None` when the list ends or the scan budget is spent.
fn advance(
    index: &SearchIndex,
    slot: &mut Slot,
    target: u32,
    budget: &mut u32,
) -> Option<(u32, u8)> {
    loop {
        if *budget == 0 {
            return None;
        }
        let (id, context) = index.next_posting(&mut slot.cur)?;
        *budget -= 1;
        if id >= target {
            let penalty = if context { CONTEXT_PENALTY } else { 0 };
            return Some((id, slot.base + penalty));
        }
    }
}

/// Moves a word's stream to its first id at least `target` and returns it.
fn seek(
    index: &SearchIndex,
    heap: &mut BinaryHeap<Reverse<Head>>,
    slots: &mut [Slot],
    target: u32,
    budget: &mut u32,
) -> Option<u32> {
    loop {
        let mut top = heap.peek_mut()?;
        if top.0.id >= target {
            return Some(top.0.id);
        }
        let slot = top.0.slot;
        match advance(index, &mut slots[usize::from(slot)], target, budget) {
            Some((id, score)) => top.0 = Head { id, score, slot },
            None => {
                PeekMut::pop(top);
            }
        }
    }
}

/// Best score of a word's stream at `id` (its current id), moving past it.
fn take(
    index: &SearchIndex,
    heap: &mut BinaryHeap<Reverse<Head>>,
    slots: &mut [Slot],
    id: u32,
    budget: &mut u32,
) -> u32 {
    let mut best = u8::MAX;
    while let Some(mut top) = heap.peek_mut() {
        if top.0.id != id {
            break;
        }
        best = best.min(top.0.score);
        let slot = top.0.slot;
        // Ids are below 1 << 24: no overflow.
        match advance(index, &mut slots[usize::from(slot)], id + 1, budget) {
            Some((next, score)) => {
                top.0 = Head {
                    id: next,
                    score,
                    slot,
                }
            }
            None => {
                PeekMut::pop(top);
            }
        }
    }
    u32::from(best)
}

/// What every reading of one query shares.
struct Ctx<'c, 'a> {
    index: &'c SearchIndex<'a>,
    cands: &'c [Vec<(Postings, Tier)>],
    /// The query words, in normal form.
    toks: &'c [String],
    reference: LonLat,
    cos_lat: f64,
    /// True when a query word is a category word.
    category: bool,
    k: usize,
}

impl Ctx<'_, '_> {
    /// Kind order of an entry: commune, then street or locality, then place.
    /// A place whose own category words hold a query word ranks first; with
    /// a category word in the query, other places rank with streets.
    fn rank(&self, e: &Entry) -> u8 {
        match e.kind {
            EntryKind::Commune => 0,
            EntryKind::Street | EntryKind::Locality => 1,
            EntryKind::Place if !self.category => 2,
            EntryKind::Place => {
                let own = super::category(e.category)
                    .is_some_and(|c| self.toks.iter().any(|t| c.words.contains(&t.as_str())));
                if own { 0 } else { 1 }
            }
        }
    }

    /// Intersects the streams of the `order` words and offers each match to
    /// the top list, its score raised by `penalty`. A `house` reading keeps
    /// streets only.
    fn reading(&self, scan: &mut Scan, order: &[usize], house: Option<(u16, u8)>, penalty: u32) {
        let Scan {
            slots,
            heaps,
            top,
            budget,
        } = scan;
        if order.is_empty() {
            return;
        }
        for &w in order {
            let heap = &mut heaps[w];
            heap.clear();
            for (j, (p, tier)) in self.cands[w].iter().enumerate() {
                let s = w * MAX_WORD_CANDIDATES + j;
                let slot = &mut slots[s];
                *slot = Slot {
                    cur: self.index.cursor(*p),
                    base: *tier as u8 * TIER_WEIGHT,
                };
                if let Some((id, score)) = advance(self.index, slot, 0, budget) {
                    heap.push(Reverse(Head {
                        id,
                        score,
                        slot: s as u16,
                    }));
                }
            }
        }
        let m = order.len();
        let mut target = 0u32;
        'scan: loop {
            // Leapfrog: raise `target` until every stream stands on it.
            let mut agreed = 0;
            let mut i = 0;
            loop {
                let w = order[i];
                let Some(t) = seek(self.index, &mut heaps[w], slots, target, budget) else {
                    break 'scan;
                };
                if t == target {
                    agreed += 1;
                } else {
                    target = t;
                    agreed = 1;
                }
                if agreed == m {
                    break;
                }
                i = (i + 1) % m;
            }
            let mut score = penalty;
            for &w in order {
                score += take(self.index, &mut heaps[w], slots, target, budget);
            }
            self.offer(top, target, score, house);
            target += 1;
        }
    }

    fn offer(&self, top: &mut Vec<Hit>, id: u32, score: u32, house: Option<(u16, u8)>) {
        let Some(e) = self.index.entry(id) else {
            return;
        };
        if house.is_some() && e.kind != EntryKind::Street {
            return;
        }
        let hit = Hit {
            id,
            score,
            rank: self.rank(&e),
            dist: distance_cos(self.reference, e.pos, self.cos_lat) as u32,
            house,
        };
        // Same entry from the name reading: it wins unless this scores lower.
        if let Some(old) = top.iter_mut().find(|h| h.id == id) {
            if score < old.score {
                *old = hit;
            }
            return;
        }
        if top.len() < self.k {
            top.push(hit);
        } else if let Some(worst) = top.iter_mut().max_by_key(|h| h.key())
            && hit.key() < worst.key()
        {
            *worst = hit;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::format::ENTRY_SIZE;
    use crate::search::{BuildEntry, EntryKind, HouseNumber, IndexBuilder};
    use alloc::string::{String, ToString};
    use alloc::vec;

    const fn ll(lon: f64, lat: f64) -> LonLat {
        LonLat { lon, lat }
    }

    // Entry ids, in insertion order.
    const CLERMONT: u32 = 0;
    const CHAMALIERES: u32 = 1;
    const JAUDE: u32 = 2;
    const BLATIN: u32 = 3;
    const JAURES_CF: u32 = 4;
    const JAURES_CH: u32 = 5;
    const NOVEMBRE: u32 = 6;
    const MAI: u32 = 7;
    const RUE_BOULANGERIE: u32 = 8;
    const FUEL: u32 = 9;
    const DUPONT: u32 = 10;
    const FOURNIL: u32 = 11;
    const PHARMACY: u32 = 12;
    /// Filler 7, "Avenue de Royat".
    const ROYAT: u32 = 20;
    // After the 17 fillers (ids 13..=29).
    const BUS_GARE: u32 = 30;
    const STATION: u32 = 31;
    const CAFE_MAIRIE: u32 = 32;
    const TOWNHALL: u32 = 33;

    const CENTER: LonLat = ll(3.0830, 45.7775);
    const JAURES_CF_POS: LonLat = ll(3.0950, 45.7850);
    const JAURES_CH_POS: LonLat = ll(3.0640, 45.7760);
    const BLATIN_POS: LonLat = ll(3.0780, 45.7720);
    const BLATIN_2: LonLat = ll(3.0782, 45.7721);
    const BLATIN_10: LonLat = ll(3.0790, 45.7725);
    const BLATIN_10_BIS: LonLat = ll(3.0791, 45.7726);
    const RUE_BOULANGERIE_POS: LonLat = ll(3.0700, 45.7900);

    fn near(a: LonLat, b: LonLat) -> bool {
        (a.lon - b.lon).abs() < 1e-6 && (a.lat - b.lat).abs() < 1e-6
    }

    fn hn(number: u16, suffix: u8, pos: LonLat) -> HouseNumber {
        HouseNumber {
            number,
            suffix,
            pos,
        }
    }

    fn commune_of(c: Option<u32>) -> (&'static str, &'static [&'static str]) {
        match c {
            Some(CLERMONT) => ("63000 Clermont-Ferrand", &["Clermont-Ferrand", "63000"]),
            Some(CHAMALIERES) => ("63400 Chamalières", &["Chamalières", "63400"]),
            _ => ("", &[]),
        }
    }

    fn add(
        b: &mut IndexBuilder,
        kind: EntryKind,
        name: &str,
        commune: Option<u32>,
        pos: LonLat,
        category: u16,
        numbers: Vec<HouseNumber>,
    ) -> u32 {
        let (context, sc) = commune_of(commune);
        b.add(BuildEntry {
            kind,
            category,
            commune,
            pos,
            name: name.to_string(),
            detail: context.to_string(),
            street: String::new(),
            house: None,
            features: vec![],
            search_context: sc.iter().map(|s| s.to_string()).collect(),
            numbers,
        })
    }

    fn street(b: &mut IndexBuilder, name: &str, c: u32, pos: LonLat) -> u32 {
        add(b, EntryKind::Street, name, Some(c), pos, 0, vec![])
    }

    /// About 30 entries around Clermont-Ferrand.
    fn fixture() -> Vec<u8> {
        let mut b = IndexBuilder::new();
        let commune = |b: &mut IndexBuilder, name: &str, cp: &str, pos: LonLat| {
            b.add(BuildEntry {
                kind: EntryKind::Commune,
                category: 0,
                commune: None,
                pos,
                name: name.to_string(),
                detail: "Puy-de-Dôme".to_string(),
                street: String::new(),
                house: None,
                features: vec![],
                search_context: vec![cp.to_string()],
                numbers: vec![],
            })
        };
        assert_eq!(
            commune(&mut b, "Clermont-Ferrand", "63000", ll(3.0870, 45.7772)),
            CLERMONT
        );
        assert_eq!(
            commune(&mut b, "Chamalières", "63400", ll(3.0670, 45.7745)),
            CHAMALIERES
        );
        assert_eq!(
            street(&mut b, "Place de Jaude", CLERMONT, ll(3.0825, 45.7772)),
            JAUDE
        );
        let numbers = vec![
            hn(1, 0, ll(3.0781, 45.7720)),
            hn(2, 0, BLATIN_2),
            hn(10, 0, BLATIN_10),
            hn(10, 1, BLATIN_10_BIS),
        ];
        assert_eq!(
            add(
                &mut b,
                EntryKind::Street,
                "Rue Blatin",
                Some(CLERMONT),
                BLATIN_POS,
                0,
                numbers
            ),
            BLATIN
        );
        assert_eq!(
            street(&mut b, "Avenue Jean Jaurès", CLERMONT, JAURES_CF_POS),
            JAURES_CF
        );
        assert_eq!(
            street(&mut b, "Avenue Jean Jaurès", CHAMALIERES, JAURES_CH_POS),
            JAURES_CH
        );
        assert_eq!(
            street(
                &mut b,
                "Place du 11 Novembre",
                CLERMONT,
                ll(3.0860, 45.7790)
            ),
            NOVEMBRE
        );
        assert_eq!(
            street(&mut b, "Rue du 8 Mai 1945", CLERMONT, ll(3.0900, 45.7700)),
            MAI
        );
        assert_eq!(
            street(
                &mut b,
                "Rue de la Boulangerie",
                CLERMONT,
                RUE_BOULANGERIE_POS
            ),
            RUE_BOULANGERIE
        );
        let place = |b: &mut IndexBuilder, name: &str, cat: u16, pos: LonLat| {
            add(b, EntryKind::Place, name, Some(CLERMONT), pos, cat, vec![])
        };
        assert_eq!(place(&mut b, "", 6, ll(3.1000, 45.7600)), FUEL);
        assert_eq!(
            place(&mut b, "Boulangerie Dupont", 1, ll(3.1100, 45.7500)),
            DUPONT
        );
        assert_eq!(place(&mut b, "Au Fournil", 1, ll(3.1200, 45.7400)), FOURNIL);
        assert_eq!(
            place(&mut b, "Pharmacie Centrale", 8, ll(3.0850, 45.7760)),
            PHARMACY
        );
        let fillers: [(&str, u32); 17] = [
            ("Rue Ballainvilliers", CLERMONT),
            ("Boulevard Lafayette", CLERMONT),
            ("Rue Fontgiève", CLERMONT),
            ("Avenue des États-Unis", CLERMONT),
            ("Rue du Port", CLERMONT),
            ("Rue Pascal", CLERMONT),
            ("Rue Gonod", CLERMONT),
            ("Avenue de Royat", CHAMALIERES),
            ("Rue Montlosier", CLERMONT),
            ("Boulevard Desaix", CLERMONT),
            ("Cours Sablon", CLERMONT),
            ("Rue Saint-Esprit", CLERMONT),
            ("Avenue Carnot", CLERMONT),
            ("Rue de l'Écu", CLERMONT),
            ("Rue des Gras", CLERMONT),
            ("Impasse du Lac", CHAMALIERES),
            ("Rue Massillon", CLERMONT),
        ];
        for (i, (name, c)) in fillers.iter().enumerate() {
            let d = i as f64 * 0.001;
            street(&mut b, name, *c, ll(3.075 + d, 45.770 + d));
        }
        // A bus stop and a café whose names hold a category word, nearer the
        // centre than the station and the town hall they are named after.
        assert_eq!(
            place(&mut b, "Gare Routière", 38, ll(3.0835, 45.7775)),
            BUS_GARE
        );
        assert_eq!(
            place(&mut b, "Clermont-Ferrand", 37, ll(3.1000, 45.7790)),
            STATION
        );
        assert_eq!(
            place(&mut b, "Café de la Mairie", 4, ll(3.0832, 45.7776)),
            CAFE_MAIRIE
        );
        assert_eq!(
            place(&mut b, "Hôtel de Ville", 31, ll(3.0900, 45.7800)),
            TOWNHALL
        );
        b.finish()
    }

    fn find(bytes: &[u8], query: &str, reference: LonLat) -> Vec<(u32, u32)> {
        let idx = SearchIndex::open(bytes).unwrap();
        let mut s = SearchScratch::new();
        search(&idx, query, reference, &mut s, MAX_RESULTS)
            .iter()
            .map(|r| (r.id, r.score))
            .collect()
    }

    fn ids(bytes: &[u8], query: &str, reference: LonLat) -> Vec<u32> {
        find(bytes, query, reference)
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// (id, house, number_found, pos) of a result.
    type First = (u32, Option<(u16, u8)>, bool, LonLat);

    /// The first result of `query`.
    fn first(bytes: &[u8], query: &str, reference: LonLat) -> Option<First> {
        let idx = SearchIndex::open(bytes).unwrap();
        let mut s = SearchScratch::new();
        search(&idx, query, reference, &mut s, MAX_RESULTS)
            .first()
            .map(|r| (r.id, r.house, r.number_found, r.pos))
    }

    #[test]
    fn exact_beats_fuzzy() {
        let b = fixture();
        let exact = find(&b, "jaude", CENTER);
        assert_eq!(exact.first().map(|r| r.0), Some(JAUDE), "jaude");
        let fuzzy = find(&b, "jaudr", CENTER);
        let hit = fuzzy.iter().find(|r| r.0 == JAUDE);
        assert!(hit.is_some(), "jaudr finds Place de Jaude");
        assert!(hit.unwrap().1 > exact[0].1, "typo scores worse");
    }

    #[test]
    fn name_beats_context() {
        let b = fixture();
        // The avenue is nearer, but only matches through its commune.
        let r = find(&b, "chamalieres", JAURES_CH_POS);
        assert_eq!(r.first().map(|r| r.0), Some(CHAMALIERES), "commune first");
        let avenue = r.iter().find(|r| r.0 == JAURES_CH);
        assert!(avenue.is_some(), "context match found");
        assert!(avenue.unwrap().1 > r[0].1, "context scores worse");
    }

    #[test]
    fn context_word_filters() {
        let b = fixture();
        // Reference next to the Clermont avenue: the commune word still wins.
        let r = ids(&b, "jaures chamalieres", JAURES_CF_POS);
        assert_eq!(r.first(), Some(&JAURES_CH), "Chamalières avenue first");
        assert!(!r.contains(&JAURES_CF), "Clermont avenue filtered out");
    }

    #[test]
    fn nearer_wins_on_tie() {
        let b = fixture();
        assert_eq!(
            ids(&b, "jaures", JAURES_CF_POS)[..2],
            [JAURES_CF, JAURES_CH],
            "near Clermont avenue"
        );
        assert_eq!(
            ids(&b, "jaures", JAURES_CH_POS)[..2],
            [JAURES_CH, JAURES_CF],
            "near Chamalières avenue"
        );
    }

    #[test]
    fn prefix_as_you_type() {
        let b = fixture();
        assert_eq!(ids(&b, "place de jau", CENTER).first(), Some(&JAUDE));
    }

    #[test]
    fn abbreviation() {
        let b = fixture();
        assert_eq!(ids(&b, "pl jaude", CENTER).first(), Some(&JAUDE), "pl");
        for q in ["av jean jaures", "jean jaures av"] {
            let mut r = ids(&b, q, CENTER);
            assert!(r.len() >= 2, "{q}");
            r.truncate(2);
            r.sort();
            assert_eq!(r, [JAURES_CF, JAURES_CH], "{q}");
        }
    }

    #[test]
    fn house_number() {
        let b = fixture();
        let (id, house, found, pos) = first(&b, "10 bis rue blatin", CENTER).unwrap();
        assert_eq!((id, house, found), (BLATIN, Some((10, 1)), true), "10 bis");
        assert!(near(pos, BLATIN_10_BIS), "10 bis position");
        let (id, house, found, pos) = first(&b, "rue blatin 2", CENTER).unwrap();
        assert_eq!((id, house, found), (BLATIN, Some((2, 0)), true), "2");
        assert!(near(pos, BLATIN_2), "2 position");
        // A joined letter is strict: 10B is missing, the nearest number is 10.
        let (id, house, found, pos) = first(&b, "10b rue blatin", CENTER).unwrap();
        assert_eq!((id, house, found), (BLATIN, Some((10, 11)), false), "10B");
        assert!(near(pos, BLATIN_10), "10B falls back to 10");
    }

    #[test]
    fn separate_letter_after_number() {
        let b = fixture();
        // A separate letter may be the start of the street type ("12 r de la
        // paix"): when the lettered number is missing, the plain one is found.
        for q in ["10 b rue blatin", "10 r blatin", "10 a rue blatin"] {
            let (id, house, found, pos) = first(&b, q, CENTER).unwrap();
            assert_eq!((id, house, found), (BLATIN, Some((10, 0)), true), "{q}");
            assert!(near(pos, BLATIN_10), "{q} position");
        }
        // The lettered number still wins when it exists.
        let (id, house, found, pos) = first(&b, "10 bis rue blatin", CENTER).unwrap();
        assert_eq!((id, house, found), (BLATIN, Some((10, 1)), true), "10 bis");
        assert!(near(pos, BLATIN_10_BIS), "10 bis position");
        // Missing both ways: not found, nearest number.
        let (id, house, found, _) = first(&b, "999 b rue blatin", CENTER).unwrap();
        assert_eq!(
            (id, house, found),
            (BLATIN, Some((999, 11)), false),
            "999 b"
        );
    }

    #[test]
    fn r_is_rue() {
        let b = fixture();
        let (id, house, found, pos) = first(&b, "2 r blatin", CENTER).unwrap();
        assert_eq!(
            (id, house, found),
            (BLATIN, Some((2, 0)), true),
            "2 r blatin"
        );
        assert!(near(pos, BLATIN_2), "2 r blatin position");
        assert_eq!(
            ids(&b, "r blatin", CENTER).first(),
            Some(&BLATIN),
            "r blatin"
        );
        // A typed last "r" is still a prefix too.
        assert_eq!(
            ids(&b, "avenue de r", CENTER).first(),
            Some(&ROYAT),
            "avenue de r: Avenue de Royat"
        );
    }

    #[test]
    fn missing_house_number() {
        let b = fixture();
        let (id, house, found, pos) = first(&b, "999 rue blatin", CENTER).unwrap();
        assert_eq!((id, house, found), (BLATIN, Some((999, 0)), false), "999");
        assert!(
            near(pos, BLATIN_10) || near(pos, BLATIN_10_BIS),
            "nearest number's position"
        );
        // A street with no numbers: its own position.
        let (id, _, found, pos) = first(&b, "5 place de jaude", CENTER).unwrap();
        assert_eq!((id, found), (JAUDE, false), "no numbers");
        assert!(near(pos, ll(3.0825, 45.7772)), "street position");
    }

    #[test]
    fn number_in_street_name() {
        let b = fixture();
        let (id, house, found, _) = first(&b, "place du 11 novembre", CENTER).unwrap();
        assert_eq!((id, house, found), (NOVEMBRE, None, true), "11 novembre");
        let (id, house, found, _) = first(&b, "8 mai 1945", CENTER).unwrap();
        assert_eq!((id, house, found), (MAI, None, true), "8 mai 1945");
        let (id, house, found, _) = first(&b, "rue du 8 mai 1945", CENTER).unwrap();
        assert_eq!((id, house, found), (MAI, None, true), "rue du 8 mai 1945");
    }

    #[test]
    fn number_in_street_name_while_typing() {
        let b = fixture();
        // The last number is still being typed: the street name wins over
        // house number 1, 19 or 194.
        for q in [
            "rue du 8 mai 1",
            "rue du 8 mai 19",
            "rue du 8 mai 194",
            "8 mai 19",
        ] {
            let (id, house, found, _) = first(&b, q, CENTER).unwrap();
            assert_eq!((id, house, found), (MAI, None, true), "{q}");
        }
        // A street without the number in its name still takes the house.
        let (id, house, _, _) = first(&b, "rue blatin 1", CENTER).unwrap();
        assert_eq!((id, house), (BLATIN, Some((1, 0))), "rue blatin 1");
    }

    #[test]
    fn category_rank_needs_own_category_word() {
        let b = fixture();
        // The bus stop and the café are nearer, but only their names hold
        // the word: the station and the town hall come first.
        let r = ids(&b, "gare", CENTER);
        assert_eq!(r.first(), Some(&STATION), "gare: station first");
        assert!(r.contains(&BUS_GARE), "gare: bus stop still found");
        let r = ids(&b, "mairie", CENTER);
        assert_eq!(r.first(), Some(&TOWNHALL), "mairie: town hall first");
        assert!(r.contains(&CAFE_MAIRIE), "mairie: café still found");
    }

    #[test]
    fn category_word() {
        let b = fixture();
        assert_eq!(ids(&b, "station essence", CENTER).first(), Some(&FUEL));
        let r = ids(&b, "boulangerie", RUE_BOULANGERIE_POS);
        let at = |id: u32| r.iter().position(|&x| x == id);
        let (d, f, s) = (at(DUPONT), at(FOURNIL), at(RUE_BOULANGERIE));
        assert!(d.is_some() && f.is_some() && s.is_some(), "all three found");
        assert!(d < s && f < s, "places before the street");
        assert!(ids(&b, "pharmacie", CENTER).contains(&PHARMACY));
    }

    #[test]
    fn postcode() {
        let b = fixture();
        assert_eq!(ids(&b, "jaures 63400", CENTER), [JAURES_CH]);
        assert_eq!(ids(&b, "jaures 63000", CENTER), [JAURES_CF]);
    }

    #[test]
    fn corrupt_entry_skipped() {
        let mut b = fixture();
        // Entry records start right after the 64-byte header; byte 0 is the kind.
        b[64 + JAURES_CF as usize * ENTRY_SIZE] = 9;
        assert_eq!(ids(&b, "jaures", JAURES_CF_POS), [JAURES_CH]);
    }

    fn big_index(n: u32) -> Vec<u8> {
        let mut b = IndexBuilder::new();
        for i in 0..n {
            let pos = ll(
                2.0 + f64::from(i % 250) * 0.002,
                45.0 + f64::from(i / 250) * 0.002,
            );
            b.add(BuildEntry {
                kind: EntryKind::Street,
                category: 0,
                commune: None,
                pos,
                name: alloc::format!("Rue N{i}"),
                detail: String::new(),
                street: String::new(),
                house: None,
                features: vec![],
                search_context: vec![],
                numbers: vec![],
            });
        }
        b.finish()
    }

    #[test]
    fn common_word_is_bounded() {
        let bytes = big_index(50_000);
        let idx = SearchIndex::open(&bytes).unwrap();
        let reference = ll(2.2501, 45.2003);
        let mut s = SearchScratch::new();
        let c0 = s.capacity_sum();
        let r = search(&idx, "rue", reference, &mut s, MAX_RESULTS);
        assert_eq!(r.len(), MAX_RESULTS);
        let got: Vec<u32> = r
            .iter()
            .map(|x| distance_m(reference, x.pos) as u32)
            .collect();
        let mut all: Vec<u32> = (0..50_000)
            .map(|i| distance_m(reference, idx.entry(i).unwrap().pos) as u32)
            .collect();
        all.sort_unstable();
        assert_eq!(got, all[..MAX_RESULTS], "the nearest, nearest first");
        let c1 = s.capacity_sum();
        assert_eq!(search(&idx, "rue", reference, &mut s, 5).len(), 5);
        assert_eq!(
            search(&idx, "rue", reference, &mut s, 1000).len(),
            MAX_RESULTS
        );
        assert_eq!(c0, c1, "first call");
        assert_eq!(c1, s.capacity_sum(), "later calls");
    }

    #[test]
    fn scan_budget_stops() {
        let bytes = big_index(1_000);
        let idx = SearchIndex::open(&bytes).unwrap();
        let mut s = SearchScratch::new();
        let r = run(&idx, "rue", ll(3.0, 46.0), &mut s, MAX_RESULTS, 50);
        assert!(!r.is_empty());
        assert!(r.iter().all(|x| x.id < 50), "only the scanned postings");
    }

    #[test]
    fn stop_words_only() {
        let b = fixture();
        assert!(!ids(&b, "de la", CENTER).is_empty());
        assert!(!ids(&b, "du", CENTER).is_empty());
    }

    #[test]
    fn empty_and_junk() {
        let b = fixture();
        for q in ["", "   ", "!!!", "' - ,"] {
            assert!(ids(&b, q, CENTER).is_empty(), "junk query");
        }
        let long: String = "rue de la ".repeat(100);
        let accents: String = "é".repeat(500);
        let digits: String = "12 ".repeat(333);
        let mixed: String = "jaude!🚗ß ".repeat(80);
        for q in [&long, &accents, &digits, &mixed] {
            assert!(q.len() >= 990);
            assert!(ids(&b, q, CENTER).len() <= MAX_RESULTS);
        }
        let idx = SearchIndex::open(&b).unwrap();
        let mut s = SearchScratch::new();
        assert!(search(&idx, "jaude", CENTER, &mut s, 0).is_empty());
    }
}
