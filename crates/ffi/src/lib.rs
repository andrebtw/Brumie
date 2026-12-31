// SPDX-License-Identifier: GPL-3.0-or-later
//! Brumie core exposed to Kotlin (later Swift) through UniFFI.

uniffi::setup_scaffolding!();

mod browse;
mod gpu_errors;
mod map;
mod nav;
mod pack;
mod plan;
mod search;
#[cfg(feature = "sim-drive")]
mod sim;
mod stats;
#[cfg(target_os = "android")]
mod windows;

pub use browse::{MapHit, MapPin};
pub use gpu_errors::{GpuErrorKind, GpuErrors, install};
pub use map::{MapError, MapView};
pub use nav::{
    GeoPoint, GpsFix, LaneInfo, NavError, Navigator, PlannedRoute, SimGps, SimInfo, TripSnapshot,
    TripStatus, TurnInfo, TurnKind,
};
pub use pack::{PackHandle, PackInfo, PackOpenError, Signature, open_pack};
pub use plan::{PlanState, RouteCardInfo, RouteKind, RoutePlan, TripOptions};
pub use search::{HitKind, MapLabel, PlaceIcon, SearchAnswer, SearchHit};
pub use stats::{FrameStats, STATS_GAP_RESET_MS, STATS_WINDOW};
