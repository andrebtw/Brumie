// SPDX-License-Identifier: GPL-3.0-or-later
//! Brumie portable core: map data, routing, search, hazards and navigation logic.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod atlas;
pub mod geo;
pub mod keys;
pub mod labels;
pub mod mvt;
pub mod nav;
pub mod pack;
pub mod pmtiles;
pub mod routing;
pub mod search;
pub mod style;
pub mod view;
