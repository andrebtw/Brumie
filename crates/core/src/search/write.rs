// SPDX-License-Identifier: GPL-3.0-or-later
//! Writer for the search section. Offline tooling only: it panics on input
//! that breaks the format limits it cannot repair (the reader never panics).
//! Display strings longer than 255 bytes are cut at a character boundary and
//! a street keeps at most 4096 house numbers.
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use super::format::*;
use super::{category, tokenize};
use crate::geo::LonLat;

/// One entry to index.
pub struct BuildEntry {
    pub kind: EntryKind,
    pub category: u16,
    pub commune: Option<u32>,
    pub pos: LonLat,
    pub name: String,
    pub detail: String,
    pub street: String,
    /// House number and suffix code; number 0 is none.
    pub house: Option<(u16, u8)>,
    /// Map feature ids that lead to this entry. An id another entry already
    /// claimed stays with that one.
    pub features: Vec<u64>,
    /// Strings whose tokens are indexed as context tokens (commune name,
    /// postcode).
    pub search_context: Vec<String>,
    pub numbers: Vec<HouseNumber>,
}

fn e7(deg: f64) -> i64 {
    let v = libm::round(deg * 1e7);
    assert!(v.abs() <= 1_800_000_000.0, "coordinate out of range");
    v as i64
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn put_zigzag(out: &mut Vec<u8>, v: i64) {
    put_varint(out, ((v << 1) ^ (v >> 63)) as u64);
}

fn u32_len(n: usize) -> u32 {
    u32::try_from(n).expect("search table exceeds 4 GiB")
}

fn cut(s: &str) -> &str {
    let mut n = s.len().min(MAX_STRING);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// Builds a search section. Entry ids follow insertion order.
#[derive(Default)]
pub struct IndexBuilder {
    entries: Vec<u8>,
    strings: Vec<u8>,
    interned: BTreeMap<String, u32>,
    numbers: Vec<u8>,
    /// token -> `(id << 1) | context`, ascending by id.
    tokens: BTreeMap<String, Vec<u32>>,
    count: u32,
    /// Feature id -> entry id.
    features: BTreeMap<u64, u32>,
    scratch: Vec<String>,
}

impl IndexBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn intern(&mut self, s: &str) -> u32 {
        let s = cut(s);
        if let Some(&o) = self.interned.get(s) {
            return o;
        }
        let o = u32_len(self.strings.len());
        put_varint(&mut self.strings, s.len() as u64);
        self.strings.extend_from_slice(s.as_bytes());
        self.interned.insert(String::from(s), o);
        o
    }

    /// The string's offset, or `NONE` for the empty string.
    fn intern_optional(&mut self, s: &str) -> u32 {
        if s.is_empty() { NONE } else { self.intern(s) }
    }

    /// Adds an entry and returns its id.
    pub fn add(&mut self, e: BuildEntry) -> u32 {
        let id = self.count;
        assert!(id < MAX_ENTRIES, "too many search entries");
        self.count += 1;

        let name = self.intern(&e.name);
        let detail = self.intern_optional(&e.detail);
        let street = self.intern_optional(&e.street);
        let (number, suffix) = e.house.filter(|h| h.0 != 0).unwrap_or((0, 0));
        assert!(valid_suffix(suffix), "bad suffix code");
        for f in e.features {
            self.features.entry(f).or_insert(id);
        }
        let (lon, lat) = (e7(e.pos.lon), e7(e.pos.lat));

        let mut nums = e.numbers;
        nums.sort_by_key(|n| (n.number, n.suffix));
        nums.truncate(MAX_NUMBERS);
        let numbers = if nums.is_empty() {
            NONE
        } else {
            let off = u32_len(self.numbers.len());
            put_varint(&mut self.numbers, nums.len() as u64);
            for n in &nums {
                assert!(valid_suffix(n.suffix), "bad suffix code");
                put_varint(&mut self.numbers, u64::from(n.number));
                self.numbers.push(n.suffix);
                put_zigzag(&mut self.numbers, e7(n.pos.lon) - lon);
                put_zigzag(&mut self.numbers, e7(n.pos.lat) - lat);
            }
            off
        };

        self.entries.push(e.kind as u8);
        self.entries.push(suffix);
        self.entries.extend_from_slice(&e.category.to_le_bytes());
        self.entries
            .extend_from_slice(&e.commune.unwrap_or(NONE).to_le_bytes());
        self.entries.extend_from_slice(&(lon as i32).to_le_bytes());
        self.entries.extend_from_slice(&(lat as i32).to_le_bytes());
        self.entries.extend_from_slice(&name.to_le_bytes());
        self.entries.extend_from_slice(&detail.to_le_bytes());
        self.entries.extend_from_slice(&numbers.to_le_bytes());
        self.entries.extend_from_slice(&street.to_le_bytes());
        self.entries.extend_from_slice(&number.to_le_bytes());
        self.entries.extend_from_slice(&[0; 2]);

        // Tokens of this entry; a token that is also a name token stays 0.
        let mut mine: BTreeMap<String, bool> = BTreeMap::new();
        let mut scratch = core::mem::take(&mut self.scratch);
        for s in &e.search_context {
            tokenize(s, &mut scratch);
            for t in scratch.drain(..) {
                mine.entry(t).or_insert(true);
            }
        }
        tokenize(&e.name, &mut scratch);
        for t in scratch.drain(..) {
            mine.insert(t, false);
        }
        if let Some(c) = category(e.category) {
            for w in c.words {
                tokenize(w, &mut scratch);
                for t in scratch.drain(..) {
                    mine.insert(t, false);
                }
            }
        }
        self.scratch = scratch;
        for (t, ctx) in mine {
            self.tokens
                .entry(t)
                .or_default()
                .push((id << 1) | u32::from(ctx));
        }
        id
    }

    /// Assembles the section bytes.
    pub fn finish(self) -> Vec<u8> {
        let token_count = u32_len(self.tokens.len());
        assert!(token_count <= MAX_TOKENS, "too many search tokens");

        let mut dict = Vec::new();
        let mut blocks = Vec::new();
        let mut postings = Vec::new();
        let mut prev: &[u8] = &[];
        for (i, (tok, list)) in self.tokens.iter().enumerate() {
            let t = tok.as_bytes();
            assert!(!t.is_empty() && t.len() <= 48, "token length out of range");
            let shared = if i % BLOCK == 0 {
                blocks.extend_from_slice(&u32_len(dict.len()).to_le_bytes());
                0
            } else {
                prev.iter().zip(t).take_while(|(a, b)| a == b).count()
            };
            dict.push(shared as u8);
            dict.push((t.len() - shared) as u8);
            dict.extend_from_slice(&t[shared..]);
            put_varint(&mut dict, postings.len() as u64);
            put_varint(&mut dict, list.len() as u64);
            let mut last = 0u32;
            for (k, &p) in list.iter().enumerate() {
                let id = p >> 1;
                let delta = if k == 0 { id } else { id - last };
                put_varint(&mut postings, u64::from((delta << 1) | (p & 1)));
                last = id;
            }
            prev = t;
        }

        let feature_count = u32_len(self.features.len());
        assert!(feature_count <= MAX_FEATURES, "too many search features");
        let mut features = Vec::with_capacity(self.features.len() * FEATURE_SIZE);
        for (feature, id) in &self.features {
            features.extend_from_slice(&feature.to_le_bytes());
            features.extend_from_slice(&id.to_le_bytes());
        }

        let mut out = alloc::vec![0u8; HEADER];
        let parts: [&[u8]; 7] = [
            &self.entries,
            &blocks,
            &dict,
            &postings,
            &self.strings,
            &self.numbers,
            &features,
        ];
        let mut offs = [0u32; 7];
        for (k, part) in parts.iter().enumerate() {
            offs[k] = u32_len(out.len());
            out.extend_from_slice(part);
            u32_len(out.len());
        }
        out[0..4].copy_from_slice(MAGIC);
        out[4..6].copy_from_slice(&VERSION.to_le_bytes());
        out[8..12].copy_from_slice(&self.count.to_le_bytes());
        out[12..16].copy_from_slice(&token_count.to_le_bytes());
        out[16..20].copy_from_slice(&offs[0].to_le_bytes());
        out[20..24].copy_from_slice(&offs[1].to_le_bytes());
        // dict, postings, strings, numbers: offset then length.
        for k in 2..6 {
            let at = 24 + (k - 2) * 8;
            out[at..at + 4].copy_from_slice(&offs[k].to_le_bytes());
            out[at + 4..at + 8].copy_from_slice(&u32_len(parts[k].len()).to_le_bytes());
        }
        out[56..60].copy_from_slice(&offs[6].to_le_bytes());
        out[60..64].copy_from_slice(&feature_count.to_le_bytes());
        out
    }
}
