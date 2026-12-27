// SPDX-License-Identifier: GPL-3.0-or-later
//! Signed pack container: a signed manifest plus hashed sections.
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

#[cfg(feature = "write")]
mod write;
#[cfg(feature = "write")]
pub use write::{PackInfo, write_pack};

pub(crate) const MAGIC: &[u8; 8] = b"BRUMPACK";
pub(crate) const VERSION: u16 = 1;
pub(crate) const MAX_SECTIONS: usize = 16;
const MAX_MANIFEST: usize = 64 * 1024;

/// An Ed25519 public key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKey(pub [u8; 32]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SectionKind {
    MapTiles = 1,
    Routing = 2,
    Search = 3,
    Atlas = 4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionEntry {
    pub kind: SectionKind,
    pub offset: u64,
    pub len: u64,
    pub sha512: [u8; 64],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub pack_id: String,
    pub build_date: u32,
    pub osm_date: u32,
    pub ban_date: u32,
    pub attribution: String,
    pub sections: Vec<SectionEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackError {
    BadMagic,
    UnsupportedVersion(u16),
    Truncated,
    UnknownKey(u8),
    BadSignature,
    BadManifest,
    SectionOutOfBounds,
    SectionHashMismatch(SectionKind),
}

impl fmt::Display for SectionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SectionKind::MapTiles => "map tiles",
            SectionKind::Routing => "routing",
            SectionKind::Search => "search",
            SectionKind::Atlas => "glyph atlas",
        })
    }
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackError::BadMagic => f.write_str("not a Brumie pack"),
            PackError::UnsupportedVersion(v) => write!(f, "unsupported pack version {v}"),
            PackError::Truncated => f.write_str("file is truncated"),
            PackError::UnknownKey(id) => write!(f, "unknown signing key {id}"),
            PackError::BadSignature => f.write_str("signature does not match"),
            PackError::BadManifest => f.write_str("manifest is malformed"),
            PackError::SectionOutOfBounds => f.write_str("section lies outside the file"),
            PackError::SectionHashMismatch(k) => {
                write!(f, "{k} section does not match its checksum")
            }
        }
    }
}

/// An opened pack. Borrowing `bytes`; nothing is copied except the manifest.
#[derive(Debug)]
pub struct Pack<'a> {
    bytes: &'a [u8],
    key_id: u8,
    manifest: Manifest,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], PackError> {
        if self.0.len() < n {
            return Err(PackError::BadManifest);
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, PackError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, PackError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, PackError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, PackError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<String, PackError> {
        let n = usize::from(self.u16()?);
        let s = core::str::from_utf8(self.take(n)?).map_err(|_| PackError::BadManifest)?;
        Ok(String::from(s))
    }
}

fn kind_from(b: u8) -> Result<SectionKind, PackError> {
    match b {
        1 => Ok(SectionKind::MapTiles),
        2 => Ok(SectionKind::Routing),
        3 => Ok(SectionKind::Search),
        4 => Ok(SectionKind::Atlas),
        _ => Err(PackError::BadManifest),
    }
}

fn parse_manifest(buf: &[u8]) -> Result<Manifest, PackError> {
    let mut r = Reader(buf);
    let pack_id = r.string()?;
    let build_date = r.u32()?;
    let osm_date = r.u32()?;
    let ban_date = r.u32()?;
    let attribution = r.string()?;
    let count = usize::from(r.u16()?);
    if count > MAX_SECTIONS {
        return Err(PackError::BadManifest);
    }
    let mut sections: Vec<SectionEntry> = Vec::with_capacity(count);
    for _ in 0..count {
        let kind = kind_from(r.u8()?)?;
        if sections.iter().any(|s| s.kind == kind) {
            return Err(PackError::BadManifest);
        }
        let offset = r.u64()?;
        let len = r.u64()?;
        let sha512: [u8; 64] = r.take(64)?.try_into().unwrap();
        sections.push(SectionEntry {
            kind,
            offset,
            len,
            sha512,
        });
    }
    if !r.0.is_empty() {
        return Err(PackError::BadManifest);
    }
    Ok(Manifest {
        pack_id,
        build_date,
        osm_date,
        ban_date,
        attribution,
        sections,
    })
}

impl<'a> Pack<'a> {
    /// Checks magic, version, key, signature, manifest and section bounds.
    /// Section hashes are not checked here; see [`Pack::verify_sections`].
    pub fn open(bytes: &'a [u8], trusted: &[(u8, PublicKey)]) -> Result<Self, PackError> {
        use ed25519_dalek::{Signature, VerifyingKey};
        if bytes.len() < 8 {
            return Err(PackError::Truncated);
        }
        if &bytes[..8] != MAGIC {
            return Err(PackError::BadMagic);
        }
        if bytes.len() < 16 {
            return Err(PackError::Truncated);
        }
        let version = u16::from_le_bytes([bytes[8], bytes[9]]);
        if version != VERSION {
            return Err(PackError::UnsupportedVersion(version));
        }
        let key_id = bytes[10];
        let m = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        let key = trusted
            .iter()
            .find(|(id, _)| *id == key_id)
            .map(|(_, k)| k)
            .ok_or(PackError::UnknownKey(key_id))?;
        if m > MAX_MANIFEST {
            return Err(PackError::BadManifest);
        }
        let signed_end = 16 + m;
        let sig_end = signed_end + 64;
        if bytes.len() < sig_end {
            return Err(PackError::Truncated);
        }
        let sig: [u8; 64] = bytes[signed_end..sig_end].try_into().unwrap();
        let vk = VerifyingKey::from_bytes(&key.0).map_err(|_| PackError::BadSignature)?;
        vk.verify_strict(&bytes[..signed_end], &Signature::from_bytes(&sig))
            .map_err(|_| PackError::BadSignature)?;
        let manifest = parse_manifest(&bytes[16..signed_end])?;
        for s in &manifest.sections {
            let end = s
                .offset
                .checked_add(s.len)
                .ok_or(PackError::SectionOutOfBounds)?;
            if end > bytes.len() as u64 {
                return Err(PackError::SectionOutOfBounds);
            }
        }
        Ok(Pack {
            bytes,
            key_id,
            manifest,
        })
    }

    /// Hashes every section (SHA-512) and compares with the manifest. Run at install.
    pub fn verify_sections(&self) -> Result<(), PackError> {
        use sha2::{Digest, Sha512};
        for s in &self.manifest.sections {
            let data = self.slice(s);
            if Sha512::digest(data)[..] != s.sha512[..] {
                return Err(PackError::SectionHashMismatch(s.kind));
            }
        }
        Ok(())
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn key_id(&self) -> u8 {
        self.key_id
    }

    pub fn section(&self, k: SectionKind) -> Option<&'a [u8]> {
        self.manifest
            .sections
            .iter()
            .find(|s| s.kind == k)
            .map(|s| self.slice(s))
    }

    fn slice(&self, s: &SectionEntry) -> &'a [u8] {
        // Bounds were checked in `open`.
        &self.bytes[s.offset as usize..(s.offset + s.len) as usize]
    }
}

#[cfg(all(test, feature = "write"))]
mod tests;
