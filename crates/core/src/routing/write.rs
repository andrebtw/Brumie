// SPDX-License-Identifier: GPL-3.0-or-later
//! Writer for routing tiles and sections. Offline tooling only: it panics on
//! input that breaks the format limits (the reader never panics).
use alloc::vec::Vec;

use super::tile::*;
use crate::geo::LonLat;

fn e7(deg: f64) -> i32 {
    let v = libm::round(deg * 1e7);
    assert!(v.abs() <= LON_LIMIT_E7 as f64, "coordinate out of range");
    v as i32
}

fn put_varint(out: &mut Vec<u8>, v: i64) {
    let mut z = ((v << 1) ^ (v >> 63)) as u64;
    loop {
        let b = (z & 0x7F) as u8;
        z >>= 7;
        if z == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

struct Node {
    rec: NodeRec,
    first_edge: u32,
    first_transition: u32,
    edges: u8,
    transitions: u8,
}

struct Edge {
    rec: EdgeRec,
    info: u32,
    reversed: bool,
}

/// Builds one tile. Add a node, then its edges and transitions, then the next
/// node: edges and transitions belong to the most recently added node.
#[derive(Default)]
pub struct TileBuilder {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    transitions: Vec<GraphId>,
    info: Vec<u8>,
}

impl TileBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a node and returns its index.
    pub fn add_node(&mut self, rec: NodeRec) -> u32 {
        e7(rec.pos.lon);
        e7(rec.pos.lat);
        assert!(self.nodes.len() < MAX_RECORDS, "too many nodes");
        self.nodes.push(Node {
            rec,
            first_edge: self.edges.len() as u32,
            first_transition: self.transitions.len() as u32,
            edges: 0,
            transitions: 0,
        });
        (self.nodes.len() - 1) as u32
    }

    /// Stores an info entry and returns its offset for [`Self::add_edge`].
    /// The shape and `lanes_fwd` are for the forward direction; `lanes_bwd`
    /// belongs to the edge marked `reversed`.
    pub fn add_info(
        &mut self,
        name: &str,
        road_ref: &str,
        shape: &[LonLat],
        lanes_fwd: &[u16],
        lanes_bwd: &[u16],
    ) -> u32 {
        assert!(
            name.len() <= MAX_TEXT && road_ref.len() <= MAX_TEXT,
            "text too long"
        );
        assert!(
            shape.len() <= MAX_SHAPE
                && lanes_fwd.len() <= MAX_LANES
                && lanes_bwd.len() <= MAX_LANES,
            "too many points or lanes"
        );
        let off = self.info.len();
        self.info.push(name.len() as u8);
        self.info.extend_from_slice(name.as_bytes());
        self.info.push(road_ref.len() as u8);
        self.info.extend_from_slice(road_ref.as_bytes());
        for lanes in [lanes_fwd, lanes_bwd] {
            self.info.push(lanes.len() as u8);
            for l in lanes {
                self.info.extend_from_slice(&l.to_le_bytes());
            }
        }
        self.info
            .extend_from_slice(&(shape.len() as u16).to_le_bytes());
        let (mut plon, mut plat) = (0i64, 0i64);
        for p in shape {
            let (lon, lat) = (i64::from(e7(p.lon)), i64::from(e7(p.lat)));
            put_varint(&mut self.info, lon - plon);
            put_varint(&mut self.info, lat - plat);
            (plon, plat) = (lon, lat);
        }
        assert!(self.info.len() < u32::MAX as usize, "info blob too large");
        off as u32
    }

    /// Adds an edge to the last node. `info` comes from [`Self::add_info`];
    /// `reversed` marks an edge that runs against the stored shape.
    pub fn add_edge(&mut self, rec: EdgeRec, info: u32, reversed: bool) -> u32 {
        assert!(
            rec.opposing.is_none_or(|o| usize::from(o) < MAX_NODE_EDGES),
            "bad opposing"
        );
        assert!(self.edges.len() < MAX_RECORDS, "too many edges");
        let node = self.nodes.last_mut().expect("add_node first");
        assert!(
            usize::from(node.edges) < MAX_NODE_EDGES,
            "too many edges on a node"
        );
        node.edges += 1;
        self.edges.push(Edge {
            rec,
            info,
            reversed,
        });
        (self.edges.len() - 1) as u32
    }

    /// Adds a transition (copy on another level) to the last node.
    pub fn add_transition(&mut self, to: GraphId) {
        let node = self.nodes.last_mut().expect("add_node first");
        assert!(
            usize::from(node.transitions) < MAX_NODE_TRANSITIONS,
            "too many transitions"
        );
        node.transitions += 1;
        self.transitions.push(to);
    }

    /// Size the finished tile will have, in bytes.
    pub(crate) fn encoded_len(&self) -> usize {
        TILE_HEADER
            + self.nodes.len() * NODE_SIZE
            + self.edges.len() * EDGE_SIZE
            + self.transitions.len() * TRANSITION_SIZE
            + self.info.len()
    }

    pub fn finish(self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(TILE_MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.edges.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.transitions.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.info.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0; 8]);
        for n in &self.nodes {
            out.extend_from_slice(&e7(n.rec.pos.lon).to_le_bytes());
            out.extend_from_slice(&e7(n.rec.pos.lat).to_le_bytes());
            out.extend_from_slice(&n.first_edge.to_le_bytes());
            out.extend_from_slice(&n.first_transition.to_le_bytes());
            out.extend_from_slice(&[n.edges, n.transitions, u8::from(n.rec.traffic_signals), 0]);
        }
        for e in &self.edges {
            let r = &e.rec;
            out.extend_from_slice(&r.end.to_u64().to_le_bytes());
            out.extend_from_slice(&r.restrictions.to_le_bytes());
            out.extend_from_slice(&e.info.to_le_bytes());
            out.extend_from_slice(&r.length_m.to_bits().to_le_bytes());
            let flags = (u8::from(r.link) * FLAG_LINK)
                | (u8::from(r.toll) * FLAG_TOLL)
                | (u8::from(r.roundabout) * FLAG_ROUNDABOUT)
                | (u8::from(e.reversed) * FLAG_REVERSED);
            out.extend_from_slice(&[
                r.opposing.unwrap_or(NO_OPPOSING),
                r.speed_kmh,
                r.speed_limit_kmh,
                r.class as u8,
                flags,
                0,
                0,
                0,
            ]);
        }
        for t in &self.transitions {
            out.extend_from_slice(&t.to_u64().to_le_bytes());
        }
        out.extend_from_slice(&self.info);
        assert!(out.len() <= MAX_TILE_BYTES, "tile too large");
        out
    }
}

/// Builds a section from `(level, tile, tile bytes)`; the input order does not
/// matter. Panics on duplicate keys or limit violations.
pub fn write_section(tiles: &[(u8, u32, Vec<u8>)]) -> Vec<u8> {
    assert!(tiles.len() <= MAX_TILES, "too many tiles");
    let mut order: Vec<usize> = (0..tiles.len()).collect();
    order.sort_by_key(|&i| (tiles[i].0, tiles[i].1));
    assert!(
        order
            .windows(2)
            .all(|w| (tiles[w[0]].0, tiles[w[0]].1) != (tiles[w[1]].0, tiles[w[1]].1)),
        "duplicate tile"
    );
    let mut out = Vec::new();
    out.extend_from_slice(SECTION_MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&(tiles.len() as u32).to_le_bytes());
    let mut offset = (SECTION_HEADER + tiles.len() * DIR_ENTRY) as u64;
    for &i in &order {
        let (level, tile, bytes) = &tiles[i];
        assert!(bytes.len() <= MAX_TILE_BYTES, "tile too large");
        out.extend_from_slice(&[*level, 0, 0, 0]);
        out.extend_from_slice(&tile.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        offset += bytes.len() as u64;
    }
    for &i in &order {
        out.extend_from_slice(&tiles[i].2);
    }
    out
}
