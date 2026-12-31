//! LEB128 varints, the integers of every record and column, and the cursor that reads them with a
//! check on every byte.
use crate::Refusal;

#[cfg(test)]
mod tests;

/// The most bytes a varint of a `u64` takes.
pub const VARINT_BYTES_MAX: usize = 10;

/// Writes varints and plain bytes into a buffer it never grows, so the collector's encoders
/// allocate nothing.
pub struct Writer<'buffer> {
    buffer: &'buffer mut [u8],
    length: usize,
}

impl<'buffer> Writer<'buffer> {
    pub fn new(buffer: &'buffer mut [u8]) -> Self {
        Self { buffer, length: 0 }
    }

    /// The bytes written so far.
    #[must_use]
    pub fn length(&self) -> usize {
        self.length
    }

    /// The bytes left in the buffer.
    #[must_use]
    pub fn room(&self) -> usize {
        self.buffer.len().strict_sub(self.length)
    }

    #[inline]
    pub fn unsigned(&mut self, value: u64) -> Result<(), Refusal> {
        if value < 128 {
            return self.byte(u8::try_from(value).unwrap_or_else(|_| unreachable!()));
        }
        if let Some(room) = self.buffer[self.length..].first_chunk_mut::<VARINT_BYTES_MAX>() {
            self.length = self.length.strict_add(unsigned_bytes(value, room));
            return Ok(());
        }
        // A short tail may still fit this integer. Stage it so a refusal changes no bytes.
        let mut bytes = [0_u8; VARINT_BYTES_MAX];
        let count = unsigned_bytes(value, &mut bytes);
        self.bytes(&bytes[..count])
    }

    pub fn signed(&mut self, value: i64) -> Result<(), Refusal> {
        self.unsigned(zigzag(value))
    }

    #[inline]
    pub fn byte(&mut self, value: u8) -> Result<(), Refusal> {
        let room = self.buffer.get_mut(self.length).ok_or(Refusal)?;
        *room = value;
        self.length = self.length.strict_add(1);
        Ok(())
    }

    pub fn fixed_u64(&mut self, value: u64) -> Result<(), Refusal> {
        self.bytes(&value.to_le_bytes())
    }

    /// Writes `bytes` whole, or nothing where they do not fit.
    pub fn bytes(&mut self, bytes: &[u8]) -> Result<(), Refusal> {
        if bytes.len() > self.room() {
            return Err(Refusal);
        }
        let end = self.length.strict_add(bytes.len());
        self.buffer[self.length..end].copy_from_slice(bytes);
        self.length = end;
        Ok(())
    }
}

/// Writes `value` as LEB128 into `bytes` and returns the count written.
fn unsigned_bytes(mut value: u64, bytes: &mut [u8; VARINT_BYTES_MAX]) -> usize {
    for (index, byte) in bytes.iter_mut().enumerate() {
        let low = u8::try_from(value & 0x7F).unwrap_or_else(|_| unreachable!());
        value >>= 7;
        if value == 0 {
            *byte = low;
            return index.strict_add(1);
        }
        *byte = low | 0x80;
    }
    unreachable!("a u64 takes at most ten LEB128 bytes")
}

/// Maps a signed value onto an unsigned one so that small values of either sign stay small.
#[must_use]
pub fn zigzag(value: i64) -> u64 {
    (value.cast_unsigned() << 1) ^ (value >> 63).cast_unsigned()
}

#[must_use]
pub fn zigzag_decode(value: u64) -> i64 {
    (value >> 1).cast_signed() ^ (value & 1).cast_signed().wrapping_neg()
}

/// Reads a buffer from a file, refusing every value that would read past its end or past the
/// range of its type.
#[derive(Clone)]
pub struct Cursor<'bytes> {
    bytes: &'bytes [u8],
}

impl<'bytes> Cursor<'bytes> {
    #[must_use]
    pub fn new(bytes: &'bytes [u8]) -> Self {
        Self { bytes }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    #[must_use]
    pub fn remaining(&self) -> usize {
        self.bytes.len()
    }

    pub fn unsigned(&mut self) -> Result<u64, Refusal> {
        let mut value = 0_u64;
        for index in 0..VARINT_BYTES_MAX {
            let byte = self.byte()?;
            let low = u64::from(byte & 0x7F);
            let shift = u32::try_from(index.strict_mul(7)).map_err(|_| Refusal)?;
            if index == VARINT_BYTES_MAX - 1 && low > 1 {
                return Err(Refusal);
            }
            value |= low.checked_shl(shift).ok_or(Refusal)?;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(Refusal)
    }

    /// Moves past `count` varints without reading them.
    pub(crate) fn skip(&mut self, count: usize) -> Result<(), Refusal> {
        if count == 0 {
            return Ok(());
        }
        let mut ends = self.bytes.iter().enumerate();
        let last = ends
            .by_ref()
            .filter(|&(_, &byte)| byte & 0x80 == 0)
            .nth(count.strict_sub(1));
        let (last, _) = last.ok_or(Refusal)?;
        self.bytes = &self.bytes[last.strict_add(1)..];
        Ok(())
    }

    pub fn unsigned_u32(&mut self) -> Result<u32, Refusal> {
        u32::try_from(self.unsigned()?).map_err(|_| Refusal)
    }

    /// Reads a count or an index, refused past `bound`.
    pub fn index(&mut self, bound: usize) -> Result<usize, Refusal> {
        let value = usize::try_from(self.unsigned()?).map_err(|_| Refusal)?;
        if value < bound {
            Ok(value)
        } else {
            Err(Refusal)
        }
    }

    pub fn signed(&mut self) -> Result<i64, Refusal> {
        Ok(zigzag_decode(self.unsigned()?))
    }

    pub fn signed_i32(&mut self) -> Result<i32, Refusal> {
        i32::try_from(self.signed()?).map_err(|_| Refusal)
    }

    pub fn byte(&mut self) -> Result<u8, Refusal> {
        let (&first, rest) = self.bytes.split_first().ok_or(Refusal)?;
        self.bytes = rest;
        Ok(first)
    }

    pub fn fixed_u64(&mut self) -> Result<u64, Refusal> {
        let taken = self.take(8)?;
        let mut word = [0_u8; 8];
        word.copy_from_slice(taken);
        Ok(u64::from_le_bytes(word))
    }

    pub fn take(&mut self, count: usize) -> Result<&'bytes [u8], Refusal> {
        if count > self.bytes.len() {
            return Err(Refusal);
        }
        let (taken, rest) = self.bytes.split_at(count);
        self.bytes = rest;
        Ok(taken)
    }
}
