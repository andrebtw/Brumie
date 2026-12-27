// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

use brumie_core::pack::{Pack, PublicKey, SectionKind};
use ed25519_dalek::SigningKey;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let key = PublicKey(SigningKey::from_bytes(&[7; 32]).verifying_key().to_bytes());
    let Ok(p) = Pack::open(data, &[(0, key)]) else { return };
    let _ = p.verify_sections();
    for k in [
        SectionKind::MapTiles,
        SectionKind::Routing,
        SectionKind::Search,
        SectionKind::Atlas,
    ] {
        let _ = p.section(k);
    }
});
