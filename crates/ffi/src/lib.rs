// SPDX-License-Identifier: GPL-3.0-or-later
//! Brumie core exposed to Kotlin (later Swift) through UniFFI.

uniffi::setup_scaffolding!();

mod pack;

pub use pack::{PackHandle, PackInfo, PackOpenError, Signature, open_pack};
