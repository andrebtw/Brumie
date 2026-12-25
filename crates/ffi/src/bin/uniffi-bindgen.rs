// SPDX-License-Identifier: GPL-3.0-or-later
//! Host-side UniFFI binding generator, run by the Android Gradle build.

fn main() {
    uniffi::uniffi_bindgen_main()
}
