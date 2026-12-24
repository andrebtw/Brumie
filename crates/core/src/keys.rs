// SPDX-License-Identifier: GPL-3.0-or-later
//! Trusted pack signing keys.

pub use crate::pack::PublicKey;

/// Production signing keys the app trusts, as `(key id, public key)`.
///
/// Key id 0 is reserved for development keys and must never be listed here.
pub const TRUSTED_KEYS: &[(u8, PublicKey)] = &[];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_keys_has_no_dev_key() {
        assert!(TRUSTED_KEYS.iter().all(|(id, _)| *id != 0));
    }
}
