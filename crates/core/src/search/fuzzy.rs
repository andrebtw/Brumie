// SPDX-License-Identifier: GPL-3.0-or-later
//! Fuzzy dictionary matching: for each query word, the dictionary tokens it
//! matches exactly, as a prefix (last word, still being typed) or with a typo.
//!
//! One pass over the dictionary serves every word of the query. Each word keeps
//! at most [`MAX_WORD_CANDIDATES`] tokens, so memory does not grow with the
//! dictionary. The edit distance is the optimal string alignment (Damerau)
//! distance, computed on fixed stack arrays inside a band of width `2 * max + 1`.

use alloc::vec::Vec;

use super::MAX_TOKEN_BYTES;
use super::format::{Postings, SearchIndex};

/// Most candidate dictionary tokens kept per query word.
pub const MAX_WORD_CANDIDATES: usize = 64;

/// How well a dictionary token matches a query word. Lower is better.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Tier {
    Exact = 0,
    Prefix = 1,
    Fuzzy1 = 2,
    Fuzzy2 = 3,
}

const W: usize = MAX_TOKEN_BYTES + 1;
const INF: u8 = 250;

/// Edit distance between `q` and `cand`, or between `q` and the closest
/// prefix of `cand` when `prefix` is set. `None` above `max`.
fn dp(q: &[u8], cand: &[u8], max: u8, prefix: bool) -> Option<u8> {
    let (m, n) = (q.len(), cand.len());
    if m > MAX_TOKEN_BYTES || n > MAX_TOKEN_BYTES || max >= INF - 1 {
        return None;
    }
    let band = usize::from(max);
    // Length filter before any DP.
    if prefix {
        if n + band < m {
            return None;
        }
    } else if m.abs_diff(n) > band {
        return None;
    }
    // Rows are indexed by the position in `q`, columns by the position in `cand`.
    let mut prev2 = [INF; W];
    let mut prev = [INF; W];
    for (j, c) in prev.iter_mut().enumerate().take(band.min(n) + 1) {
        *c = j as u8;
    }
    if m == 0 {
        return if prefix {
            Some(0)
        } else {
            prev.get(n).copied().filter(|&d| d <= max)
        };
    }
    for i in 1..=m {
        let mut cur = [INF; W];
        let lo = i.saturating_sub(band);
        let hi = (i + band).min(n);
        let mut row_min = INF;
        for j in lo..=hi {
            let v = if j == 0 {
                i as u8
            } else {
                let cost = u8::from(q[i - 1] != cand[j - 1]);
                let mut v = prev[j - 1].saturating_add(cost);
                v = v.min(prev[j].saturating_add(1));
                v = v.min(cur[j - 1].saturating_add(1));
                if i > 1 && j > 1 && q[i - 1] == cand[j - 2] && q[i - 2] == cand[j - 1] {
                    v = v.min(prev2[j - 2].saturating_add(1));
                }
                v
            };
            cur[j] = v.min(INF);
            row_min = row_min.min(cur[j]);
        }
        if row_min > max {
            return None;
        }
        prev2 = prev;
        prev = cur;
    }
    let best = if prefix {
        let lo = m.saturating_sub(band);
        let hi = (m + band).min(n);
        (lo..=hi).map(|j| prev[j]).min().unwrap_or(INF)
    } else {
        prev[n]
    };
    (best <= max).then_some(best)
}

/// Damerau (optimal string alignment) distance between `a` and `b`, banded:
/// `None` when it is above `max`. Inputs longer than [`MAX_TOKEN_BYTES`] give `None`.
pub fn distance(a: &[u8], b: &[u8], max: u8) -> Option<u8> {
    dp(a, b, max, false)
}

/// Smallest distance between `q` and any prefix of `cand`, `None` above `max`.
pub fn prefix_distance(q: &[u8], cand: &[u8], max: u8) -> Option<u8> {
    dp(q, cand, max, true)
}

/// One query word, as the engine hands it over.
pub(crate) struct WordQuery<'q> {
    pub text: &'q [u8],
    /// The abbreviation-expanded form, when there is one.
    pub alt: Option<&'static str>,
    /// Still being typed: also matched as a prefix.
    pub is_last: bool,
}

/// Best tier at which one form of a word matches `tok`.
fn match_form(form: &[u8], is_last: bool, tok: &[u8]) -> Option<Tier> {
    if form.is_empty() {
        return None;
    }
    if form == tok {
        return Some(Tier::Exact);
    }
    if is_last && tok.starts_with(form) {
        return Some(Tier::Prefix);
    }
    // Digit tokens: exact or prefix only.
    if form.iter().any(u8::is_ascii_digit) {
        return None;
    }
    let len = form.len();
    let max: u8 = match len {
        0..=3 => return None,
        4..=7 => 1,
        _ => 2,
    };
    let mut best = distance(form, tok, max).map(|d| match d {
        0 => Tier::Exact,
        1 => Tier::Fuzzy1,
        _ => Tier::Fuzzy2,
    });
    if is_last && best != Some(Tier::Fuzzy1) {
        // A typo inside the part typed so far.
        if let Some(d) = prefix_distance(form, tok, 1) {
            let t = if d == 0 { Tier::Prefix } else { Tier::Fuzzy1 };
            best = Some(best.map_or(t, |b| b.min(t)));
        }
    }
    best
}

fn match_word(w: &WordQuery, tok: &[u8]) -> Option<Tier> {
    let a = match_form(w.text, w.is_last, tok);
    let b = w.alt.and_then(|s| match_form(s.as_bytes(), w.is_last, tok));
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

/// Sort key: best tier first, then larger posting count.
fn key(c: &(Postings, Tier)) -> (Tier, core::cmp::Reverse<u32>) {
    (c.1, core::cmp::Reverse(c.0.count))
}

/// For each word, the dictionary tokens it matches, in one dictionary pass.
/// `out[i]` is cleared first and ends with at most [`MAX_WORD_CANDIDATES`]
/// entries, best tier first, then larger posting count. Words past
/// `out.len()` are ignored. `Postings::count` is only a sort key.
pub(crate) fn collect(index: &SearchIndex, words: &[WordQuery], out: &mut [Vec<(Postings, Tier)>]) {
    for o in out.iter_mut() {
        o.clear();
    }
    let n = words.len().min(out.len());
    let mut dict = index.dict();
    while let Some((tok, postings)) = dict.next() {
        for (w, o) in words[..n].iter().zip(out.iter_mut()) {
            let Some(tier) = match_word(w, tok) else {
                continue;
            };
            let cand = (postings, tier);
            if o.len() < MAX_WORD_CANDIDATES {
                o.push(cand);
            } else if let Some((worst, _)) = o.iter().enumerate().max_by_key(|(_, c)| key(c))
                && key(&cand) < key(&o[worst])
            {
                o[worst] = cand;
            }
        }
    }
    for o in out.iter_mut().take(n) {
        o.sort_by_key(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::LonLat;
    use crate::search::{BuildEntry, EntryKind, IndexBuilder};
    use alloc::string::{String, ToString};
    use alloc::vec;

    #[test]
    fn distances() {
        assert_eq!(distance(b"jaures", b"jaures", 1), Some(0));
        assert_eq!(distance(b"jaurse", b"jaures", 1), Some(1));
        assert_eq!(distance(b"jaure", b"jaures", 1), Some(1));
        assert_eq!(distance(b"abcdef", b"ghijkl", 2), None);
        assert_eq!(distance(b"rpublque", b"republique", 2), Some(2));
        assert_eq!(distance(b"rpublque", b"republique", 1), None);
        assert_eq!(prefix_distance(b"boulan", b"boulangerie", 1), Some(0));
        assert_eq!(prefix_distance(b"boulna", b"boulangerie", 1), Some(1));
        assert_eq!(prefix_distance(b"xoulan", b"boulangerie", 0), None);
    }

    fn entry(name: &str, sc: &[&str]) -> BuildEntry {
        BuildEntry {
            kind: EntryKind::Street,
            category: 0,
            commune: None,
            pos: LonLat {
                lon: 3.0,
                lat: 45.0,
            },
            name: name.to_string(),
            detail: String::new(),
            street: String::new(),
            house: None,
            features: vec![],
            search_context: sc.iter().map(|s| s.to_string()).collect(),
            numbers: vec![],
        }
    }

    fn build(entries: Vec<BuildEntry>) -> Vec<u8> {
        let mut b = IndexBuilder::new();
        for e in entries {
            b.add(e);
        }
        b.finish()
    }

    fn small() -> Vec<u8> {
        build(vec![
            entry("Rue Jaude", &["63000"]),
            entry("Avenue de la République", &["63000"]),
            entry("Avignon Avron", &[]),
        ])
    }

    /// Tokens (in dictionary order) matched by one word, with their tiers.
    fn collect_tiers(
        bytes: &[u8],
        text: &str,
        alt: Option<&'static str>,
        is_last: bool,
    ) -> Vec<(String, Tier)> {
        let idx = SearchIndex::open(bytes).unwrap();
        let w = [WordQuery {
            text: text.as_bytes(),
            alt,
            is_last,
        }];
        let mut out = vec![Vec::new()];
        collect(&idx, &w, &mut out);
        let mut dict = idx.dict();
        let mut res = Vec::new();
        while let Some((tok, p)) = dict.next() {
            for (q, t) in &out[0] {
                if *q == p {
                    res.push((String::from_utf8(tok.to_vec()).unwrap(), *t));
                }
            }
        }
        res
    }

    fn tier_of(r: &[(String, Tier)], tok: &str) -> Option<Tier> {
        r.iter().find(|(t, _)| t == tok).map(|(_, t)| *t)
    }

    #[test]
    fn tiers() {
        let b = small();
        let r = collect_tiers(&b, "jaude", None, false);
        assert_eq!(tier_of(&r, "jaude"), Some(Tier::Exact));
        let r = collect_tiers(&b, "jau", None, true);
        assert_eq!(tier_of(&r, "jaude"), Some(Tier::Prefix));
        let r = collect_tiers(&b, "jaudr", None, true);
        assert_eq!(tier_of(&r, "jaude"), Some(Tier::Fuzzy1));
        let r = collect_tiers(&b, "republiqeu", None, false);
        assert_eq!(tier_of(&r, "republique"), Some(Tier::Fuzzy1));
        let r = collect_tiers(&b, "rpublque", None, false);
        assert_eq!(tier_of(&r, "republique"), Some(Tier::Fuzzy2));
        let r = collect_tiers(&b, "jau", None, false);
        assert!(r.is_empty());
        let r = collect_tiers(&b, "63", None, true);
        assert_eq!(tier_of(&r, "63000"), Some(Tier::Prefix));
        let r = collect_tiers(&b, "63", None, false);
        assert!(r.is_empty());
    }

    #[test]
    fn alt_and_text_both_match() {
        let b = small();
        let r = collect_tiers(&b, "av", Some("avenue"), true);
        assert_eq!(tier_of(&r, "avenue"), Some(Tier::Exact));
        assert_eq!(tier_of(&r, "avignon"), Some(Tier::Prefix));
        assert_eq!(tier_of(&r, "avron"), Some(Tier::Prefix));
        // "avenue" matches by text prefix and by alt: listed once.
        assert_eq!(r.iter().filter(|(t, _)| t == "avenue").count(), 1);
    }

    #[test]
    fn candidate_cap() {
        let mut v = Vec::new();
        for i in 0..200u32 {
            let name = alloc::format!(
                "a{}{}",
                (b'a' + (i / 26) as u8) as char,
                (b'a' + (i % 26) as u8) as char
            );
            v.push(entry(&name, &[]));
        }
        let b = build(v);
        let idx = SearchIndex::open(&b).unwrap();
        let w = [WordQuery {
            text: b"a",
            alt: None,
            is_last: true,
        }];
        let mut out = vec![Vec::new()];
        collect(&idx, &w, &mut out);
        assert_eq!(out[0].len(), MAX_WORD_CANDIDATES);
    }
}
