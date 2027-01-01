// SPDX-License-Identifier: GPL-3.0-or-later
//! Map labels: candidates extracted from decoded tiles, laid out as glyph
//! runs and placed per frame.
//!
//! Labels use the local `name` tag only. Nothing here prints a position.

use crate::geo::WorldPoint;
use alloc::string::String;
use alloc::sync::Arc;
use core::fmt;

mod extract;
mod grid;
mod layout;
mod place;
pub use extract::{extract, poi_class};
pub use layout::{Shaped, Sprite, layout_line, layout_point, layout_tag, shape, tag_box};
pub use place::{Keepout, LabelHit, PlaceInput, Placer, PriceTags};

pub const MAX_LABEL_CHARS: usize = 64;
pub const MAX_LINE_POINTS: usize = 256;
pub const MAX_TILE_CANDIDATES: usize = 512;
pub const MAX_FRAME_CANDIDATES: usize = 2048;
pub const MAX_PLACED_LABELS: usize = 384;
pub const MAX_PLACED_SPRITES: usize = 8192;
pub const MAX_COLLISION_BOXES: usize = 4096;
/// Screen boxes labels keep clear of (puck, pin, UI over the map).
pub const MAX_MARKERS: usize = 16;
pub const MAX_ROUTE_SEGMENTS: usize = 2048;
pub const MAX_PRICE_TAGS: usize = 4096;
pub const MAX_PRICE_CHARS: usize = 24;

/// Line label anchor spacing as a fraction of the tile extent (`extent / 8`).
pub const LINE_ANCHOR_DIVISOR: u32 = 8;
pub const LABEL_REPEAT_PX: f32 = 280.0;
pub const LABEL_MATCH_PX: f32 = 48.0;
/// Each side of a label box: two labels stay at least twice this apart.
pub const LABEL_PADDING_PX: f32 = 4.0;
/// Beyond the route casing's half width.
pub const ROUTE_CLEARANCE_PX: f32 = 3.0;
pub const MAX_GLYPH_TURN_DEG: f32 = 25.0;
pub const UPRIGHT_HYSTERESIS_DEG: f32 = 10.0;
pub const LABEL_SCALE_MIN: f32 = 0.7;
pub const LABEL_SCALE_MAX: f32 = 1.15;
pub const FADE_MS: u32 = 150;
pub const HALO_PX: f32 = 1.6;
pub const HOUSENUMBER_BROWSE_MIN_ZOOM: f32 = 17.0;
pub const HOUSENUMBER_DRIVE_MIN_ZOOM: f32 = 15.0;
pub const HOUSENUMBER_DEST_RADIUS_M: f32 = 200.0;
/// POIs show by importance as the zoom grows: at zoom `z`, those whose
/// rank (OpenMapTiles' rank within a small grid cell, 1 the best) is at
/// most this: 1 up to z14 (one per cell), 2 at z15, 8 at z16, 22 at z17,
/// 64 at z18, then all.
pub fn poi_max_rank(zoom: f32) -> u16 {
    let n = libm::exp2f(1.5 * (zoom - 14.0)).max(1.0);
    if n >= f32::from(u16::MAX) || !n.is_finite() {
        u16::MAX
    } else {
        n as u16
    }
}

/// Browsing shows parkings without a name from this zoom on.
pub const UNNAMED_PARKING_BROWSE_MIN_ZOOM: f32 = 17.0;

/// How much the screen shows: driving shows the everyday subset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Driving,
    Browsing,
}

/// `Other` is shown in browsing mode only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PoiClass {
    Pharmacy,
    Grocery,
    Bakery,
    Restaurant,
    Fuel,
    Parking,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LabelKind {
    Street,
    RoadRef,
    City,
    Town,
    Village,
    Neighbourhood,
    Poi(PoiClass),
    HouseNumber,
}

#[derive(Clone, PartialEq)]
pub enum Geom {
    Point(WorldPoint),
    /// `anchor_m`: distance of the anchor along `points`, in world units times
    /// 2^z of the tile (so one tile edge is 1.0). `z`: zoom of the tile the
    /// candidate came from (`anchor_m * tile_size(z)` is the world distance).
    Line {
        points: Arc<[WorldPoint]>,
        anchor_m: f32,
        z: u8,
    },
}

impl fmt::Debug for Geom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<hidden>")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LabelCandidate {
    pub kind: LabelKind,
    /// 0 is the most important class group.
    pub priority: u8,
    /// Cleaned; empty only for unnamed fuel and parking (icon only).
    pub text: String,
    pub geom: Geom,
    pub rank: u16,
    pub feature_id: Option<u64>,
    /// FNV-1a 64 of (kind, text): identity across tiles and frames.
    pub key: u64,
}

impl LabelCandidate {
    /// The anchor's world point. `None` for a line too short or an anchor
    /// that is not finite (such a candidate is never placed).
    pub fn anchor(&self) -> Option<WorldPoint> {
        place::anchor_world(&self.geom).map(|(p, _)| p)
    }
}
