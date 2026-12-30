// SPDX-License-Identifier: GPL-3.0-or-later
//! Routing graph: tile format, reader and (with the `write` feature) writer.
//!
//! # Graph model
//!
//! The graph is split into three levels (0 highway, 1 arterial, 2 local), each
//! cut into a regular lon/lat grid (see [`LEVEL_TILE_DEG`]). A road node that
//! belongs to several levels exists once per level ("level copies"), linked by
//! at most two transition records per node.
//!
//! # Conventions later tasks rely on
//!
//! * **Outgoing edge index of a node.** For a node, take every level copy,
//!   in ascending level order, and concatenate their outgoing edges in tile
//!   order. The position in that list is the node's outgoing edge index. At
//!   most 64 edges exist per node across all copies.
//! * **Restrictions.** Bit `i` of [`EdgeRec::restrictions`] forbids taking the
//!   `i`-th outgoing edge of the edge's *end* node (counted as above), so a
//!   restriction can lead onto another level.
//! * **Opposing edge.** [`EdgeRec::opposing`] is the index of the opposing edge
//!   among the end node's outgoing edges (same counting; `None` for oneways).
//!
//! The reader never trusts the bytes: every count is limited and every index is
//! bounds-checked, so a malformed tile yields an error or `None`, never a panic.

mod costing;
#[cfg(feature = "write")]
mod graph_builder;
mod maneuver;
mod route;
mod search;
mod snap;
mod source;
#[cfg(feature = "test-util")]
pub mod testgraph;
mod tile;
#[cfg(feature = "write")]
mod write;

pub use costing::{
    Costing, RouteOptions, RouteType, Turn, classify_turn, fuel_l, fuel_penalty_l, time_penalty_s,
    travel_time_s,
};
#[cfg(feature = "write")]
pub use graph_builder::{BuildEdge, BuildNode, BuildRestriction, GraphBuilder, Oneway};
pub use maneuver::{Lane, Maneuver, ManeuverKind};
pub use route::{
    Route, RouteCard, RouteRequest, SAME_ROUTE_SHARE, SpeedLimitSpan, add_choice, reroute, route,
    route_choices, route_choices_with, route_from_edge,
};
pub(crate) use search::first_bearing;
pub use search::{MAX_LABELS, Path, RouteError, SearchScratch, find_path};
pub use snap::{
    DEST_WINDOW_M, Nearby, PathLocation, SNAP_RADIUS_M, SnapResult, nearby, snap, snap_origin,
};
pub use source::{Graph, ROUTING_TILE_CACHE, RoutingSource};
pub use tile::*;
#[cfg(feature = "write")]
pub use write::{TileBuilder, write_section};
