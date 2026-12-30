// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening signed packs from the phone apps.
//!
//! Errors carry no strings: they never echo a path, an OS message or file
//! content across the FFI, and the app localizes them.

use brumie_core::geo::TileId;
use brumie_core::pack::{PackError, PublicKey};
use brumie_host::{LoadError, LoadedPack, load_pack};
use brumie_render_wgpu::TileSource;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

/// Keys trusted on top of core's `TRUSTED_KEYS`. Debug builds (feature
/// `dev-key`) add the development key, id 0; release builds add none.
#[cfg(feature = "dev-key")]
const EXTRA_KEYS: &[(u8, PublicKey)] =
    &[(0, PublicKey(*include_bytes!("../../../testdata/dev.pub")))];
#[cfg(not(feature = "dev-key"))]
const EXTRA_KEYS: &[(u8, PublicKey)] = &[];

/// An opened, fully verified pack.
#[derive(uniffi::Object)]
pub struct PackHandle {
    /// Shared with the navigator's routing threads.
    pack: Arc<LoadedPack>,
}

/// Who signed a pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Signature {
    Official,
    Development,
}

/// What the app shows about a pack. Dates are `YYYYMMDD`; `ban_date` is 0
/// when the pack has no address data.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PackInfo {
    pub pack_id: String,
    pub build_date: u32,
    pub osm_date: u32,
    pub ban_date: u32,
    pub attribution: String,
    pub signature: Signature,
}

/// Why a pack could not be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Error)]
pub enum PackOpenError {
    /// The file could not be read.
    Io,
    /// The file is not a Brumie pack, or a version this app cannot read.
    NotAPack,
    /// The pack is signed by a key this build does not trust.
    UntrustedKey,
    /// The signature or a section hash does not match: the file was modified.
    Tampered,
    /// The pack is cut short or malformed.
    Corrupt,
}

impl fmt::Display for PackOpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PackOpenError::Io => "pack file cannot be read",
            PackOpenError::NotAPack => "not a supported pack",
            PackOpenError::UntrustedKey => "pack signed by an untrusted key",
            PackOpenError::Tampered => "pack was modified",
            PackOpenError::Corrupt => "pack is corrupt",
        })
    }
}

impl std::error::Error for PackOpenError {}

impl From<LoadError> for PackOpenError {
    fn from(e: LoadError) -> Self {
        // Exhaustive on purpose: a new error variant must be mapped by hand.
        match e {
            LoadError::Io(_) => PackOpenError::Io,
            LoadError::Pack(p) => match p {
                PackError::BadMagic | PackError::UnsupportedVersion(_) => PackOpenError::NotAPack,
                PackError::UnknownKey(_) => PackOpenError::UntrustedKey,
                PackError::BadSignature | PackError::SectionHashMismatch(_) => {
                    PackOpenError::Tampered
                }
                PackError::Truncated | PackError::BadManifest | PackError::SectionOutOfBounds => {
                    PackOpenError::Corrupt
                }
            },
            LoadError::NoMapSection | LoadError::BadMapSection(_) => PackOpenError::Corrupt,
        }
    }
}

/// Opens and verifies the pack at `path`.
#[uniffi::export]
pub fn open_pack(path: String) -> Result<Arc<PackHandle>, PackOpenError> {
    let pack = load_pack(Path::new(&path), EXTRA_KEYS)?;
    Ok(Arc::new(PackHandle {
        pack: Arc::new(pack),
    }))
}

impl PackHandle {
    /// The opened pack, for the map view.
    pub(crate) fn loaded(&self) -> &LoadedPack {
        &self.pack
    }

    /// The opened pack, for threads that outlive a borrow (routing).
    pub(crate) fn shared(&self) -> Arc<LoadedPack> {
        Arc::clone(&self.pack)
    }
}

/// The pack's map tiles, for the tile worker.
impl TileSource for PackHandle {
    fn tile(&self, id: TileId) -> Option<Vec<u8>> {
        TileSource::tile(&*self.pack, id)
    }
    fn zoom_range(&self) -> (u8, u8) {
        TileSource::zoom_range(&*self.pack)
    }
}

/// The development public key, for tests only: it lets the plain
/// `cargo test --workspace` (no `dev-key` feature) open the fixture.
#[cfg(test)]
pub(crate) const TEST_DEV_KEY: (u8, PublicKey) =
    (0, PublicKey(*include_bytes!("../../../testdata/dev.pub")));

#[cfg(test)]
impl PackHandle {
    /// Opens `path` trusting [`TEST_DEV_KEY`] whatever the build features.
    pub(crate) fn open_with_test_key(path: &Path) -> Result<Arc<PackHandle>, PackOpenError> {
        Self::open_with_keys(path, &[TEST_DEV_KEY])
    }

    fn open_with_keys(
        path: &Path,
        keys: &[(u8, PublicKey)],
    ) -> Result<Arc<PackHandle>, PackOpenError> {
        let pack = load_pack(path, keys)?;
        Ok(Arc::new(PackHandle {
            pack: Arc::new(pack),
        }))
    }

    /// The fixture's map tiles alone (no Routing, Search or Atlas section),
    /// re-signed by a test key with id 7.
    pub(crate) fn tiles_only_fixture() -> Arc<PackHandle> {
        Self::resigned_fixture(&[brumie_core::pack::SectionKind::MapTiles], |_, _| {})
    }

    /// The fixture's `kinds` sections, each passed to `edit`, re-signed by a
    /// test key with id 7.
    pub(crate) fn resigned_fixture(
        kinds: &[brumie_core::pack::SectionKind],
        edit: impl Fn(brumie_core::pack::SectionKind, &mut Vec<u8>),
    ) -> Arc<PackHandle> {
        use brumie_core::pack::{Pack, PackInfo, SectionKind, write_pack};
        use ed25519_dalek::SigningKey;
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let bytes = std::fs::read(dir.join("clermont.brumiepack")).expect("fixture");
        let fixture = Pack::open(&bytes, &[TEST_DEV_KEY]).expect("fixture opens");
        let sections: Vec<(SectionKind, Vec<u8>)> = kinds
            .iter()
            .map(|&kind| {
                let mut data = fixture.section(kind).expect("section").to_vec();
                edit(kind, &mut data);
                (kind, data)
            })
            .collect();
        let sections: Vec<(SectionKind, &[u8])> =
            sections.iter().map(|(k, d)| (*k, d.as_slice())).collect();
        let key = SigningKey::from_bytes(&[7; 32]);
        let out = write_pack(
            &PackInfo {
                pack_id: "resigned".into(),
                build_date: 20261228,
                osm_date: 20261220,
                ban_date: 0,
                attribution: "© OpenStreetMap contributors".into(),
            },
            &sections,
            7,
            &key,
        );
        let tmp = std::env::temp_dir().join(format!(
            "brumie-ffi-resigned-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("pack.brumiepack");
        std::fs::write(&path, &out).unwrap();
        let public = PublicKey(key.verifying_key().to_bytes());
        let handle = Self::open_with_keys(&path, &[(7, public)]).expect("opens");
        let _ = std::fs::remove_dir_all(&tmp);
        handle
    }

    /// The development-signed fixture `testdata/clermont.brumiepack`.
    pub(crate) fn test_fixture() -> Arc<PackHandle> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/clermont.brumiepack");
        Self::open_with_test_key(&path).expect("fixture opens")
    }
}

#[uniffi::export]
impl PackHandle {
    /// Identity, dates, attribution and signer of the pack. The attribution
    /// is never empty: a blank one becomes the ODbL default.
    pub fn info(&self) -> PackInfo {
        let m = self.pack.manifest();
        PackInfo {
            pack_id: m.pack_id.clone(),
            build_date: m.build_date,
            osm_date: m.osm_date,
            ban_date: m.ban_date,
            attribution: self.pack.attribution().to_string(),
            signature: if self.pack.is_official() {
                Signature::Official
            } else {
                Signature::Development
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/clermont.brumiepack")
    }

    /// Writes `bytes` to a fresh temporary file and opens it as a pack with
    /// `open`.
    fn open_bytes_with(
        name: &str,
        bytes: &[u8],
        open: impl FnOnce(&Path) -> Result<Arc<PackHandle>, PackOpenError>,
    ) -> Result<Arc<PackHandle>, PackOpenError> {
        let dir = std::env::temp_dir().join(format!("brumie-ffi-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.brumiepack");
        std::fs::write(&path, bytes).unwrap();
        let result = open(&path);
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    /// [`open_bytes_with`] through the exported `open_pack`.
    fn open_bytes(name: &str, bytes: &[u8]) -> Result<Arc<PackHandle>, PackOpenError> {
        open_bytes_with(name, bytes, |p| open_pack(p.to_str().unwrap().to_string()))
    }

    /// [`open_bytes_with`] trusting the development key in every build.
    fn open_bytes_dev(name: &str, bytes: &[u8]) -> Result<Arc<PackHandle>, PackOpenError> {
        open_bytes_with(name, bytes, PackHandle::open_with_test_key)
    }

    fn open_fixture() -> Result<Arc<PackHandle>, PackOpenError> {
        open_pack(fixture().to_str().unwrap().to_string())
    }

    #[cfg(feature = "dev-key")]
    #[test]
    fn opens_fixture_with_dev_key() {
        let info = open_fixture().expect("opens").info();
        assert_eq!(info.pack_id, "clermont");
        assert_eq!(info.signature, Signature::Development);
        assert!(info.attribution.contains("© OpenMapTiles"));
    }

    #[cfg(not(feature = "dev-key"))]
    #[test]
    fn rejects_dev_key_without_feature() {
        assert_eq!(open_fixture().err(), Some(PackOpenError::UntrustedKey));
    }

    #[test]
    fn rejects_missing_file() {
        let r = open_pack("/nonexistent/none.brumiepack".to_string());
        assert_eq!(r.err(), Some(PackOpenError::Io));
    }

    #[test]
    fn rejects_garbage() {
        let r = open_bytes("garbage", &[0u8; 1024]);
        assert_eq!(r.err(), Some(PackOpenError::NotAPack));
    }

    #[test]
    fn info_of_the_dev_fixture() {
        let info = PackHandle::test_fixture().info();
        assert_eq!(info.pack_id, "clermont");
        assert_eq!(info.signature, Signature::Development);
        assert!(info.attribution.contains("© OpenMapTiles"));
    }

    // Core looks up the signing key before checking bounds, so without the
    // development key a truncated fixture is only ever `UntrustedKey`.
    #[test]
    fn rejects_truncated() {
        let bytes = std::fs::read(fixture()).unwrap();
        let r = open_bytes_dev("truncated", &bytes[..bytes.len() / 2]);
        let e = r.err().expect("must fail");
        assert!(
            matches!(e, PackOpenError::Corrupt | PackOpenError::Tampered),
            "{e:?}"
        );
    }

    #[test]
    fn rejects_tampered() {
        let mut bytes = std::fs::read(fixture()).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xff;
        let r = open_bytes_dev("tampered", &bytes);
        assert_eq!(r.err(), Some(PackOpenError::Tampered));
    }
}
