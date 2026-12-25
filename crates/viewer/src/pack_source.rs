// SPDX-License-Identifier: GPL-3.0-or-later
//! Opens a signed pack from disk and serves its map tiles.

use brumie_core::geo::{TileId, WorldPoint, project};
use brumie_core::keys::TRUSTED_KEYS;
use brumie_core::pack::{Manifest, Pack, PublicKey, SectionKind};
use brumie_core::pmtiles::PmTiles;
use brumie_core::routing::RoutingSection;
use brumie_core::search::SearchIndex;
use brumie_render_wgpu::TileSource;
use memmap2::Mmap;
use std::fs::File;
use std::ops::Range;
use std::path::Path;

/// A pack whose signature and section hashes have all been verified.
/// Owns the memory map; the PMTiles view is re-opened from it per call.
pub struct LoadedPack {
    mmap: Mmap,
    tiles: Range<usize>,
    routing: Option<Range<usize>>,
    search: Option<Range<usize>>,
    manifest: Manifest,
    official: bool,
    center: WorldPoint,
    center_zoom: u8,
    zoom_range: (u8, u8),
}

impl LoadedPack {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// True only when the verifying key is one of core's `TRUSTED_KEYS`.
    pub fn is_official(&self) -> bool {
        self.official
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

/// Maps, opens and fully verifies a pack. Only `TRUSTED_KEYS` are trusted,
/// plus `extra_keys` (development keys given on the command line). The `Err`
/// string is the reason to show the user.
pub fn load_pack(path: &Path, extra_keys: &[(u8, PublicKey)]) -> Result<LoadedPack, String> {
    let file = File::open(path).map_err(|e| format!("cannot open pack: {e}"))?;
    // SAFETY: the map is read-only and private to this process. As with any
    // mmap, another process truncating the file while it is mapped could
    // fault; we accept that for a local desktop viewer. Section hashes are
    // checked below before any content is used.
    let mmap = unsafe { Mmap::map(&file) }.map_err(|e| format!("cannot map pack: {e}"))?;

    let (manifest, official, tiles, routing, search, header) = {
        let (pack, official) = match Pack::open(&mmap, TRUSTED_KEYS) {
            Ok(p) => (p, true),
            Err(first) => {
                if extra_keys.is_empty() {
                    return Err(first.to_string());
                }
                (
                    Pack::open(&mmap, extra_keys).map_err(|e| e.to_string())?,
                    false,
                )
            }
        };
        pack.verify_sections().map_err(|e| e.to_string())?;
        let section = pack
            .section(SectionKind::MapTiles)
            .ok_or_else(|| "pack has no map section".to_string())?;
        let base = mmap.as_ptr() as usize;
        let start = (section.as_ptr() as usize).saturating_sub(base);
        let tiles = start..start + section.len();
        let routing = pack.section(SectionKind::Routing).map(|r| {
            let start = (r.as_ptr() as usize).saturating_sub(base);
            start..start + r.len()
        });
        let search = pack.section(SectionKind::Search).map(|r| {
            let start = (r.as_ptr() as usize).saturating_sub(base);
            start..start + r.len()
        });
        let pm = PmTiles::open(section).map_err(|e| format!("map section is invalid: {e}"))?;
        let h = pm.header();
        (
            pack.manifest().clone(),
            // Key id 0 is the development key and is never official.
            official && pack.key_id() != 0,
            tiles,
            routing,
            search,
            (h.center, h.center_zoom, h.min_zoom, h.max_zoom),
        )
    };
    Ok(LoadedPack {
        mmap,
        tiles,
        routing,
        search,
        manifest,
        official,
        center: project(header.0),
        center_zoom: header.1,
        zoom_range: (header.2, header.3),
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
        assert!(e.contains("unknown signing key 0"), "{e}");
    }

    #[test]
    fn rejects_tampered() {
        let mut bytes = std::fs::read(testdata("clermont.brumiepack")).unwrap();
        // Flip one byte in the middle of the map section.
        let src = load_pack(&testdata("clermont.brumiepack"), &[dev_key()]).unwrap();
        let mid = src.tiles.start + src.tiles.len() / 2;
        drop(src);
        bytes[mid] ^= 0xff;
        let dir = std::env::temp_dir().join(format!("brumie-viewer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tampered.brumiepack");
        std::fs::write(&path, &bytes).unwrap();
        let e = load_pack(&path, &[dev_key()]).err().expect("must fail");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(e.contains("does not match"), "{e}");
    }
}
