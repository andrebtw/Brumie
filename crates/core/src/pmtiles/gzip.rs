// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded gzip decoder (RFC 1952 framing around a raw deflate body).
//!
//! The CRC32 and ISIZE trailer are not verified: the pack carries signed section
//! hashes, and the output size is already bounded by `limit`.

use alloc::vec::Vec;

use miniz_oxide::inflate::{TINFLStatus, decompress_to_vec_with_limit};

use super::PmError;

const FHCRC: u8 = 2;
const FEXTRA: u8 = 4;
const FNAME: u8 = 8;
const FCOMMENT: u8 = 16;

/// Decompress a gzip stream, failing with `TooLarge` if the output exceeds `limit` bytes.
pub(crate) fn gunzip(data: &[u8], limit: usize) -> Result<Vec<u8>, PmError> {
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return Err(PmError::Decompress);
    }
    let flags = data[3];
    let mut pos = 10usize;
    if flags & FEXTRA != 0 {
        let b = data.get(pos..pos + 2).ok_or(PmError::Decompress)?;
        let xlen = usize::from(u16::from_le_bytes([b[0], b[1]]));
        pos = pos.checked_add(2 + xlen).ok_or(PmError::Decompress)?;
    }
    for flag in [FNAME, FCOMMENT] {
        if flags & flag != 0 {
            let rest = data.get(pos..).ok_or(PmError::Decompress)?;
            let end = rest
                .iter()
                .position(|&b| b == 0)
                .ok_or(PmError::Decompress)?;
            pos += end + 1;
        }
    }
    if flags & FHCRC != 0 {
        pos = pos.checked_add(2).ok_or(PmError::Decompress)?;
    }
    // Body runs up to the 8-byte trailer.
    let end = data.len() - 8;
    let body = data.get(pos..end).ok_or(PmError::Decompress)?;
    decompress_to_vec_with_limit(body, limit).map_err(|e| {
        if e.status == TINFLStatus::HasMoreOutput {
            PmError::TooLarge
        } else {
            PmError::Decompress
        }
    })
}
