// SPDX-License-Identifier: GPL-3.0-or-later
//! Terse graph construction for tests (feature `test-util`).
//!
//! ```ignore
//! let mut t = TestGraph::new();
//! let a = t.node(2.1, 48.1);
//! let b = t.node(2.102, 48.1);
//! t.way(a, b);
//! let bytes = t.build();
//! let section = RoutingSection::open(&bytes).unwrap();
//! ```
use alloc::vec::Vec;

use super::graph_builder::{BuildEdge, BuildNode, BuildRestriction, GraphBuilder};
use super::tile::RoadClass;
use crate::geo::LonLat;

/// Moves `p` by metres east and north (small distances only).
pub fn offset(p: LonLat, east_m: f64, north_m: f64) -> LonLat {
    const M_PER_DEG: f64 = 111_194.93;
    LonLat {
        lon: p.lon + east_m / (M_PER_DEG * libm::cos(p.lat.to_radians())),
        lat: p.lat + north_m / M_PER_DEG,
    }
}

/// A [`GraphBuilder`] with test defaults: residential, two-way, 30 km/h, no
/// name, straight.
#[derive(Default)]
pub struct TestGraph {
    b: GraphBuilder,
}

impl TestGraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a node and returns its index.
    pub fn node(&mut self, lon: f64, lat: f64) -> usize {
        self.node_at(LonLat { lon, lat })
    }

    pub fn node_at(&mut self, pos: LonLat) -> usize {
        self.b.nodes.push(BuildNode {
            pos,
            traffic_signals: false,
        });
        self.b.nodes.len() - 1
    }

    /// Adds a residential two-way edge and returns its index.
    pub fn way(&mut self, a: usize, b: usize) -> usize {
        self.way_class(a, b, RoadClass::Residential)
    }

    pub fn way_class(&mut self, a: usize, b: usize, class: RoadClass) -> usize {
        self.b.edges.push(BuildEdge::new(a, b, class));
        self.b.edges.len() - 1
    }

    /// Mutable access to an edge, to change the defaults.
    pub fn edge_mut(&mut self, edge: usize) -> &mut BuildEdge {
        &mut self.b.edges[edge]
    }

    /// Adds a turn restriction (see [`BuildRestriction`]).
    pub fn restrict(&mut self, from_edge: usize, via_node: usize, to_edge: usize, only: bool) {
        self.b.restrictions.push(BuildRestriction {
            from_edge,
            via_node,
            to_edge,
            only,
        });
    }

    pub fn try_build(self) -> Result<Vec<u8>, alloc::string::String> {
        self.b.build()
    }

    /// The `Routing` section bytes; panics if the graph breaks a limit.
    pub fn build(self) -> Vec<u8> {
        self.b.build().expect("test graph within limits")
    }
}
