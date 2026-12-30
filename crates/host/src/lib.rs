// SPDX-License-Identifier: GPL-3.0-or-later
//! Opens a signed pack from disk and serves its map tiles. Shared by the
//! desktop viewer and the Android FFI crate.

use brumie_core::atlas::GlyphAtlas;
use brumie_core::geo::{TileId, WorldPoint, project};
use brumie_core::keys::TRUSTED_KEYS;
use brumie_core::pack::{Manifest, Pack, PackError, PublicKey, SectionKind};
use brumie_core::pmtiles::PmTiles;
use brumie_core::routing::RoutingSection;
use brumie_core::search::SearchIndex;
use brumie_render_wgpu::TileSource;
use memmap2::Mmap;
use std::fmt;
use std::fs::File;
use std::ops::Range;
use std::path::Path;

mod drive;
mod nav;
mod plan;
mod routing;
#[cfg(feature = "sim")]
pub mod sim;

pub use drive::{DriveView, ROUTE_CASING_PX, ROUTE_WIDTH_PX, TRAIL_WIDTH_PX, clip_runs};
pub use nav::{NavDriver, RerouteTiming};
pub use plan::PlanView;
/// Test only (feature `test-gate`): holds a routing thread before its next job.
#[cfg(feature = "test-gate")]
pub use routing::Gate;
pub use routing::{
    BACKGROUND_MAX_LABELS, Job, JobResult, RoutingWorkers, SCRATCH_KEEP_LABELS, WorkerOptions,
};

/// A pack whose signature and section hashes have all been verified.
/// Owns the memory map; the PMTiles view is re-opened from it per call.
pub struct LoadedPack {
    mmap: Mmap,
    tiles: Range<usize>,
    routing: Option<Range<usize>>,
    search: Option<Range<usize>>,
    atlas: Option<Range<usize>>,
    manifest: Manifest,
    official: bool,
    center: WorldPoint,
    center_zoom: u8,
    zoom_range: (u8, u8),
    key_id: u8,
}

/// Attribution shown when a pack's manifest leaves it blank: the ODbL credit
/// must be on every map screen (CLAUDE.md rule 6).
pub const FALLBACK_ATTRIBUTION: &str = "© OpenStreetMap contributors, © OpenMapTiles";

/// The manifest's attribution, or [`FALLBACK_ATTRIBUTION`] when it is blank.
pub fn attribution_text(manifest: &Manifest) -> &str {
    if manifest.attribution.trim().is_empty() {
        FALLBACK_ATTRIBUTION
    } else {
        &manifest.attribution
    }
}

/// Why a pack could not be loaded. `Io` carries the OS error only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// The file could not be opened or mapped. The message is the OS error
    /// with a short prefix; it never includes the path.
    Io(String),
    Pack(PackError),
    NoMapSection,
    BadMapSection(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io(e) => f.write_str(e),
            LoadError::Pack(e) => write!(f, "{e}"),
            LoadError::NoMapSection => f.write_str("pack has no map section"),
            LoadError::BadMapSection(e) => write!(f, "map section is invalid: {e}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<PackError> for LoadError {
    fn from(e: PackError) -> Self {
        LoadError::Pack(e)
    }
}

impl LoadedPack {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// True only when the verifying key is one of core's `TRUSTED_KEYS`.
    pub fn is_official(&self) -> bool {
        self.official
    }

    /// The attribution to show on the map: the manifest's, or
    /// [`FALLBACK_ATTRIBUTION`] when it is blank. Never empty.
    pub fn attribution(&self) -> &str {
        attribution_text(&self.manifest)
    }

    /// Start position from the PMTiles header: world point and zoom.
    pub fn start_view(&self) -> (WorldPoint, f64) {
        (self.center, f64::from(self.center_zoom))
    }

    /// The routing graph, if the pack has one and it opens. Re-opened per
    /// call from the memory map, like the tiles.
    pub fn routing(&self) -> Option<RoutingSection<'_>> {
        let range = self.routing.clone()?;
        RoutingSection::open(self.mmap.get(range)?).ok()
    }

    /// The search index, if the pack has one and it opens.
    pub fn search(&self) -> Option<SearchIndex<'_>> {
        let range = self.search.clone()?;
        SearchIndex::open(self.mmap.get(range)?).ok()
    }

    /// The glyph atlas, parsed on each call (callers keep the result).
    /// `None` when the pack has no Atlas section or it fails to parse: the
    /// map then draws without labels.
    pub fn atlas(&self) -> Option<GlyphAtlas> {
        let range = self.atlas.clone()?;
        GlyphAtlas::parse(self.mmap.get(range)?).ok()
    }

    /// Id of the key that signed this pack (0 = development key).
    pub fn key_id(&self) -> u8 {
        self.key_id
    }

    fn pmtiles(&self) -> Option<PmTiles<'_>> {
        PmTiles::open(&self.mmap[self.tiles.clone()]).ok()
    }
}

impl TileSource for LoadedPack {
    fn tile(&self, id: TileId) -> Option<Vec<u8>> {
        self.pmtiles().and_then(|p| TileSource::tile(&p, id))
    }
    fn zoom_range(&self) -> (u8, u8) {
        self.zoom_range
    }
}

/// Reads a raw 32-byte Ed25519 public key file.
pub fn read_public_key(path: &Path) -> Result<PublicKey, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read key file: {e}"))?;
    let key: [u8; 32] = bytes
        .try_into()
        .map_err(|_| "key file must be exactly 32 bytes".to_string())?;
    Ok(PublicKey(key))
}

/// Whether a pack the `TRUSTED_KEYS` rejected with `first` is retried with
/// `extra_keys`: only when its key is unknown. A pack signed by a trusted key
/// whose signature fails stays `BadSignature`, never `UnknownKey`.
fn try_extra_keys(first: &PackError, extra_keys: &[(u8, PublicKey)]) -> bool {
    matches!(first, PackError::UnknownKey(_)) && !extra_keys.is_empty()
}

/// Maps, opens and fully verifies a pack. Only `TRUSTED_KEYS` are trusted,
/// plus `extra_keys` (development keys given on the command line). `LoadError`'s
/// `Display` is the reason to show the user.
pub fn load_pack(path: &Path, extra_keys: &[(u8, PublicKey)]) -> Result<LoadedPack, LoadError> {
    let file = File::open(path).map_err(|e| LoadError::Io(format!("cannot open pack: {e}")))?;
    // SAFETY: the map is read-only and private to this process. As with any
    // mmap, another process truncating the file while it is mapped could
    // fault. We accept that: the desktop viewer opens a local file the user
    // chose, and the Android app maps its own copy in its private storage,
    // which no other app can write. Section hashes are checked below before
    // any content is used.
    let mmap =
        unsafe { Mmap::map(&file) }.map_err(|e| LoadError::Io(format!("cannot map pack: {e}")))?;

    let (manifest, official, key_id, tiles, routing, search, atlas, header) = {
        let (pack, official) = match Pack::open(&mmap, TRUSTED_KEYS) {
            Ok(p) => (p, true),
            Err(first) if try_extra_keys(&first, extra_keys) => {
                (Pack::open(&mmap, extra_keys)?, false)
            }
            Err(first) => return Err(first.into()),
        };
        pack.verify_sections()?;
        let section = pack
            .section(SectionKind::MapTiles)
            .ok_or(LoadError::NoMapSection)?;
        let base = mmap.as_ptr() as usize;
        let start = (section.as_ptr() as usize).saturating_sub(base);
        let tiles = start..start + section.len();
        let range_of = |kind| {
            pack.section(kind).map(|r: &[u8]| {
                let start = (r.as_ptr() as usize).saturating_sub(base);
                start..start + r.len()
            })
        };
        let routing = range_of(SectionKind::Routing);
        let search = range_of(SectionKind::Search);
        let atlas = range_of(SectionKind::Atlas);
        let pm = PmTiles::open(section).map_err(|e| LoadError::BadMapSection(e.to_string()))?;
        let h = pm.header();
        (
            pack.manifest().clone(),
            // Key id 0 is the development key and is never official.
            official && pack.key_id() != 0,
            pack.key_id(),
            tiles,
            routing,
            search,
            atlas,
            (h.center, h.center_zoom, h.min_zoom, h.max_zoom),
        )
    };
    Ok(LoadedPack {
        mmap,
        tiles,
        routing,
        search,
        atlas,
        manifest,
        official,
        center: project(header.0),
        center_zoom: header.1,
        zoom_range: (header.2, header.3),
        key_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn testdata(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name)
    }

    fn dev_key() -> (u8, PublicKey) {
        (0, read_public_key(&testdata("dev.pub")).unwrap())
    }

    #[test]
    fn loads_fixture() {
        let p = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).expect("loads");
        let (lo, hi) = p.zoom_range();
        assert!(lo <= hi);
        assert!(!p.is_official());
        assert_eq!(p.manifest().pack_id, "clermont");
    }

    #[test]
    fn fixture_has_routing() {
        let p = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).expect("loads");
        assert!(p.routing().is_some());
    }

    #[test]
    fn fixture_has_search() {
        let p = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).expect("loads");
        assert!(p.search().is_some());
    }

    #[test]
    fn fixture_credits_openmaptiles() {
        let p = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).expect("loads");
        assert!(p.manifest().attribution.contains("© OpenMapTiles"));
    }

    #[test]
    fn rejects_untrusted() {
        let e = load_pack(&testdata("clermont.brumiepack"), &[])
            .err()
            .expect("must fail");
        assert!(e.to_string().contains("unknown signing key 0"), "{e}");
    }

    #[test]
    fn rejects_tampered() {
        let mut bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
        // Flip one byte in the middle of the map section.
        let src = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).unwrap();
        let mid = src.tiles.start + src.tiles.len() / 2;
        drop(src);
        bytes[mid] ^= 0xff;
        let dir = std::env::temp_dir().join(format!("brumie-host-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tampered.brumiepack");
        std::fs::write(&path, &bytes).unwrap();
        let e = load_pack(&path, &[dev_key()]).err().expect("must fail");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(e.to_string().contains("does not match"), "{e}");
    }

    #[test]
    fn fixture_key_id_is_dev() {
        let p = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).expect("loads");
        assert_eq!(p.key_id(), 0);
    }

    /// Re-signs the fixture's map section into a new pack with
    /// `attribution`, signed by a test key with id 7, and loads it.
    fn load_with_attribution(attribution: &str) -> LoadedPack {
        load_resigned(attribution, None)
    }

    /// As [`load_with_attribution`], with an optional Atlas section.
    fn load_resigned(attribution: &str, atlas: Option<&[u8]>) -> LoadedPack {
        use brumie_core::pack::{PackInfo, write_pack};
        use ed25519_dalek::SigningKey;
        let fixture = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).unwrap();
        let tiles = fixture.mmap[fixture.tiles.clone()].to_vec();
        let key = SigningKey::from_bytes(&[7; 32]);
        let mut sections: Vec<(SectionKind, &[u8])> = vec![(SectionKind::MapTiles, &tiles)];
        if let Some(a) = atlas {
            sections.push((SectionKind::Atlas, a));
        }
        let bytes = write_pack(
            &PackInfo {
                pack_id: "blank".into(),
                build_date: 20261225,
                osm_date: 20261220,
                ban_date: 0,
                attribution: attribution.into(),
            },
            &sections,
            7,
            &key,
        );
        let dir = std::env::temp_dir().join(format!(
            "brumie-host-attr-{}-{}-{}",
            attribution.len(),
            atlas.map_or(0, <[u8]>::len),
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blank.brumiepack");
        std::fs::write(&path, &bytes).unwrap();
        let public = PublicKey(key.verifying_key().to_bytes());
        let pack = load_pack(&path, &[(7, public)]).expect("loads");
        let _ = std::fs::remove_dir_all(&dir);
        pack
    }

    #[test]
    fn blank_attribution_falls_back_to_the_odbl_credit() {
        for blank in ["", "   "] {
            let p = load_with_attribution(blank);
            assert_eq!(p.attribution(), FALLBACK_ATTRIBUTION);
            assert_eq!(p.manifest().attribution, blank);
        }
        let p = load_with_attribution("© OSM x");
        assert_eq!(p.attribution(), "© OSM x");
    }

    #[test]
    fn fixture_attribution_is_the_manifest_one() {
        let p = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).expect("loads");
        assert_eq!(p.attribution(), p.manifest().attribution);
    }

    #[test]
    fn pack_without_atlas_loads() {
        let p = load_with_attribution("© OSM x");
        assert!(p.atlas().is_none());
        assert!(p.routing().is_none() && p.search().is_none());
    }

    #[test]
    fn garbage_atlas_still_loads() {
        let p = load_resigned("© OSM x", Some(b"BRAT but not an atlas at all"));
        assert!(p.atlas().is_none());
        assert_eq!(p.attribution(), "© OSM x");
    }

    #[test]
    fn fixture_has_atlas() {
        let p = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).expect("loads");
        let atlas = p.atlas().expect("fixture has an atlas");
        assert!(
            atlas
                .glyph(brumie_core::atlas::FontWeight::SemiBold, 'é')
                .is_some()
        );
    }

    #[test]
    fn extra_keys_only_for_an_unknown_key() {
        let extra = [dev_key()];
        assert!(try_extra_keys(&PackError::UnknownKey(0), &extra));
        assert!(!try_extra_keys(&PackError::UnknownKey(0), &[]));
        // A trusted key whose signature fails must stay "tampered".
        assert!(!try_extra_keys(&PackError::BadSignature, &extra));
        assert!(!try_extra_keys(&PackError::BadMagic, &extra));
        assert!(!try_extra_keys(&PackError::Truncated, &extra));
    }

    #[test]
    fn load_error_kinds() {
        let missing = load_pack(Path::new("/nonexistent/none.brumiepack"), &[]);
        assert!(matches!(missing, Err(LoadError::Io(_))));

        let dir = std::env::temp_dir().join(format!("brumie-host-zeros-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("zeros.brumiepack");
        std::fs::write(&path, vec![0u8; 1024]).unwrap();
        let zeros = load_pack(&path, &[]);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(zeros, Err(LoadError::Pack(PackError::BadMagic))));

        let untrusted = load_pack(&testdata("clermont.brumiepack"), &[]);
        assert!(matches!(
            untrusted,
            Err(LoadError::Pack(PackError::UnknownKey(0)))
        ));
    }
}
