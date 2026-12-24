// SPDX-License-Identifier: GPL-3.0-or-later
//! Graph access over a routing section.
//!
//! [`Graph`] reads tiles through a [`RoutingSource`] and keeps at most
//! [`ROUTING_TILE_CACHE`] parsed tile views (least recently used goes first).
//! Tiles that are absent or fail validation are treated as missing, so every
//! accessor returns `None` instead of panicking.
use alloc::vec::Vec;

use super::tile::{EdgeInfo, EdgeRec, GraphId, MAX_NODE_EDGES, NodeRec, RoutingSection, TileView};

/// Number of parsed tile views a [`Graph`] keeps.
pub const ROUTING_TILE_CACHE: usize = 64;

/// Provides routing tile bytes by `(level, tile)`. Several packs can be layered
/// later by another implementation.
pub trait RoutingSource {
    fn tile(&self, level: u8, tile: u32) -> Option<&[u8]>;
}

impl RoutingSource for RoutingSection<'_> {
    fn tile(&self, level: u8, tile: u32) -> Option<&[u8]> {
        RoutingSection::tile(self, level, tile)
    }
}

struct CacheEntry<'s> {
    level: u8,
    tile: u32,
    view: TileView<'s>,
    used: u64,
}

/// Read access to the routing graph through a fixed-size tile cache.
pub struct Graph<'s> {
    src: &'s dyn RoutingSource,
    cache: Vec<CacheEntry<'s>>,
    tick: u64,
}

impl<'s> Graph<'s> {
    pub fn new(src: &'s dyn RoutingSource) -> Self {
        Graph {
            src,
            cache: Vec::with_capacity(ROUTING_TILE_CACHE),
            tick: 0,
        }
    }

    /// Number of tile views currently cached (never above [`ROUTING_TILE_CACHE`]).
    pub fn cached_tiles(&self) -> usize {
        self.cache.len()
    }

    pub(crate) fn view(&mut self, level: u8, tile: u32) -> Option<TileView<'s>> {
        if level > 2 {
            return None;
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(e) = self
            .cache
            .iter_mut()
            .find(|e| e.level == level && e.tile == tile)
        {
            e.used = tick;
            return Some(e.view);
        }
        let src: &'s dyn RoutingSource = self.src;
        let view = TileView::parse(src.tile(level, tile)?).ok()?;
        let entry = CacheEntry {
            level,
            tile,
            view,
            used: tick,
        };
        if self.cache.len() < ROUTING_TILE_CACHE {
            self.cache.push(entry);
        } else if let Some(slot) = self.cache.iter_mut().min_by_key(|e| e.used) {
            *slot = entry;
        }
        Some(view)
    }

    pub fn node(&mut self, id: GraphId) -> Option<NodeRec> {
        self.view(id.level, id.tile)?.node(id.index)
    }

    /// First outgoing edge (same level and tile as the node) and the count.
    pub fn edges_of(&mut self, node: GraphId) -> Option<(GraphId, u32)> {
        let r = self.view(node.level, node.tile)?.node_edges(node.index)?;
        Some((
            GraphId {
                index: r.start,
                ..node
            },
            r.end - r.start,
        ))
    }

    pub fn edge(&mut self, id: GraphId) -> Option<EdgeRec> {
        self.view(id.level, id.tile)?.edge(id.index)
    }

    pub fn edge_info(&mut self, id: GraphId) -> Option<EdgeInfo<'s>> {
        self.view(id.level, id.tile)?.edge_info(id.index)
    }

    /// The node's copies on other levels (at most 2).
    pub fn transitions(&mut self, node: GraphId) -> Vec<GraphId> {
        match self.view(node.level, node.tile) {
            Some(v) => v.transitions(node.index).collect(),
            None => Vec::new(),
        }
    }

    /// All outgoing edges of a node across its level copies, in ascending level
    /// order: the list that `opposing` and restriction bits index into.
    /// Capped at 64 entries.
    pub fn outgoing(&mut self, node: GraphId) -> Vec<GraphId> {
        let mut copies = Vec::with_capacity(3);
        copies.push(node);
        for t in self.transitions(node) {
            if copies.iter().all(|c: &GraphId| c.level != t.level) {
                copies.push(t);
            }
        }
        copies.sort_by_key(|c| c.level);
        let mut out = Vec::new();
        for c in copies {
            let Some((first, n)) = self.edges_of(c) else {
                continue;
            };
            for k in 0..n {
                if out.len() >= MAX_NODE_EDGES {
                    return out;
                }
                out.push(GraphId {
                    index: first.index + k,
                    ..first
                });
            }
        }
        out
    }
}

#[cfg(all(test, feature = "test-util"))]
mod tests {
    use super::*;
    use crate::geo::LonLat;
    use crate::routing::testgraph::TestGraph;
    use crate::routing::{NodeRec, RoutingSection, TileBuilder, tile_for};
    use alloc::vec::Vec;

    struct Synthetic {
        tile: Vec<u8>,
    }

    impl RoutingSource for Synthetic {
        fn tile(&self, level: u8, tile: u32) -> Option<&[u8]> {
            (level == 2 && tile < 200).then_some(&self.tile[..])
        }
    }

    fn one_node_tile() -> Vec<u8> {
        let mut b = TileBuilder::new();
        b.add_node(NodeRec {
            pos: LonLat { lon: 1.0, lat: 1.0 },
            traffic_signals: false,
        });
        b.finish()
    }

    fn id(level: u8, tile: u32, index: u32) -> GraphId {
        GraphId { level, tile, index }
    }

    #[test]
    fn cache_is_bounded() {
        let src = Synthetic {
            tile: one_node_tile(),
        };
        let mut g = Graph::new(&src);
        for t in 0..200 {
            assert!(g.node(id(2, t, 0)).is_some());
        }
        assert_eq!(g.cached_tiles(), ROUTING_TILE_CACHE);
        assert_eq!(ROUTING_TILE_CACHE, 64);
        // The most recent tile is still cached, an old one is not an error.
        assert!(g.node(id(2, 199, 0)).is_some());
        assert!(g.node(id(2, 0, 0)).is_some());
        assert_eq!(g.cached_tiles(), ROUTING_TILE_CACHE);
    }

    #[test]
    fn corrupt_tile_is_missing() {
        let src = Synthetic {
            tile: alloc::vec![1, 2, 3],
        };
        let mut g = Graph::new(&src);
        assert!(g.node(id(2, 5, 0)).is_none());
        assert!(g.edges_of(id(2, 5, 0)).is_none());
        assert!(g.transitions(id(2, 5, 0)).is_empty());
        assert_eq!(g.cached_tiles(), 0);
    }

    #[test]
    fn out_of_range_ids_are_none() {
        let src = Synthetic {
            tile: one_node_tile(),
        };
        let mut g = Graph::new(&src);
        assert!(g.node(id(2, 5, 9)).is_none());
        assert!(g.node(id(3, 5, 0)).is_none());
        assert!(g.edge(id(2, 5, 0)).is_none());
        assert!(g.edge_info(id(2, 5, 0)).is_none());
    }

    struct Hide<'a> {
        inner: RoutingSection<'a>,
        level: u8,
        tile: u32,
    }

    impl RoutingSource for Hide<'_> {
        fn tile(&self, level: u8, tile: u32) -> Option<&[u8]> {
            if (level, tile) == (self.level, self.tile) {
                None
            } else {
                self.inner.tile(level, tile)
            }
        }
    }

    #[test]
    fn missing_tile_is_skipped() {
        let mut t = TestGraph::new();
        let a = t.node(0.2, 0.1);
        let b = t.node(0.3, 0.1);
        t.way(a, b);
        let bytes = t.build();
        let sec = RoutingSection::open(&bytes).unwrap();
        let ta = tile_for(2, LonLat { lon: 0.2, lat: 0.1 });
        let tb = tile_for(2, LonLat { lon: 0.3, lat: 0.1 });
        assert_ne!(ta, tb);
        let src = Hide {
            inner: sec,
            level: 2,
            tile: tb,
        };
        let mut g = Graph::new(&src);
        let (first, n) = g.edges_of(id(2, ta, 0)).unwrap();
        assert_eq!(n, 1);
        let rec = g.edge(first).unwrap();
        assert_eq!(rec.end.tile, tb);
        assert!(g.node(rec.end).is_none());
        assert!(g.edges_of(rec.end).is_none());
        // The whole section still works when nothing is hidden.
        let mut full = Graph::new(&sec);
        assert!(full.node(rec.end).is_some());
        let info = full.edge_info(first).unwrap();
        assert_eq!(info.shape().count(), 2);
    }
}
