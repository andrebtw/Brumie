// SPDX-License-Identifier: GPL-3.0-or-later
//! Search section byte layout and the validating zero-copy reader.
//!
//! The section is untrusted input. `open` does O(1) work: it checks the header
//! against the section length and nothing else. Every record, string, varint
//! and posting is checked when it is read, and a failed check yields `None`
//! or ends an iterator. Nothing here panics or allocates.
//!
//! All integers are little-endian. Varints are LEB128, at most 5 bytes
//! (35 bits); an unsigned varint that must fit a `u32` is rejected if larger.
//!
//! # Section (`BRSX`, pack section kind 3)
//!
//! ```text
//! 0   [u8;4]  magic "BRSX"
//! 4   u16     version (1)
//! 6   u16     reserved
//! 8   u32     entry count        (<= 1 << 24)
//! 12  u32     token count        (<= 1 << 22)
//! 16  u32     entries offset     (from section start, >= 64)
//! 20  u32     block index offset (token count / 16 rounded up, x u32)
//! 24  u32     dictionary offset
//! 28  u32     dictionary length
//! 32  u32     postings offset
//! 36  u32     postings length
//! 40  u32     strings offset
//! 44  u32     strings length
//! 48  u32     numbers offset
//! 52  u32     numbers length
//! 56  8 bytes reserved
//! 64  tables, in the order the writer emits them:
//!       entries, block index, dictionary, postings, strings, numbers
//! ```
//!
//! Each table must lie inside the section. The entry table is
//! `entry count x 28` bytes and the block index `blocks x 4` bytes.
//!
//! # Entry record (28 bytes)
//!
//! ```text
//! 0  u8   kind (1 commune, 2 street, 3 locality, 4 place)
//! 1  u8   flags (zero)
//! 2  u16  category id (0 none)
//! 4  u32  commune entry id, or u32::MAX
//! 8  i32  lon e7
//! 12 i32  lat e7
//! 16 u32  name offset (into the string pool)
//! 20 u32  context offset (into the string pool)
//! 24 u32  numbers offset (into the numbers table), or u32::MAX
//! ```
//!
//! # String pool
//!
//! Each string is a varint byte length (<= 255) then UTF-8 bytes. Identical
//! strings may share one copy. UTF-8 is checked on read, not at open.
//!
//! # Dictionary
//!
//! Sorted normalized tokens (bytewise, strictly ascending, 1..=48 bytes),
//! front-coded in blocks of 16 tokens. Per token:
//! `u8 shared` (bytes kept from the previous token, 0 for the first token of
//! a block), `u8 suffix length`, the suffix bytes, varint `postings offset`
//! (into the postings table), varint `posting count`. The block index holds,
//! per block, the `u32` offset of its first token from the dictionary start.
//!
//! # Postings
//!
//! Per token, `count` varints `(delta << 1) | context`: the entry id minus the
//! previous id (the first from 0; later deltas are at least 1), and a context
//! flag (1 = the token comes from the commune or postcode, 0 = the entry's own
//! name or category).
//!
//! # House numbers
//!
//! At an entry's numbers offset: varint count (<= 4096), then per number
//! varint `number` (<= 65535), `u8 suffix`, zigzag varint `lon` delta and zigzag
//! varint `lat` delta (e7, from the entry position). Sorted by (number,
//! suffix). Suffix codes: 0 none, 1 bis, 2 ter, 3 quater, 4 quinquies, 10..=35
//! letters a..z.
use alloc::string::String;
use core::fmt;

use crate::geo::LonLat;

pub(crate) const MAGIC: &[u8; 4] = b"BRSX";
pub(crate) const VERSION: u16 = 1;
pub(crate) const HEADER: usize = 64;
pub(crate) const ENTRY_SIZE: usize = 28;
pub(crate) const BLOCK: usize = 16;
pub(crate) const NONE: u32 = u32::MAX;
pub(crate) const MAX_ENTRIES: u32 = 1 << 24;
pub(crate) const MAX_TOKENS: u32 = 1 << 22;
pub(crate) const MAX_STRING: usize = 255;
pub(crate) const MAX_NUMBERS: usize = 4096;
const LON_LIMIT_E7: i64 = 1_800_000_000;
const LAT_LIMIT_E7: i64 = 900_000_000;

/// Why a search section was rejected at open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchError {
    BadMagic,
    UnsupportedVersion(u16),
    Truncated,
    BadHeader,
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SearchError::BadMagic => f.write_str("not search data"),
            SearchError::UnsupportedVersion(v) => write!(f, "unsupported search version {v}"),
            SearchError::Truncated => f.write_str("search data is truncated"),
            SearchError::BadHeader => f.write_str("search header is inconsistent"),
        }
    }
}

/// What an entry is. Streets and localities rank together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EntryKind {
    Commune = 1,
    Street = 2,
    Locality = 3,
    Place = 4,
}

impl EntryKind {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(EntryKind::Commune),
            2 => Some(EntryKind::Street),
            3 => Some(EntryKind::Locality),
            4 => Some(EntryKind::Place),
            _ => None,
        }
    }
}

/// A house number on a street: number, suffix code and position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HouseNumber {
    pub number: u16,
    /// 0 none, 1 bis, 2 ter, 3 quater, 4 quinquies, 10..=35 letters a..z.
    pub suffix: u8,
    pub pos: LonLat,
}

fn valid_suffix(s: u8) -> bool {
    s <= 4 || (10..=35).contains(&s)
}

/// Parses a suffix word ("bis", "ter", "quater", "quinquies", one letter),
/// case-insensitive. An empty string is code 0.
pub fn parse_suffix(s: &str) -> Option<u8> {
    let b = s.as_bytes();
    if b.is_empty() {
        return Some(0);
    }
    if b.len() == 1 && b[0].is_ascii_alphabetic() {
        return Some(10 + (b[0].to_ascii_lowercase() - b'a'));
    }
    let eq = |w: &str| s.eq_ignore_ascii_case(w);
    if eq("bis") {
        Some(1)
    } else if eq("ter") {
        Some(2)
    } else if eq("quater") {
        Some(3)
    } else if eq("quinquies") {
        Some(4)
    } else {
        None
    }
}

/// Appends "12", "12 bis" or "12 B" to `out`. An invalid suffix code is
/// treated as none.
pub fn format_house(number: u16, suffix: u8, out: &mut String) {
    use core::fmt::Write;
    let _ = write!(out, "{number}");
    match suffix {
        1 => out.push_str(" bis"),
        2 => out.push_str(" ter"),
        3 => out.push_str(" quater"),
        4 => out.push_str(" quinquies"),
        10..=35 => {
            out.push(' ');
            out.push(char::from(b'A' + (suffix - 10)));
        }
        _ => {}
    }
}

/// One decoded entry. Strings are checked as UTF-8 by `SearchIndex::entry`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry<'a> {
    pub kind: EntryKind,
    pub category: u16,
    pub commune: Option<u32>,
    pub pos: LonLat,
    pub name: &'a str,
    pub context: &'a str,
}

/// A posting list: where it starts in the postings table and its length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Postings {
    pub count: u32,
    offset: u32,
}

/// A validated view of a search section.
#[derive(Clone, Copy)]
pub struct SearchIndex<'a> {
    entries: &'a [u8],
    blocks: &'a [u8],
    dict: &'a [u8],
    postings: &'a [u8],
    strings: &'a [u8],
    numbers: &'a [u8],
    entry_count: u32,
    token_count: u32,
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(o..o.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn i32_at(b: &[u8], o: usize) -> Option<i32> {
    u32_at(b, o).map(|v| v as i32)
}

/// Reads an unsigned LEB128 varint of at most 5 bytes at `pos`.
fn read_uvarint(data: &[u8], mut pos: usize) -> Option<(u64, usize)> {
    let mut v: u64 = 0;
    for i in 0..5 {
        let b = *data.get(pos)?;
        pos += 1;
        v |= u64::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            return Some((v, pos));
        }
    }
    None
}

fn read_u32_varint(data: &[u8], pos: usize) -> Option<(u32, usize)> {
    let (v, p) = read_uvarint(data, pos)?;
    Some((u32::try_from(v).ok()?, p))
}

fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

fn from_e7(lon: i64, lat: i64) -> Option<LonLat> {
    if lon.abs() > LON_LIMIT_E7 || lat.abs() > LAT_LIMIT_E7 {
        return None;
    }
    Some(LonLat {
        lon: lon as f64 / 1e7,
        lat: lat as f64 / 1e7,
    })
}

/// Slices `[off, off + len)` out of `bytes`, or `Truncated`.
fn region(bytes: &[u8], off: u32, len: u64) -> Result<&[u8], SearchError> {
    let start = off as usize;
    let end = (u64::from(off) + len) as usize;
    if u64::from(off) + len > bytes.len() as u64 || start < HEADER {
        return Err(
            if start < HEADER && u64::from(off) + len <= bytes.len() as u64 {
                SearchError::BadHeader
            } else {
                SearchError::Truncated
            },
        );
    }
    bytes.get(start..end).ok_or(SearchError::Truncated)
}

impl<'a> SearchIndex<'a> {
    /// Checks the header against the section length. O(1).
    pub fn open(bytes: &'a [u8]) -> Result<Self, SearchError> {
        match bytes.get(0..4) {
            Some(m) if m == MAGIC => {}
            Some(_) => return Err(SearchError::BadMagic),
            None => return Err(SearchError::Truncated),
        }
        if bytes.len() < HEADER {
            return Err(SearchError::Truncated);
        }
        let h = |o: usize| u32_at(bytes, o).ok_or(SearchError::Truncated);
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != VERSION {
            return Err(SearchError::UnsupportedVersion(version));
        }
        let entry_count = h(8)?;
        let token_count = h(12)?;
        if entry_count > MAX_ENTRIES || token_count > MAX_TOKENS {
            return Err(SearchError::BadHeader);
        }
        let blocks = u64::from(token_count).div_ceil(BLOCK as u64);
        Ok(SearchIndex {
            entries: region(bytes, h(16)?, u64::from(entry_count) * ENTRY_SIZE as u64)?,
            blocks: region(bytes, h(20)?, blocks * 4)?,
            dict: region(bytes, h(24)?, u64::from(h(28)?))?,
            postings: region(bytes, h(32)?, u64::from(h(36)?))?,
            strings: region(bytes, h(40)?, u64::from(h(44)?))?,
            numbers: region(bytes, h(48)?, u64::from(h(52)?))?,
            entry_count,
            token_count,
        })
    }

    pub fn entry_count(&self) -> u32 {
        self.entry_count
    }

    pub fn token_count(&self) -> u32 {
        self.token_count
    }

    /// Number of 16-token dictionary blocks.
    pub fn block_count(&self) -> u32 {
        self.token_count.div_ceil(BLOCK as u32)
    }

    /// Offset of dictionary block `b` from the dictionary start, if in range.
    pub fn block_start(&self, b: u32) -> Option<u32> {
        if b >= self.block_count() {
            return None;
        }
        u32_at(self.blocks, b as usize * 4)
    }

    fn record(&self, id: u32) -> Option<&'a [u8]> {
        if id >= self.entry_count {
            return None;
        }
        let o = id as usize * ENTRY_SIZE;
        self.entries.get(o..o.checked_add(ENTRY_SIZE)?)
    }

    fn string(&self, off: u32) -> Option<&'a str> {
        let o = off as usize;
        let (len, p) = read_uvarint(self.strings, o)?;
        if len > MAX_STRING as u64 {
            return None;
        }
        let bytes = self.strings.get(p..p.checked_add(len as usize)?)?;
        core::str::from_utf8(bytes).ok()
    }

    /// Entry `id`, or `None` if out of range or any field is invalid.
    pub fn entry(&self, id: u32) -> Option<Entry<'a>> {
        let r = self.record(id)?;
        let kind = EntryKind::from_u8(r[0])?;
        let category = u16::from_le_bytes([r[2], r[3]]);
        let commune = match u32_at(r, 4)? {
            NONE => None,
            c if c < self.entry_count => Some(c),
            _ => return None,
        };
        let pos = from_e7(i64::from(i32_at(r, 8)?), i64::from(i32_at(r, 12)?))?;
        Some(Entry {
            kind,
            category,
            commune,
            pos,
            name: self.string(u32_at(r, 16)?)?,
            context: self.string(u32_at(r, 20)?)?,
        })
    }

    /// House numbers of entry `id`. Empty for an unknown or invalid entry;
    /// ends at the first malformed number.
    pub fn house_numbers(&self, id: u32) -> HouseNumbers<'a> {
        let empty = HouseNumbers {
            data: &[],
            pos: 0,
            remaining: 0,
            base: (0, 0),
        };
        let Some(r) = self.record(id) else {
            return empty;
        };
        let (Some(lon), Some(lat), Some(off)) = (i32_at(r, 8), i32_at(r, 12), u32_at(r, 24)) else {
            return empty;
        };
        if off == NONE {
            return empty;
        }
        let Some((count, pos)) = read_u32_varint(self.numbers, off as usize) else {
            return empty;
        };
        let rest = self.numbers.len() - pos;
        // Each number takes at least 4 bytes.
        if count as usize > MAX_NUMBERS || count as usize > rest / 4 {
            return empty;
        }
        HouseNumbers {
            data: self.numbers,
            pos,
            remaining: count,
            base: (i64::from(lon), i64::from(lat)),
        }
    }

    /// Walks the whole dictionary in order.
    pub fn dict(&self) -> DictIter<'a> {
        DictIter {
            data: self.dict,
            pos: 0,
            remaining: self.token_count,
            index: 0,
            buf: [0; 48],
            len: 0,
        }
    }

    /// The entry ids of a posting list, ascending.
    pub fn postings(&self, p: Postings) -> PostingsIter<'a> {
        PostingsIter {
            data: self.postings,
            cur: self.cursor(p),
            entry_count: self.entry_count,
        }
    }

    /// A lifetime-free read position at the start of `p`.
    pub(crate) fn cursor(&self, p: Postings) -> PostingsCursor {
        PostingsCursor {
            pos: p.offset as usize,
            remaining: p.count,
            prev: 0,
            first: true,
        }
    }

    /// The next posting at `c`, like [`PostingsIter::next`].
    pub(crate) fn next_posting(&self, c: &mut PostingsCursor) -> Option<(u32, bool)> {
        c.step(self.postings, self.entry_count)
    }
}

/// Iterator over an entry's house numbers.
pub struct HouseNumbers<'a> {
    data: &'a [u8],
    pos: usize,
    remaining: u32,
    base: (i64, i64),
}

impl Iterator for HouseNumbers<'_> {
    type Item = HouseNumber;

    fn next(&mut self) -> Option<HouseNumber> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        let item = self.read();
        if item.is_none() {
            self.remaining = 0;
        }
        item
    }
}

impl HouseNumbers<'_> {
    fn read(&mut self) -> Option<HouseNumber> {
        let (number, p) = read_uvarint(self.data, self.pos)?;
        let number = u16::try_from(number).ok()?;
        let suffix = *self.data.get(p)?;
        if !valid_suffix(suffix) {
            return None;
        }
        let (dlon, p) = read_uvarint(self.data, p + 1)?;
        let (dlat, p) = read_uvarint(self.data, p)?;
        let pos = from_e7(
            self.base.0.checked_add(unzigzag(dlon))?,
            self.base.1.checked_add(unzigzag(dlat))?,
        )?;
        self.pos = p;
        Some(HouseNumber {
            number,
            suffix,
            pos,
        })
    }
}

/// Lending iterator over the dictionary.
pub struct DictIter<'a> {
    data: &'a [u8],
    pos: usize,
    remaining: u32,
    index: u32,
    buf: [u8; 48],
    len: usize,
}

impl DictIter<'_> {
    /// The next token (valid until the next call) and its postings. Ends at
    /// the first malformed token.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<(&[u8], Postings)> {
        if self.remaining == 0 {
            return None;
        }
        let Some(p) = self.read() else {
            self.remaining = 0;
            return None;
        };
        self.remaining -= 1;
        self.index += 1;
        Some((&self.buf[..self.len], p))
    }

    fn read(&mut self) -> Option<Postings> {
        let shared = usize::from(*self.data.get(self.pos)?);
        let slen = usize::from(*self.data.get(self.pos + 1)?);
        let at_block_start = (self.index as usize).is_multiple_of(BLOCK);
        let total = shared.checked_add(slen)?;
        if (at_block_start && shared != 0) || shared > self.len || total == 0 || total > 48 {
            return None;
        }
        let s = self.pos + 2;
        let suffix = self.data.get(s..s.checked_add(slen)?)?;
        let (offset, p) = read_u32_varint(self.data, s + slen)?;
        let (count, p) = read_u32_varint(self.data, p)?;
        // The new token is buf[..shared] ++ suffix. Its first `shared` bytes
        // equal the previous token's, so it is strictly greater than the
        // previous token exactly when the suffix is greater than the previous
        // token's tail. (At a block start `buf` holds the last token of the
        // previous block.)
        if suffix <= &self.buf[shared..self.len] {
            return None;
        }
        self.buf[shared..total].copy_from_slice(suffix);
        self.len = total;
        self.pos = p;
        Some(Postings { count, offset })
    }
}

/// Iterator over a posting list: `(entry id, context flag)`.
pub struct PostingsIter<'a> {
    data: &'a [u8],
    cur: PostingsCursor,
    entry_count: u32,
}

impl Iterator for PostingsIter<'_> {
    type Item = (u32, bool);

    fn next(&mut self) -> Option<(u32, bool)> {
        self.cur.step(self.data, self.entry_count)
    }
}

/// Read position in a posting list with no borrow of the section, so the
/// query engine can keep its cursors in buffers reused across queries.
/// `pos` is absolute in the postings table.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PostingsCursor {
    pos: usize,
    remaining: u32,
    prev: u64,
    first: bool,
}

impl PostingsCursor {
    /// Decodes the next posting of the postings table `data`; ends (for good)
    /// at the first malformed varint, zero delta or out-of-range id.
    fn step(&mut self, data: &[u8], entry_count: u32) -> Option<(u32, bool)> {
        if self.remaining == 0 {
            return None;
        }
        let item = self.read(data, entry_count);
        self.remaining = if item.is_some() {
            self.remaining - 1
        } else {
            0
        };
        item
    }

    fn read(&mut self, data: &[u8], entry_count: u32) -> Option<(u32, bool)> {
        let (v, p) = read_uvarint(data, self.pos)?;
        let delta = v >> 1;
        if !self.first && delta == 0 {
            return None;
        }
        let id = self.prev + delta;
        if id >= u64::from(entry_count) {
            return None;
        }
        self.pos = p;
        self.prev = id;
        self.first = false;
        Some((id as u32, v & 1 == 1))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::search::{BuildEntry, IndexBuilder};
    use alloc::string::ToString;
    use alloc::vec;
    use alloc::vec::Vec;

    fn ll(lon: f64, lat: f64) -> LonLat {
        LonLat { lon, lat }
    }

    fn hn(number: u16, suffix: u8, lon: f64, lat: f64) -> HouseNumber {
        HouseNumber {
            number,
            suffix,
            pos: ll(lon, lat),
        }
    }

    fn entry(kind: EntryKind, name: &str, ctx: &str, sc: &[&str]) -> BuildEntry {
        BuildEntry {
            kind,
            category: 0,
            commune: None,
            pos: ll(3.0870, 45.7772),
            name: name.to_string(),
            context: ctx.to_string(),
            search_context: sc.iter().map(|s| s.to_string()).collect(),
            numbers: Vec::new(),
        }
    }

    fn sample() -> Vec<u8> {
        let mut b = IndexBuilder::new();
        let mut c = entry(
            EntryKind::Commune,
            "Clermont-Ferrand",
            "63000 Puy-de-Dôme",
            &[],
        );
        c.pos = ll(3.0870, 45.7772);
        assert_eq!(b.add(c), 0);
        let mut s = entry(
            EntryKind::Street,
            "Rue Jaude",
            "63000 Clermont-Ferrand",
            &["Clermont-Ferrand", "63000"],
        );
        s.commune = Some(0);
        s.pos = ll(3.0800, 45.7790);
        s.numbers = vec![
            hn(5, 35, 3.0803, 45.7793),
            hn(1, 0, 3.0801, 45.7791),
            hn(3, 1, 3.0802, 45.7792),
        ];
        assert_eq!(b.add(s), 1);
        let mut l = entry(EntryKind::Locality, "Montferrand", "Clermont-Ferrand", &[]);
        l.commune = Some(0);
        assert_eq!(b.add(l), 2);
        let mut p = entry(
            EntryKind::Place,
            "",
            "Boulangerie, Clermont-Ferrand",
            &["Clermont-Ferrand"],
        );
        p.category = crate::search::CATEGORIES
            .iter()
            .find(|c| c.words.contains(&"boulangerie"))
            .unwrap()
            .id;
        p.commune = Some(0);
        assert_eq!(b.add(p), 3);
        b.finish()
    }

    fn dict_all(ix: &SearchIndex) -> Vec<(Vec<u8>, Postings)> {
        let mut it = ix.dict();
        let mut v = Vec::new();
        while let Some((t, p)) = it.next() {
            v.push((t.to_vec(), p));
        }
        v
    }

    fn near(a: LonLat, b: LonLat) -> bool {
        (a.lon - b.lon).abs() < 1e-7 && (a.lat - b.lat).abs() < 1e-7
    }

    #[test]
    fn round_trip() {
        let bytes = sample();
        let ix = SearchIndex::open(&bytes).unwrap();
        assert_eq!(ix.entry_count(), 4);
        let bakery = crate::search::CATEGORIES
            .iter()
            .find(|c| c.words.contains(&"boulangerie"))
            .unwrap()
            .id;
        let expect = [
            (
                EntryKind::Commune,
                0,
                None,
                ll(3.0870, 45.7772),
                "Clermont-Ferrand",
                "63000 Puy-de-Dôme",
            ),
            (
                EntryKind::Street,
                0,
                Some(0),
                ll(3.0800, 45.7790),
                "Rue Jaude",
                "63000 Clermont-Ferrand",
            ),
            (
                EntryKind::Locality,
                0,
                Some(0),
                ll(3.0870, 45.7772),
                "Montferrand",
                "Clermont-Ferrand",
            ),
            (
                EntryKind::Place,
                bakery,
                Some(0),
                ll(3.0870, 45.7772),
                "",
                "Boulangerie, Clermont-Ferrand",
            ),
        ];
        for (i, (kind, cat, commune, pos, name, ctx)) in expect.into_iter().enumerate() {
            let e = ix.entry(i as u32).unwrap();
            assert_eq!(e.kind, kind, "entry {i}");
            assert_eq!(e.category, cat, "entry {i}");
            assert_eq!(e.commune, commune, "entry {i}");
            assert!(near(e.pos, pos), "entry {i} position");
            assert_eq!(e.name, name, "entry {i}");
            assert_eq!(e.context, ctx, "entry {i}");
        }
        assert!(ix.entry(4).is_none());

        let nums: Vec<_> = ix.house_numbers(1).collect();
        let key: Vec<_> = nums.iter().map(|n| (n.number, n.suffix)).collect();
        assert_eq!(key, vec![(1, 0), (3, 1), (5, 35)]);
        assert!(near(nums[0].pos, ll(3.0801, 45.7791)));
        assert!(near(nums[1].pos, ll(3.0802, 45.7792)));
        assert!(near(nums[2].pos, ll(3.0803, 45.7793)));
        assert_eq!(ix.house_numbers(0).count(), 0);
        assert_eq!(ix.house_numbers(99).count(), 0);
    }

    #[test]
    fn dictionary_sorted_and_complete() {
        let bytes = sample();
        let ix = SearchIndex::open(&bytes).unwrap();
        let d = dict_all(&ix);
        assert_eq!(d.len() as u32, ix.token_count());
        assert!(d.windows(2).all(|w| w[0].0 < w[1].0));
        let toks: Vec<&[u8]> = d.iter().map(|(t, _)| t.as_slice()).collect();
        let expected: [&[u8]; 8] = [
            b"63000",
            b"boulangerie",
            b"clermont",
            b"ferrand",
            b"jaude",
            b"montferrand",
            b"pain",
            b"rue",
        ];
        assert_eq!(toks, expected);
        let post = |t: &str| {
            let (_, p) = d.iter().find(|(k, _)| k == t.as_bytes()).unwrap();
            ix.postings(*p).collect::<Vec<_>>()
        };
        assert_eq!(post("jaude"), vec![(1, false)]);
        assert_eq!(post("clermont"), vec![(0, false), (1, true), (3, true)]);
        assert_eq!(post("63000"), vec![(1, true)]);
        assert_eq!(ix.block_count(), ix.token_count().div_ceil(16));
        assert_eq!(ix.block_start(0), Some(0));
        assert_eq!(ix.block_start(ix.block_count()), None);
    }

    #[test]
    fn unsorted_dictionary_ends_iteration() {
        let mut bytes = sample();
        let dict_off = u32_at(&bytes, 24).unwrap() as usize;
        let dict_len = u32_at(&bytes, 28).unwrap() as usize;
        // The first token is "63000" (shared 0, length 5): make it sort last.
        let at = dict_off + 2;
        assert_eq!(&bytes[at..at + 5], b"63000");
        bytes[at..at + 5].copy_from_slice(b"zzzzz");
        assert!(dict_off + dict_len <= bytes.len());
        let ix = SearchIndex::open(&bytes).unwrap();
        assert_eq!(dict_all(&ix).len(), 1);
    }

    #[test]
    fn name_flag_wins() {
        let mut b = IndexBuilder::new();
        b.add(entry(
            EntryKind::Street,
            "Rue de Clermont",
            "x",
            &["Clermont-Ferrand"],
        ));
        let bytes = b.finish();
        let ix = SearchIndex::open(&bytes).unwrap();
        let d = dict_all(&ix);
        let flag = |t: &str| {
            let (_, p) = d.iter().find(|(k, _)| k == t.as_bytes()).unwrap();
            ix.postings(*p).next().unwrap().1
        };
        assert!(!flag("clermont"));
        assert!(flag("ferrand"));
    }

    #[test]
    fn category_words_indexed() {
        let bytes = sample();
        let ix = SearchIndex::open(&bytes).unwrap();
        let d = dict_all(&ix);
        let (_, p) = d.iter().find(|(k, _)| k == b"boulangerie").unwrap();
        assert_eq!(ix.postings(*p).collect::<Vec<_>>(), vec![(3, false)]);
    }

    fn exercise(bytes: &[u8]) {
        let Ok(ix) = SearchIndex::open(bytes) else {
            return;
        };
        for i in 0..ix.entry_count().min(64) {
            let _ = ix.entry(i);
            let _ = ix.house_numbers(i).count();
        }
        let mut it = ix.dict();
        let mut n = 0;
        while let Some((t, p)) = it.next() {
            assert!(t.len() <= 48);
            let _ = ix.postings(p).take(64).count();
            n += 1;
            assert!(n <= ix.token_count());
        }
        let _ = ix.block_start(0);
    }

    #[test]
    fn truncated_never_panics() {
        let bytes = sample();
        for n in 0..bytes.len() {
            exercise(&bytes[..n]);
        }
        exercise(&bytes);
        assert!(SearchIndex::open(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn corrupted_bytes_never_panic() {
        let bytes = sample();
        for i in 0..bytes.len() {
            let mut b = bytes.clone();
            b[i] = !b[i];
            exercise(&b);
            b[i] = 0xFF;
            exercise(&b);
        }
    }

    #[test]
    fn hostile_counts() {
        let mut h = vec![0u8; HEADER];
        h[0..4].copy_from_slice(MAGIC);
        h[4..6].copy_from_slice(&VERSION.to_le_bytes());
        h[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(SearchIndex::open(&h), Err(SearchError::BadHeader)));
        // Within the limit but far beyond the bytes present.
        h[8..12].copy_from_slice(&MAX_ENTRIES.to_le_bytes());
        h[16..20].copy_from_slice(&(HEADER as u32).to_le_bytes());
        assert!(matches!(SearchIndex::open(&h), Err(SearchError::Truncated)));
        h[8..12].copy_from_slice(&0u32.to_le_bytes());
        h[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(SearchIndex::open(&h).is_err());
        h[12..16].copy_from_slice(&0u32.to_le_bytes());
        h[4] = 9;
        assert_eq!(
            SearchIndex::open(&h).err(),
            Some(SearchError::UnsupportedVersion(9))
        );
        h[0] = b'X';
        assert_eq!(SearchIndex::open(&h).err(), Some(SearchError::BadMagic));
    }

    #[test]
    fn suffix_helpers() {
        assert_eq!(parse_suffix(""), Some(0));
        assert_eq!(parse_suffix("Bis"), Some(1));
        assert_eq!(parse_suffix("quinquies"), Some(4));
        assert_eq!(parse_suffix("b"), Some(11));
        assert_eq!(parse_suffix("zz"), None);
        let f = |n, s| {
            let mut o = String::new();
            format_house(n, s, &mut o);
            o
        };
        assert_eq!(f(12, 0), "12");
        assert_eq!(f(12, 1), "12 bis");
        assert_eq!(f(12, 11), "12 B");
    }

    /// Writes the committed fuzz seeds. Run with `BRUMIE_WRITE_FUZZ_SEEDS=1`.
    #[test]
    fn write_fuzz_seeds() {
        if std::env::var_os("BRUMIE_WRITE_FUZZ_SEEDS").is_none() {
            return;
        }
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds/search");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sample.bin"), sample()).unwrap();
        std::fs::write(dir.join("empty.bin"), IndexBuilder::new().finish()).unwrap();
        let mut b = IndexBuilder::new();
        for i in 0..40 {
            let mut e = entry(
                EntryKind::Street,
                &std::format!("Rue {i} Alpha"),
                "ctx",
                &["Ville"],
            );
            e.numbers = vec![hn(i as u16 + 1, 0, 3.0871, 45.7773)];
            b.add(e);
        }
        std::fs::write(dir.join("many.bin"), b.finish()).unwrap();
    }
}
