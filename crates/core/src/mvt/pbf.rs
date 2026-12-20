// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal protobuf wire reader. Every read is bounds-checked and never panics.

use super::MvtError;

pub const WIRE_VARINT: u8 = 0;
pub const WIRE_FIXED64: u8 = 1;
pub const WIRE_LEN: u8 = 2;
pub const WIRE_FIXED32: u8 = 5;

pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], MvtError> {
        let end = self.pos.checked_add(n).ok_or(MvtError::Truncated)?;
        let s = self.buf.get(self.pos..end).ok_or(MvtError::Truncated)?;
        self.pos = end;
        Ok(s)
    }

    pub fn varint(&mut self) -> Result<u64, MvtError> {
        let mut out: u64 = 0;
        for i in 0..10u32 {
            let b = *self.buf.get(self.pos).ok_or(MvtError::Truncated)?;
            self.pos += 1;
            let low = u64::from(b & 0x7f);
            if i == 9 && low > 1 {
                return Err(MvtError::BadVarint);
            }
            out |= low << (7 * i);
            if b & 0x80 == 0 {
                return Ok(out);
            }
        }
        Err(MvtError::BadVarint)
    }

    /// Reads a field key, returning `(field_number, wire_type)`.
    pub fn key(&mut self) -> Result<(u32, u8), MvtError> {
        let k = self.varint()?;
        let field = u32::try_from(k >> 3).map_err(|_| MvtError::BadVarint)?;
        Ok((field, (k & 7) as u8))
    }

    pub fn len_delimited(&mut self) -> Result<&'a [u8], MvtError> {
        let n = usize::try_from(self.varint()?).map_err(|_| MvtError::Truncated)?;
        self.take(n)
    }

    pub fn fixed32(&mut self) -> Result<[u8; 4], MvtError> {
        let mut a = [0u8; 4];
        a.copy_from_slice(self.take(4)?);
        Ok(a)
    }

    pub fn fixed64(&mut self) -> Result<[u8; 8], MvtError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(a)
    }

    /// Skips a field value by wire type. Group wire types (3, 4) are rejected.
    pub fn skip(&mut self, wire: u8) -> Result<(), MvtError> {
        match wire {
            WIRE_VARINT => self.varint().map(|_| ()),
            WIRE_FIXED64 => self.take(8).map(|_| ()),
            WIRE_LEN => self.len_delimited().map(|_| ()),
            WIRE_FIXED32 => self.take(4).map(|_| ()),
            _ => Err(MvtError::BadWireType),
        }
    }
}

pub fn zigzag32(v: u32) -> i32 {
    ((v >> 1) as i32) ^ -((v & 1) as i32)
}

pub fn zigzag64(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}
