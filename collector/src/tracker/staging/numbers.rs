//! The leading ones count the bytes after the first. Eight ones introduce a full u64.
//! The temporary stream uses this to skip the byte-at-a-time continuation loop.

use super::ROOM_BYTES;
use recording_files::{
    Refusal,
    varint::{zigzag, zigzag_decode},
};

/// How to write a number, by its leading zeros. Reading this costs less than branching on the
/// length, which no processor can predict for a process's counters.
#[derive(Clone, Copy)]
struct Form {
    /// Moves the first byte the number takes to the top of a word.
    shift: u8,
    /// The leading ones that count the bytes after the first.
    ones: u8,
    bytes: u8,
}

/// Stands for a number over 56 bits, whose eight bytes follow a byte of ones.
const WHOLE: Form = Form {
    shift: 0,
    ones: 255,
    bytes: 9,
};

const FORMS: [Form; 65] = {
    let mut forms = [WHOLE; 65];
    let mut bits = 56_u8;
    let mut zeros = 8;
    while zeros < forms.len() {
        let extra = bits.saturating_sub(1) / 7; // Floors to the bytes after the first.
        forms[zeros] = Form {
            shift: 56 - 8 * extra,
            ones: !(255 >> extra),
            bytes: extra + 1,
        };
        bits = bits.saturating_sub(1);
        zeros += 1;
    }
    forms
};

const WORD_BYTES: usize = size_of::<u64>();
/// The bytes past the end of a number that writing it can touch.
pub(super) const SPILL_BYTES: usize = WORD_BYTES - 1;

pub(super) struct Writer<'a> {
    bytes: &'a mut [u8; ROOM_BYTES],
    length: usize,
}

impl<'a> Writer<'a> {
    pub(super) fn new(bytes: &'a mut [u8; ROOM_BYTES]) -> Self {
        Self { bytes, length: 0 }
    }

    pub(super) fn length(&self) -> usize {
        self.length
    }

    #[inline]
    pub(super) fn byte(&mut self, value: u8) {
        self.bytes[self.length] = value;
        self.length += 1;
    }

    /// Writes a whole word for each number, since a copy of fixed size costs less than one that
    /// looks at a length. The next write covers what the number did not need.
    #[inline]
    pub(super) fn numbers<const COUNT: usize>(&mut self, values: [u64; COUNT]) {
        let mut length = self.length;
        for value in values {
            let form = FORMS[crate::usize_from_u32(value.leading_zeros())];
            if form.bytes == WHOLE.bytes {
                self.bytes[length] = WHOLE.ones;
                self.word(length + 1, value);
            } else {
                self.word(length, value << form.shift | u64::from(form.ones) << 56);
            }
            length += usize::from(form.bytes);
        }
        self.length = length;
    }

    #[inline]
    fn word(&mut self, at: usize, value: u64) {
        assert!(at <= ROOM_BYTES - WORD_BYTES);
        self.bytes[at..at + WORD_BYTES].copy_from_slice(&value.to_be_bytes());
    }
}

pub(super) fn signed(value: i32) -> u64 {
    zigzag(i64::from(value))
}

pub(super) struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub(super) fn remaining(&self) -> usize {
        self.0.len()
    }

    pub(super) fn byte(&mut self) -> Result<u8, Refusal> {
        Ok(self.take::<1>()?[0])
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], Refusal> {
        let (bytes, rest) = self.0.split_first_chunk::<N>().ok_or(Refusal)?;
        self.0 = rest;
        Ok(*bytes)
    }

    pub(super) fn unsigned_u32(&mut self) -> Result<u32, Refusal> {
        u32::try_from(self.unsigned()?).map_err(|_| Refusal)
    }

    pub(super) fn signed_i32(&mut self) -> Result<i32, Refusal> {
        i32::try_from(zigzag_decode(self.unsigned()?)).map_err(|_| Refusal)
    }

    fn tail<const N: usize>(&mut self, prefix: u8) -> Result<u64, Refusal> {
        let mut bytes = [0; 8];
        bytes[7 - N] = prefix;
        bytes[8 - N..].copy_from_slice(&self.take::<N>()?);

        Ok(u64::from_be_bytes(bytes))
    }

    pub(super) fn unsigned(&mut self) -> Result<u64, Refusal> {
        let first = self.byte()?;
        let (value, minimum) = match first {
            0..=127 => return Ok(u64::from(first)),
            128..=191 => (self.tail::<1>(first & 63)?, 1 << 7),
            192..=223 => (self.tail::<2>(first & 31)?, 1 << 14),
            224..=239 => (self.tail::<3>(first & 15)?, 1 << 21),
            240..=247 => (self.tail::<4>(first & 7)?, 1 << 28),
            248..=251 => (self.tail::<5>(first & 3)?, 1 << 35),
            252..=253 => (self.tail::<6>(first & 1)?, 1 << 42),
            254 => (self.tail::<7>(0)?, 1 << 49),
            255 => (u64::from_be_bytes(self.take()?), 1 << 56),
        };
        if value < minimum {
            return Err(Refusal);
        }

        Ok(value)
    }
}

#[cfg(test)]
mod tests;
