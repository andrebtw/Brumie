// SPDX-License-Identifier: GPL-3.0-or-later
//! Brumie core exposed to Kotlin (later Swift) through UniFFI.

uniffi::setup_scaffolding!();

mod map;
mod pack;
#[cfg(target_os = "android")]
mod windows;

pub use map::{MAX_NEW_TILES_PER_FRAME, MapError, MapView};
pub use pack::{PackHandle, PackInfo, PackOpenError, Signature, open_pack};
