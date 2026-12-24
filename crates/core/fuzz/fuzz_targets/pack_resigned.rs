// SPDX-License-Identifier: GPL-3.0-or-later
//! Fuzzes the pack manifest parser and section bounds past the signature.
//!
//! Input: `[manifest length: u16 LE][manifest][rest]`. The target builds a
//! valid header around the manifest, signs it with a fixed test key, and
//! appends `rest` as section data, so every input reaches `parse_manifest`.
#![no_main]

use brumie_core::pack::{Pack, PublicKey, SectionKind};
use ed25519_dalek::{Signer, SigningKey};
use libfuzzer_sys::fuzz_target;

/// Mirrors the reader's 64 KiB manifest cap; longer manifests never get past
/// the length check, which the `pack` target already covers.
const MAX_MANIFEST: usize = 64 * 1024;

fuzz_target!(|data: &[u8]| {
    let Some((len, rest)) = data.split_first_chunk::<2>() else {
        return;
    };
    let m = usize::from(u16::from_le_bytes(*len))
        .min(rest.len())
        .min(MAX_MANIFEST);
    let (manifest, body) = rest.split_at(m);

    let key = SigningKey::from_bytes(&[7; 32]);
    let mut file = Vec::with_capacity(16 + m + 64 + body.len());
    file.extend_from_slice(b"BRUMPACK");
    file.extend_from_slice(&1u16.to_le_bytes()); // version
    file.push(0); // key id
    file.push(0); // reserved
    file.extend_from_slice(&(m as u32).to_le_bytes());
    file.extend_from_slice(manifest);
    let sig = key.sign(&file);
    file.extend_from_slice(&sig.to_bytes());
    file.extend_from_slice(body);

    let trusted = [(0, PublicKey(key.verifying_key().to_bytes()))];
    let p = match Pack::open(&file, &trusted) {
        Ok(p) => p,
        Err(e) => {
            // The signature is always valid, so only manifest and bounds
            // errors can come back.
            assert!(
                matches!(
                    e,
                    brumie_core::pack::PackError::BadManifest
                        | brumie_core::pack::PackError::SectionOutOfBounds
                ),
                "{e:?}"
            );
            return;
        }
    };
    let _ = p.verify_sections();
    let _ = p.manifest();
    for k in [
        SectionKind::MapTiles,
        SectionKind::Routing,
        SectionKind::Search,
    ] {
        let _ = p.section(k);
    }
});
