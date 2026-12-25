// SPDX-License-Identifier: GPL-3.0-or-later
//! Brumie core exposed to Kotlin (later Swift) through UniFFI.

uniffi::setup_scaffolding!();

mod gpu_errors;
mod map;
mod pack;
mod stats;
#[cfg(target_os = "android")]
mod windows;

pub use gpu_errors::{GpuErrorKind, GpuErrors, install};
pub use map::{MAX_NEW_TILES_PER_FRAME, MapError, MapView};
pub use pack::{PackHandle, PackInfo, PackOpenError, Signature, open_pack};
pub use stats::{FrameStats, STATS_GAP_RESET_MS, STATS_WINDOW};
