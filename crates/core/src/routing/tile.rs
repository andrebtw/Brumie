// SPDX-License-Identifier: GPL-3.0-or-later
//! Routing tile and section byte layout, plus the validating zero-copy reader.
//!
//! All integers are little-endian. Nothing is compressed.
//!
//! # Section (`BRRT`)
//!
//! ```text
//! 0   [u8;4]  magic "BRRT"
//! 4   u16     version (1)
//! 6   u16     reserved
//! 8   u32     tile count (<= 1 << 20)
//! 12  directory: count x 20 bytes, strictly ascending by (level, tile)
//!       0 u8 level, 1 [u8;3] zero, 4 u32 tile, 8 u64 offset (from section
//!       start, at or after the end of the directory), 16 u32 length (<= 16 MiB)
//! ..  tile bytes
//! ```
//!
//! # Tile (`BRTL`)
//!
//! ```text
//! 0   [u8;4]  magic "BRTL"
//! 4   u16     version (1)
//! 6   u16     reserved
//! 8   u32     node count        (<= 1 << 21)
//! 12  u32     edge count        (<= 1 << 21)
//! 16  u32     transition count  (<= 2 * node count)
//! 20  u32     info blob length
//! 24  8 bytes reserved
//! 32  nodes       node count x 20 bytes
//! ..  edges       edge count x 32 bytes
//! ..  transitions transition count x 8 bytes (GraphId::to_u64)
//! ..  info blob
//! ```
//!
//! The file length must equal the sum exactly and be at most 16 MiB.
//!
//! Node (20 bytes): `i32 lon_e7, i32 lat_e7, u32 first_edge, u32 first_transition,
//! u8 edge_count (<= 64), u8 transition_count (<= 2), u8 flags (bit 0 traffic
//! signals), u8 zero`. A node's edges are contiguous.
//!
//! Edge (32 bytes): `u64 end (GraphId), u64 restrictions, u32 info_offset,
//! f32 length_m, u8 opposing (0xFF none, else < 64), u8 speed_kmh,
//! u8 speed_limit_kmh (0 unknown), u8 class, u8 flags (bit 0 link, 1 toll,
//! 2 roundabout, 3 reversed), [u8;3] zero`.
//!
//! Info entry, at `info_offset` in the blob, shared by an edge and its opposing
//! edge (the second one sets the *reversed* flag):
//!
//! ```text
//! u8 name_len, name (UTF-8), u8 ref_len, ref (UTF-8),
//! u8 fwd_lane_count (<= 16), fwd_lane_count x u16 lane direction bits,
//! u8 bwd_lane_count (<= 16), bwd_lane_count x u16 lane direction bits,
//! u16 shape_count (<= 4096), then shape_count x (zigzag varint d_lon_e7,
//! zigzag varint d_lat_e7), each delta from the previous point (first from 0).
//! ```
//!
//! Varints are LEB128, at most 5 bytes. The shape is stored in the direction of
//! the edge without the reversed flag. Two lane lists are stored: forward (for
//! the edge without the flag) and backward (for the edge with it). Each edge
//! reports the list that matches its own reversed bit.
//!
//! GraphId (u64): bits 0..3 level (0..=2), 3..25 tile, 25..57 index in tile,
//! 57..64 reserved and zero. A stored id with a reserved bit set or a level
//! above 2 is invalid: `edge()` returns `None` for an edge with such an `end`,
//! and `transitions()` skips such a record.
use core::fmt;
use core::ops::Range;

use crate::geo::LonLat;

pub(crate) const SECTION_MAGIC: &[u8; 4] = b"BRRT";
pub(crate) const TILE_MAGIC: &[u8; 4] = b"BRTL";
pub(crate) const VERSION: u16 = 1;
pub(crate) const MAX_TILES: usize = 1 << 20;
pub(crate) const MAX_TILE_BYTES: usize = 16 << 20;
pub(crate) const MAX_RECORDS: usize = 1 << 21;
pub(crate) const MAX_NODE_EDGES: usize = 64;
pub(crate) const MAX_NODE_TRANSITIONS: usize = 2;
#[cfg(feature = "write")]
pub(crate) const MAX_TEXT: usize = 255;
pub(crate) const MAX_SHAPE: usize = 4096;
pub(crate) const MAX_LANES: usize = 16;
pub(crate) const SECTION_HEADER: usize = 12;
pub(crate) const DIR_ENTRY: usize = 20;
pub(crate) const TILE_HEADER: usize = 32;
pub(crate) const NODE_SIZE: usize = 20;
pub(crate) const EDGE_SIZE: usize = 32;
pub(crate) const TRANSITION_SIZE: usize = 8;
pub(crate) const NO_OPPOSING: u8 = 0xFF;
pub(crate) const FLAG_LINK: u8 = 1;
pub(crate) const FLAG_TOLL: u8 = 2;
pub(crate) const FLAG_ROUNDABOUT: u8 = 4;
pub(crate) const FLAG_REVERSED: u8 = 8;
pub(crate) const LON_LIMIT_E7: i64 = 1_800_000_000;
pub(crate) const LAT_LIMIT_E7: i64 = 900_000_000;

/// Tile edge length in degrees per level (0 highway, 1 arterial, 2 local).
pub const LEVEL_TILE_DEG: [f64; 3] = [4.0, 1.0, 0.25];

/// Why a tile or section was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileError {
    Truncated,
    BadMagic,
    UnsupportedVersion(u16),
    TooLarge,
    BadLayout,
    BadDirectory,
}

impl fmt::Display for TileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TileError::Truncated => f.write_str("routing data is truncated"),
            TileError::BadMagic => f.write_str("not routing data"),
            TileError::UnsupportedVersion(v) => write!(f, "unsupported routing version {v}"),
            TileError::TooLarge => f.write_str("routing data exceeds its limits"),
            TileError::BadLayout => f.write_str("routing tile layout is inconsistent"),
            TileError::BadDirectory => f.write_str("routing directory is malformed"),
        }
    }
}

/// Identifies a node: level (3 bits), tile (22 bits), index in tile (32 bits).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GraphId {
    pub level: u8,
    pub tile: u32,
    pub index: u32,
}

impl GraphId {
    /// Packs into bits 0..3 level, 3..25 tile, 25..57 index; 57..64 stay zero.
    pub fn to_u64(self) -> u64 {
        u64::from(self.level & 7)
            | (u64::from(self.tile) & 0x3F_FFFF) << 3
            | u64::from(self.index) << 25
    }

    /// Inverse of [`Self::to_u64`]; `None` if a reserved bit is set or the
    /// level is above 2.
    pub fn from_u64(v: u64) -> Option<Self> {
        let level = (v & 7) as u8;
        if v >> 57 != 0 || level > 2 {
            return None;
        }
        Some(GraphId {
            level,
            tile: ((v >> 3) & 0x3F_FFFF) as u32,
            index: (v >> 25) as u32,
        })
    }
}

/// Tile number of `p` at `level` (row-major, lon -180..180, lat -90..90).
/// Levels above 2 count as 2; out-of-range positions clamp to the border tile.
pub fn tile_for(level: u8, p: LonLat) -> u32 {
    let deg = LEVEL_TILE_DEG[usize::from(level.min(2))];
    let cols = libm::round(360.0 / deg) as u32;
    let rows = libm::round(180.0 / deg) as u32;
    let cell = |v: f64, n: u32| -> u32 {
        let c = libm::floor(v / deg);
        if c.is_nan() {
            0
        } else {
            c.clamp(0.0, f64::from(n - 1)) as u32
        }
    };
    cell(p.lat + 90.0, rows) * cols + cell(p.lon + 180.0, cols)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RoadClass {
    Motorway,
    Trunk,
    Primary,
    Secondary,
    Tertiary,
    Unclassified,
    Residential,
    LivingStreet,
    Service,
}

impl RoadClass {
    /// Graph level this class belongs to.
    pub fn level(self) -> u8 {
        match self {
            RoadClass::Motorway | RoadClass::Trunk | RoadClass::Primary => 0,
            RoadClass::Secondary | RoadClass::Tertiary => 1,
            _ => 2,
        }
    }

    pub(crate) fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => RoadClass::Motorway,
            1 => RoadClass::Trunk,
            2 => RoadClass::Primary,
            3 => RoadClass::Secondary,
            4 => RoadClass::Tertiary,
            5 => RoadClass::Unclassified,
            6 => RoadClass::Residential,
            7 => RoadClass::LivingStreet,
            8 => RoadClass::Service,
            _ => return None,
        })
    }
}

/// Lane direction bits (OSM `turn:lanes`); a lane may combine several.
pub struct LaneDir;

impl LaneDir {
    pub const LEFT: u16 = 1 << 0;
    pub const SLIGHT_LEFT: u16 = 1 << 1;
    pub const SHARP_LEFT: u16 = 1 << 2;
    pub const THROUGH: u16 = 1 << 3;
    pub const RIGHT: u16 = 1 << 4;
    pub const SLIGHT_RIGHT: u16 = 1 << 5;
    pub const SHARP_RIGHT: u16 = 1 << 6;
    pub const REVERSE: u16 = 1 << 7;
    pub const MERGE_LEFT: u16 = 1 << 8;
    pub const MERGE_RIGHT: u16 = 1 << 9;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeRec {
    pub pos: LonLat,
    pub traffic_signals: bool,
}

/// A directed edge. See the module docs of [`crate::routing`] for the meaning
/// of `opposing` and `restrictions`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeRec {
    pub end: GraphId,
    pub opposing: Option<u8>,
    pub length_m: f32,
    pub speed_kmh: u8,
    /// 0 = unknown.
    pub speed_limit_kmh: u8,
    pub class: RoadClass,
    pub link: bool,
    pub toll: bool,
    pub roundabout: bool,
    pub restrictions: u64,
}

/// Names, shape and lanes of an edge.
#[derive(Clone, Copy, Debug)]
pub struct EdgeInfo<'a> {
    pub name: &'a str,
    pub road_ref: &'a str,
    lanes_fwd: &'a [u8],
    lanes_bwd: &'a [u8],
    shape: &'a [u8],
    shape_count: u16,
    last: (i64, i64),
    reversed: bool,
}

impl<'a> EdgeInfo<'a> {
    /// Shape points in the edge's direction.
    pub fn shape(&self) -> impl Iterator<Item = LonLat> + use<'a> {
        ShapeIter {
            data: self.shape,
            pos: 0,
            end: self.shape.len(),
            remaining: self.shape_count,
            cur: if self.reversed { self.last } else { (0, 0) },
            started: false,
            reversed: self.reversed,
        }
    }

    /// Lane direction bits, one per lane, for this edge's own direction.
    pub fn lanes(&self) -> impl Iterator<Item = u16> + use<'a> {
        let lanes: &'a [u8] = if self.reversed {
            self.lanes_bwd
        } else {
            self.lanes_fwd
        };
        lanes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
    }
}

struct InfoHead<'a> {
    name: &'a str,
    road_ref: &'a str,
    lanes_fwd: &'a [u8],
    lanes_bwd: &'a [u8],
    shape_count: u16,
    /// Offset of the first shape point in the info block.
    shape_start: usize,
    reversed: bool,
}

/// An edge's shape as stored, read once from start to end: see
/// [`TileView::edge_shape`].
#[derive(Clone, Copy, Debug)]
pub struct StoredShape<'a> {
    data: &'a [u8],
    /// Points the entry claims to hold.
    pub count: u16,
    /// The edge runs against the stored order.
    pub reversed: bool,
}

impl<'a> StoredShape<'a> {
    /// The stored points in stored order. Stops early at a malformed point
    /// or one out of range: the shape is valid only if all
    /// [`count`](Self::count) points come out.
    pub fn points(&self) -> impl Iterator<Item = LonLat> + use<'a> {
        ShapeIter {
            data: self.data,
            pos: 0,
            end: self.data.len(),
            remaining: self.count,
            cur: (0, 0),
            started: false,
            reversed: false,
        }
    }
}

struct ShapeIter<'a> {
    data: &'a [u8],
    pos: usize,
    end: usize,
    remaining: u16,
    cur: (i64, i64),
    started: bool,
    reversed: bool,
}

impl ShapeIter<'_> {
    fn step(&mut self) -> Option<()> {
        if self.reversed {
            if self.started {
                let (dlat, e) = read_varint_back(self.data, self.end)?;
                let (dlon, e) = read_varint_back(self.data, e)?;
                self.end = e;
                self.cur = (self.cur.0 - dlon, self.cur.1 - dlat);
            }
        } else {
            let (dlon, p) = read_varint(self.data, self.pos)?;
            let (dlat, p) = read_varint(self.data, p)?;
            self.pos = p;
            self.cur = (self.cur.0 + dlon, self.cur.1 + dlat);
        }
        self.started = true;
        // `edge_info` checks every point already; `StoredShape` relies on this.
        (self.cur.0.abs() <= LON_LIMIT_E7 && self.cur.1.abs() <= LAT_LIMIT_E7).then_some(())
    }
}

impl Iterator for ShapeIter<'_> {
    type Item = LonLat;
    fn next(&mut self) -> Option<LonLat> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        if self.step().is_none() {
            self.remaining = 0;
            return None;
        }
        Some(from_e7(self.cur.0, self.cur.1))
    }
}

fn from_e7(lon: i64, lat: i64) -> LonLat {
    LonLat {
        lon: lon as f64 / 1e7,
        lat: lat as f64 / 1e7,
    }
}

/// Reads a LEB128 zigzag varint (at most 5 bytes) at `pos`.
fn read_varint(data: &[u8], mut pos: usize) -> Option<(i64, usize)> {
    let mut v: u64 = 0;
    for i in 0..5 {
        let b = *data.get(pos)?;
        pos += 1;
        v |= u64::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            return Some((((v >> 1) as i64) ^ -((v & 1) as i64), pos));
        }
    }
    None
}

/// Reads the varint that ends just before `end`; returns it and its start.
fn read_varint_back(data: &[u8], end: usize) -> Option<(i64, usize)> {
    if end == 0 || end > data.len() || data[end - 1] & 0x80 != 0 {
        return None;
    }
    let mut start = end - 1;
    while start > 0 && data[start - 1] & 0x80 != 0 {
        start -= 1;
        if end - start > 5 {
            return None;
        }
    }
    let (v, p) = read_varint(data, start)?;
    (p == end).then_some((v, start))
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(o..o.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(o..o.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn i32_at(b: &[u8], o: usize) -> Option<i32> {
    Some(i32::from_le_bytes(
        b.get(o..o.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(o..o.checked_add(8)?)?.try_into().ok()?,
    ))
}

fn check_header(b: &[u8], magic: &[u8; 4], min: usize) -> Result<(), TileError> {
    if b.len() < min {
        return Err(if b.len() >= 4 && &b[..4] != magic {
            TileError::BadMagic
        } else {
            TileError::Truncated
        });
    }
    if &b[..4] != magic {
        return Err(TileError::BadMagic);
    }
    match u16_at(b, 4) {
        Some(VERSION) => Ok(()),
        Some(v) => Err(TileError::UnsupportedVersion(v)),
        None => Err(TileError::Truncated),
    }
}

/// A validated view of one routing tile.
#[derive(Clone, Copy, Debug)]
pub struct TileView<'a> {
    nodes: &'a [u8],
    edges: &'a [u8],
    transitions: &'a [u8],
    info: &'a [u8],
    node_count: u32,
    edge_count: u32,
    transition_count: u32,
}

impl<'a> TileView<'a> {
    /// Checks the header and that the record tables fit the bytes exactly.
    /// Individual records are validated when accessed.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, TileError> {
        check_header(bytes, TILE_MAGIC, TILE_HEADER)?;
        if bytes.len() > MAX_TILE_BYTES {
            return Err(TileError::TooLarge);
        }
        let n = u32_at(bytes, 8).ok_or(TileError::Truncated)?;
        let e = u32_at(bytes, 12).ok_or(TileError::Truncated)?;
        let t = u32_at(bytes, 16).ok_or(TileError::Truncated)?;
        let info_len = u32_at(bytes, 20).ok_or(TileError::Truncated)?;
        if n as usize > MAX_RECORDS || e as usize > MAX_RECORDS || u64::from(t) > 2 * u64::from(n) {
            return Err(TileError::TooLarge);
        }
        let total = TILE_HEADER as u64
            + u64::from(n) * NODE_SIZE as u64
            + u64::from(e) * EDGE_SIZE as u64
            + u64::from(t) * TRANSITION_SIZE as u64
            + u64::from(info_len);
        if total > bytes.len() as u64 {
            return Err(TileError::Truncated);
        }
        if total != bytes.len() as u64 {
            return Err(TileError::BadLayout);
        }
        let (_, rest) = bytes.split_at(TILE_HEADER);
        let (nodes, rest) = rest.split_at(n as usize * NODE_SIZE);
        let (edges, rest) = rest.split_at(e as usize * EDGE_SIZE);
        let (transitions, info) = rest.split_at(t as usize * TRANSITION_SIZE);
        Ok(TileView {
            nodes,
            edges,
            transitions,
            info,
            node_count: n,
            edge_count: e,
            transition_count: t,
        })
    }

    pub fn node_count(&self) -> u32 {
        self.node_count
    }

    pub fn edge_count(&self) -> u32 {
        self.edge_count
    }

    fn node_bytes(&self, i: u32) -> Option<&'a [u8]> {
        let o = (i as usize).checked_mul(NODE_SIZE)?;
        self.nodes.get(o..o.checked_add(NODE_SIZE)?)
    }

    fn edge_bytes(&self, i: u32) -> Option<&'a [u8]> {
        let o = (i as usize).checked_mul(EDGE_SIZE)?;
        self.edges.get(o..o.checked_add(EDGE_SIZE)?)
    }

    pub fn node(&self, i: u32) -> Option<NodeRec> {
        let b = self.node_bytes(i)?;
        let lon = i64::from(i32_at(b, 0)?);
        let lat = i64::from(i32_at(b, 4)?);
        if lon.abs() > LON_LIMIT_E7 || lat.abs() > LAT_LIMIT_E7 {
            return None;
        }
        Some(NodeRec {
            pos: from_e7(lon, lat),
            traffic_signals: b[18] & 1 != 0,
        })
    }

    /// Range of edge indices leaving node `i`.
    pub fn node_edges(&self, i: u32) -> Option<Range<u32>> {
        let b = self.node_bytes(i)?;
        let start = u32_at(b, 8)?;
        let count = u32::from(b[16]);
        let end = start.checked_add(count)?;
        (count as usize <= MAX_NODE_EDGES && end <= self.edge_count).then_some(start..end)
    }

    pub fn edge(&self, i: u32) -> Option<EdgeRec> {
        let b = self.edge_bytes(i)?;
        let length_m = f32::from_bits(u32_at(b, 20)?);
        if !length_m.is_finite() || length_m < 0.0 {
            return None;
        }
        let opposing = match b[24] {
            NO_OPPOSING => None,
            v if usize::from(v) < MAX_NODE_EDGES => Some(v),
            _ => return None,
        };
        let flags = b[28];
        Some(EdgeRec {
            end: GraphId::from_u64(u64_at(b, 0)?)?,
            opposing,
            length_m,
            speed_kmh: b[25].clamp(5, 130),
            speed_limit_kmh: b[26],
            class: RoadClass::from_u8(b[27])?,
            link: flags & FLAG_LINK != 0,
            toll: flags & FLAG_TOLL != 0,
            roundabout: flags & FLAG_ROUNDABOUT != 0,
            restrictions: u64_at(b, 8)?,
        })
    }

    /// Names, shape and lanes of edge `i`; `None` if the info entry is malformed.
    pub fn edge_info(&self, i: u32) -> Option<EdgeInfo<'a>> {
        let h = self.info_head(i)?;
        let d = self.info;
        let mut p = h.shape_start;
        let (mut lon, mut lat) = (0i64, 0i64);
        for _ in 0..h.shape_count {
            let (dlon, q) = read_varint(d, p)?;
            let (dlat, q) = read_varint(d, q)?;
            p = q;
            lon += dlon;
            lat += dlat;
            if lon.abs() > LON_LIMIT_E7 || lat.abs() > LAT_LIMIT_E7 {
                return None;
            }
        }
        Some(EdgeInfo {
            name: h.name,
            road_ref: h.road_ref,
            lanes_fwd: h.lanes_fwd,
            lanes_bwd: h.lanes_bwd,
            shape: &d[h.shape_start..p],
            shape_count: h.shape_count,
            last: (lon, lat),
            reversed: h.reversed,
        })
    }

    /// The shape of edge `i` in stored order (the way's direction, reversed
    /// against the edge when [`StoredShape::reversed`]), without decoding it.
    /// `None` when the info entry's names or lanes are malformed. The shape
    /// itself is checked while it is read: [`edge_info`](Self::edge_info)
    /// returns `Some` exactly when this is `Some` and its points yield
    /// [`StoredShape::count`] points.
    pub fn edge_shape(&self, i: u32) -> Option<StoredShape<'a>> {
        let h = self.info_head(i)?;
        Some(StoredShape {
            data: self.info.get(h.shape_start..)?,
            count: h.shape_count,
            reversed: h.reversed,
        })
    }

    /// Everything in edge `i`'s info entry before the shape points.
    fn info_head(&self, i: u32) -> Option<InfoHead<'a>> {
        let b = self.edge_bytes(i)?;
        let off = u32_at(b, 16)? as usize;
        let reversed = b[28] & FLAG_REVERSED != 0;
        let d = self.info;
        if off >= self.info.len() {
            return None;
        }
        let mut p = off;
        let text = |p: &mut usize| -> Option<&'a str> {
            let len = usize::from(*d.get(*p)?);
            let s = d.get(*p + 1..*p + 1 + len)?;
            *p += 1 + len;
            core::str::from_utf8(s).ok()
        };
        let name = text(&mut p)?;
        let road_ref = text(&mut p)?;
        let lane_list = |p: &mut usize| -> Option<&'a [u8]> {
            let n = usize::from(*d.get(*p)?);
            if n > MAX_LANES {
                return None;
            }
            let l = d.get(*p + 1..*p + 1 + 2 * n)?;
            *p += 1 + 2 * n;
            Some(l)
        };
        let lanes_fwd = lane_list(&mut p)?;
        let lanes_bwd = lane_list(&mut p)?;
        let shape_count = u16_at(d, p)?;
        if usize::from(shape_count) > MAX_SHAPE {
            return None;
        }
        Some(InfoHead {
            name,
            road_ref,
            lanes_fwd,
            lanes_bwd,
            shape_count,
            shape_start: p + 2,
            reversed,
        })
    }

    /// Transition targets of node `i` (its copies on other levels).
    pub fn transitions(&self, i: u32) -> impl Iterator<Item = GraphId> + use<'a> {
        let range = self.node_bytes(i).and_then(|b| {
            let start = u32_at(b, 12)?;
            let end = start.checked_add(u32::from(b[17]))?;
            (usize::from(b[17]) <= MAX_NODE_TRANSITIONS && end <= self.transition_count)
                .then_some(start..end)
        });
        let data = self.transitions;
        range.unwrap_or(0..0).filter_map(move |k| {
            GraphId::from_u64(u64_at(data, (k as usize).checked_mul(TRANSITION_SIZE)?)?)
        })
    }
}

/// A routing section: a directory of tiles sorted by `(level, tile)`.
#[derive(Clone, Copy, Debug)]
pub struct RoutingSection<'a> {
    bytes: &'a [u8],
    count: usize,
}

impl<'a> RoutingSection<'a> {
    /// Validates the whole directory: sorted, in bounds, within limits.
    pub fn open(bytes: &'a [u8]) -> Result<Self, TileError> {
        check_header(bytes, SECTION_MAGIC, SECTION_HEADER)?;
        let count = u32_at(bytes, 8).ok_or(TileError::Truncated)? as usize;
        if count > MAX_TILES {
            return Err(TileError::TooLarge);
        }
        let dir_end = SECTION_HEADER + count * DIR_ENTRY;
        if bytes.len() < dir_end {
            return Err(TileError::Truncated);
        }
        let s = RoutingSection { bytes, count };
        let mut prev: Option<(u8, u32)> = None;
        for i in 0..count {
            let (level, tile, off, len) = s.entry(i).ok_or(TileError::BadDirectory)?;
            if prev.is_some_and(|p| p >= (level, tile)) {
                return Err(TileError::BadDirectory);
            }
            prev = Some((level, tile));
            let end = off
                .checked_add(u64::from(len))
                .ok_or(TileError::BadDirectory)?;
            if len as usize > MAX_TILE_BYTES || off < dir_end as u64 || end > bytes.len() as u64 {
                return Err(TileError::BadDirectory);
            }
        }
        Ok(s)
    }

    fn entry(&self, i: usize) -> Option<(u8, u32, u64, u32)> {
        let o = SECTION_HEADER.checked_add(i.checked_mul(DIR_ENTRY)?)?;
        let b = self.bytes.get(o..o.checked_add(DIR_ENTRY)?)?;
        Some((b[0], u32_at(b, 4)?, u64_at(b, 8)?, u32_at(b, 16)?))
    }

    /// Bytes of the tile `(level, tile)`, if present.
    pub fn tile(&self, level: u8, tile: u32) -> Option<&'a [u8]> {
        let (mut lo, mut hi) = (0usize, self.count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let (l, t, off, len) = self.entry(mid)?;
            match (l, t).cmp(&(level, tile)) {
                core::cmp::Ordering::Equal => {
                    let off = usize::try_from(off).ok()?;
                    return self.bytes.get(off..off.checked_add(len as usize)?);
                }
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }
}

#[cfg(all(test, feature = "write"))]
mod tests {
    use super::*;
    use crate::routing::{TileBuilder, write_section};
    use alloc::vec;
    use alloc::vec::Vec;

    fn close(a: LonLat, b: LonLat) -> bool {
        (a.lon - b.lon).abs() < 1e-7 && (a.lat - b.lat).abs() < 1e-7
    }

    fn ll(lon: f64, lat: f64) -> LonLat {
        LonLat { lon, lat }
    }

    fn gid(index: u32) -> GraphId {
        GraphId {
            level: 2,
            tile: 7,
            index,
        }
    }

    fn edge(end: u32, class: RoadClass) -> EdgeRec {
        EdgeRec {
            end: gid(end),
            opposing: None,
            length_m: 123.5,
            speed_kmh: 50,
            speed_limit_kmh: 0,
            class,
            link: false,
            toll: false,
            roundabout: false,
            restrictions: 0,
        }
    }

    const SHAPE: [(f64, f64); 4] = [
        (3.0863, 45.7772),
        (3.0871, 45.7775),
        (3.0880, 45.7771),
        (3.0890, 45.7780),
    ];

    fn shape() -> Vec<LonLat> {
        SHAPE.iter().map(|&(a, b)| ll(a, b)).collect()
    }

    fn lanes() -> [u16; 3] {
        [
            LaneDir::LEFT,
            LaneDir::THROUGH,
            LaneDir::THROUGH | LaneDir::RIGHT,
        ]
    }

    fn lanes_back() -> [u16; 2] {
        [LaneDir::LEFT | LaneDir::THROUGH, LaneDir::RIGHT]
    }

    fn exp_nodes() -> [NodeRec; 3] {
        [
            NodeRec {
                pos: ll(3.0863, 45.7772),
                traffic_signals: true,
            },
            NodeRec {
                pos: ll(3.0890, 45.7780),
                traffic_signals: false,
            },
            NodeRec {
                pos: ll(3.2, 45.9),
                traffic_signals: false,
            },
        ]
    }

    fn exp_edges() -> [EdgeRec; 4] {
        let mut e0 = edge(1, RoadClass::Residential);
        e0.opposing = Some(0);
        e0.speed_limit_kmh = 30;
        e0.restrictions = 0b101;
        let mut e1 = edge(0, RoadClass::Residential);
        e1.opposing = Some(0);
        e1.length_m = 124.25;
        e1.speed_kmh = 30;
        let mut e2 = edge(2, RoadClass::Motorway);
        e2.toll = true;
        e2.speed_kmh = 130;
        e2.speed_limit_kmh = 130;
        e2.length_m = 5000.0;
        e2.link = true;
        let mut e3 = edge(0, RoadClass::Tertiary);
        e3.roundabout = true;
        e3.restrictions = u64::MAX;
        e3.length_m = 77.0;
        [e0, e1, e2, e3]
    }

    /// 3 nodes, 4 edges: 0->1 (named, lanes), 1->0 (opposing, reversed),
    /// 1->2 (oneway toll motorway), 2->0 (roundabout).
    fn sample() -> Vec<u8> {
        let mut b = TileBuilder::new();
        let a = b.add_info("Rue Blatin", "D 2009", &shape(), &lanes(), &lanes_back());
        let c = b.add_info("", "", &[ll(3.1, 45.8), ll(3.2, 45.9)], &[], &[]);
        let (n, e) = (exp_nodes(), exp_edges());
        b.add_node(n[0]);
        b.add_edge(e[0], a, false);
        b.add_node(n[1]);
        b.add_edge(e[1], a, true);
        b.add_edge(e[2], c, false);
        b.add_transition(GraphId {
            level: 0,
            tile: 3,
            index: 9,
        });
        b.add_transition(GraphId {
            level: 1,
            tile: 4,
            index: 2,
        });
        b.add_node(n[2]);
        b.add_edge(e[3], c, false);
        b.finish()
    }

    #[test]
    fn graph_id_round_trip() {
        for id in [
            GraphId {
                level: 2,
                tile: 1_036_799,
                index: u32::MAX,
            },
            GraphId {
                level: 0,
                tile: 0,
                index: 0,
            },
        ] {
            assert_eq!(GraphId::from_u64(id.to_u64()), Some(id));
        }
        assert_eq!(GraphId::from_u64(0).map(GraphId::to_u64), Some(0));
        // Reserved bits set, or level above 2: invalid.
        assert_eq!(GraphId::from_u64(1 << 57), None);
        assert_eq!(GraphId::from_u64(u64::MAX), None);
        assert_eq!(GraphId::from_u64(3), None);
        assert_eq!(GraphId::from_u64(7 | (5 << 3)), None);
    }

    #[test]
    fn tile_for_clermont() {
        let t = tile_for(2, ll(3.0863, 45.7772));
        assert_eq!(t, 543 * 1440 + 732);
        assert_eq!(tile_for(2, ll(180.0, 90.0)), 1_036_799);
        assert_eq!(tile_for(2, ll(f64::NAN, f64::NAN)), 0);
        assert_eq!(tile_for(0, ll(-180.0, -90.0)), 0);
        assert_eq!(tile_for(1, ll(0.0, 0.0)), 90 * 360 + 180);
    }

    #[test]
    fn road_class_levels() {
        assert_eq!(RoadClass::Trunk.level(), 0);
        assert_eq!(RoadClass::Tertiary.level(), 1);
        assert_eq!(RoadClass::Service.level(), 2);
        for v in 0..=8u8 {
            assert_eq!(RoadClass::from_u8(v).map(|c| c as u8), Some(v));
        }
        assert!(RoadClass::from_u8(9).is_none());
    }

    #[test]
    fn tile_round_trip() {
        let bytes = sample();
        let t = TileView::parse(&bytes).unwrap();
        assert_eq!((t.node_count(), t.edge_count()), (3, 4));

        for (i, want) in exp_nodes().iter().enumerate() {
            let got = t.node(i as u32).unwrap();
            assert!(close(got.pos, want.pos), "node {i} position differs");
            assert_eq!(got.traffic_signals, want.traffic_signals);
        }
        assert!(t.node(3).is_none());
        assert_eq!(t.node_edges(0), Some(0..1));
        assert_eq!(t.node_edges(1), Some(1..3));
        assert_eq!(t.node_edges(2), Some(3..4));
        assert_eq!(t.node_edges(3), None);

        for (i, want) in exp_edges().into_iter().enumerate() {
            assert_eq!(t.edge(i as u32), Some(want), "edge {i}");
        }
        assert!(t.edge(4).is_none());

        let info = t.edge_info(0).unwrap();
        assert_eq!(info.name, "Rue Blatin");
        assert_eq!(info.road_ref, "D 2009");
        let got: Vec<LonLat> = info.shape().collect();
        let want = shape();
        assert_eq!(got.len(), want.len());
        assert!(
            got.iter().zip(&want).all(|(a, b)| close(*a, *b)),
            "shape differs"
        );
        assert_eq!(info.lanes().collect::<Vec<_>>(), lanes().to_vec());

        let plain = t.edge_info(2).unwrap();
        assert_eq!((plain.name, plain.road_ref), ("", ""));
        assert_eq!(plain.lanes().count(), 0);

        assert_eq!(t.transitions(0).count(), 0);
        assert_eq!(
            t.transitions(1).collect::<Vec<_>>(),
            vec![
                GraphId {
                    level: 0,
                    tile: 3,
                    index: 9
                },
                GraphId {
                    level: 1,
                    tile: 4,
                    index: 2
                }
            ]
        );
        assert_eq!(t.transitions(99).count(), 0);
    }

    #[test]
    fn opposing_edges_have_their_own_lanes() {
        let bytes = sample();
        let t = TileView::parse(&bytes).unwrap();
        let fwd: Vec<u16> = t.edge_info(0).unwrap().lanes().collect();
        let back: Vec<u16> = t.edge_info(1).unwrap().lanes().collect();
        assert_eq!(fwd, lanes().to_vec());
        assert_eq!(back, lanes_back().to_vec());
    }

    #[test]
    fn bad_graph_ids_are_rejected() {
        let mut bytes = sample();
        let edge0 = TILE_HEADER + 3 * NODE_SIZE;
        // Edge 0 end: reserved bit set. Edge 1 end: level 3.
        bytes[edge0 + 7] = 0x02;
        bytes[edge0 + EDGE_SIZE] = 3;
        // Node 1's first transition: level 5.
        let trans = TILE_HEADER + 3 * NODE_SIZE + 4 * EDGE_SIZE;
        bytes[trans] = 5;
        let t = TileView::parse(&bytes).unwrap();
        assert!(t.edge(0).is_none() && t.edge(1).is_none());
        assert!(t.edge(2).is_some());
        let tr: Vec<GraphId> = t.transitions(1).collect();
        assert_eq!(tr.len(), 1);
        assert_eq!(tr[0].level, 1);
    }

    #[test]
    fn reader_clamps_speed() {
        let mut b = TileBuilder::new();
        let i = b.add_info("", "", &[], &[], &[]);
        b.add_node(NodeRec {
            pos: ll(1.0, 1.0),
            traffic_signals: false,
        });
        let mut slow = edge(0, RoadClass::Service);
        slow.speed_kmh = 0;
        let mut fast = edge(0, RoadClass::Service);
        fast.speed_kmh = 250;
        b.add_edge(slow, i, false);
        b.add_edge(fast, i, false);
        let bytes = b.finish();
        let t = TileView::parse(&bytes).unwrap();
        assert_eq!(t.edge(0).unwrap().speed_kmh, 5);
        assert_eq!(t.edge(1).unwrap().speed_kmh, 130);
    }

    #[test]
    fn opposing_edges_share_reversed_shape() {
        let bytes = sample();
        let t = TileView::parse(&bytes).unwrap();
        let fwd: Vec<LonLat> = t.edge_info(0).unwrap().shape().collect();
        let mut back: Vec<LonLat> = t.edge_info(1).unwrap().shape().collect();
        assert_eq!(fwd.len(), 4);
        back.reverse();
        assert!(fwd == back, "reversed shape is not the mirror image");
        assert_eq!(t.edge_info(1).unwrap().name, "Rue Blatin");
    }

    fn section() -> Vec<u8> {
        write_section(&[
            (2, 9, vec![9; 5]),
            (0, 4, sample()),
            (1, 3, vec![1, 2, 3]),
            (1, 8, vec![8]),
        ])
    }

    #[test]
    fn section_lookup() {
        let bytes = section();
        let s = RoutingSection::open(&bytes).unwrap();
        assert_eq!(s.tile(1, 3), Some(&[1u8, 2, 3][..]));
        assert_eq!(s.tile(1, 8), Some(&[8u8][..]));
        assert_eq!(s.tile(2, 9), Some(&[9u8; 5][..]));
        assert_eq!(s.tile(0, 4).map(|b| b.len()), Some(sample().len()));
        assert!(TileView::parse(s.tile(0, 4).unwrap()).is_ok());
        assert_eq!(s.tile(1, 4), None);
        assert_eq!(s.tile(0, 3), None);
        assert_eq!(s.tile(2, 0), None);
        assert_eq!(s.tile(7, 0), None);
        let empty = write_section(&[]);
        assert_eq!(RoutingSection::open(&empty).unwrap().tile(0, 0), None);
    }

    fn walk(t: &TileView) {
        for i in 0..t.node_count().min(64) {
            let _ = t.node(i);
            let _ = t.transitions(i).count();
            if let Some(r) = t.node_edges(i) {
                for e in r {
                    let _ = t.edge(e);
                }
            }
        }
        for e in 0..t.edge_count().min(64) {
            if let Some(info) = t.edge_info(e) {
                let _ = (info.shape().count(), info.lanes().count());
            }
            shape_agrees(t, e);
        }
    }

    /// `edge_shape` is valid exactly when `edge_info` is, with the same points.
    fn shape_agrees(t: &TileView, e: u32) {
        let stored = t.edge_shape(e).and_then(|s| {
            let mut pts: Vec<LonLat> = s.points().collect();
            if s.reversed {
                pts.reverse();
            }
            (pts.len() == usize::from(s.count)).then_some(pts)
        });
        let info = t.edge_info(e).map(|i| i.shape().collect::<Vec<_>>());
        assert_eq!(stored, info, "edge {e}");
    }

    #[test]
    fn stored_shape_matches_edge_info() {
        let bytes = sample();
        let t = TileView::parse(&bytes).unwrap();
        for e in 0..t.edge_count() {
            assert!(t.edge_shape(e).is_some());
            shape_agrees(&t, e);
        }
        assert!(t.edge_shape(t.edge_count()).is_none());
    }

    #[test]
    fn truncated_never_panics() {
        let tile = sample();
        for n in 0..tile.len() {
            match TileView::parse(&tile[..n]) {
                Err(_) => {}
                Ok(t) => walk(&t),
            }
        }
        let sec = section();
        for n in 0..sec.len() {
            if let Ok(s) = RoutingSection::open(&sec[..n]) {
                for (l, t) in [(0, 4), (1, 3), (1, 8), (2, 9)] {
                    let _ = s.tile(l, t);
                }
            }
        }
        // Every single-byte corruption of a valid tile and section is safe too.
        for i in 0..tile.len() {
            for v in [0u8, 0x80, 0xFF] {
                let mut c = tile.clone();
                c[i] = v;
                if let Ok(t) = TileView::parse(&c) {
                    walk(&t);
                }
            }
        }
        for i in 0..sec.len() {
            let mut c = sec.clone();
            c[i] = 0xFF;
            if let Ok(s) = RoutingSection::open(&c) {
                let _ = s.tile(1, 3);
            }
        }
    }

    #[test]
    fn bad_indices_return_none() {
        let mut bytes = sample();
        let edge0 = TILE_HEADER + 3 * NODE_SIZE;
        bytes[edge0 + 16..edge0 + 20].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        // Node 1: first edge far past the end.
        let node1 = TILE_HEADER + NODE_SIZE;
        bytes[node1 + 8..node1 + 12].copy_from_slice(&100u32.to_le_bytes());
        // Node 2: first transition past the end.
        let node2 = TILE_HEADER + 2 * NODE_SIZE;
        bytes[node2 + 17] = 2;
        bytes[node2 + 12..node2 + 16].copy_from_slice(&u32::MAX.to_le_bytes());
        let t = TileView::parse(&bytes).unwrap();
        assert!(t.edge_info(0).is_none());
        assert!(t.edge_info(1).is_some());
        assert!(t.node_edges(1).is_none());
        assert!(t.node_edges(0).is_some());
        assert_eq!(t.transitions(2).count(), 0);
    }

    #[test]
    fn invalid_records_return_none() {
        let mut bytes = sample();
        let edge0 = TILE_HEADER + 3 * NODE_SIZE;
        bytes[edge0 + 27] = 200; // class
        bytes[edge0 + EDGE_SIZE + 24] = 64; // opposing out of range
        bytes[edge0 + 2 * EDGE_SIZE + 20..edge0 + 2 * EDGE_SIZE + 24]
            .copy_from_slice(&f32::NAN.to_bits().to_le_bytes());
        let t = TileView::parse(&bytes).unwrap();
        assert!(t.edge(0).is_none() && t.edge(1).is_none() && t.edge(2).is_none());
        assert!(t.edge(3).is_some());
    }

    #[test]
    fn rejects_bad_headers() {
        let good = sample();
        let mut m = good.clone();
        m[0] = b'X';
        assert_eq!(TileView::parse(&m).unwrap_err(), TileError::BadMagic);
        let mut v = good.clone();
        v[4] = 9;
        assert_eq!(
            TileView::parse(&v).unwrap_err(),
            TileError::UnsupportedVersion(9)
        );
        let mut long = good.clone();
        long.push(0);
        assert_eq!(TileView::parse(&long).unwrap_err(), TileError::BadLayout);
        let mut huge = good.clone();
        huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(TileView::parse(&huge).unwrap_err(), TileError::TooLarge);
        assert_eq!(TileView::parse(&[]).unwrap_err(), TileError::Truncated);

        let sec = section();
        let mut unsorted = sec.clone();
        // Give entry 1 the key of entry 0: no longer strictly ascending.
        let (e0, e1) = (SECTION_HEADER, SECTION_HEADER + DIR_ENTRY);
        unsorted.copy_within(e0..e0 + 8, e1);
        assert_eq!(
            RoutingSection::open(&unsorted).err(),
            Some(TileError::BadDirectory)
        );
        let mut oob = sec.clone();
        oob[SECTION_HEADER + 16..SECTION_HEADER + 20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            RoutingSection::open(&oob).unwrap_err(),
            TileError::BadDirectory
        );
        let mut many = sec;
        many[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            RoutingSection::open(&many).unwrap_err(),
            TileError::TooLarge
        );
    }

    #[test]
    fn long_shape_round_trips_both_directions() {
        let pts: Vec<LonLat> = (0..4096)
            .map(|i| ll(-179.9 + f64::from(i) * 0.087, 89.0 - f64::from(i) * 0.04))
            .collect();
        let mut b = TileBuilder::new();
        let i = b.add_info("", "", &pts, &[], &[]);
        b.add_node(NodeRec {
            pos: ll(0.0, 0.0),
            traffic_signals: false,
        });
        b.add_edge(edge(0, RoadClass::Service), i, false);
        b.add_edge(edge(0, RoadClass::Service), i, true);
        let bytes = b.finish();
        let t = TileView::parse(&bytes).unwrap();
        let f: Vec<LonLat> = t.edge_info(0).unwrap().shape().collect();
        let mut r: Vec<LonLat> = t.edge_info(1).unwrap().shape().collect();
        r.reverse();
        assert!(f.len() == 4096 && f == r);
        assert!(
            f.iter().zip(&pts).all(|(a, b)| close(*a, *b)),
            "shape differs"
        );
    }
}
