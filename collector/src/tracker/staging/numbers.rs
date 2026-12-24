//! The leading ones count the bytes after the first. Eight ones introduce a full u64.
//! The temporary stream uses this to skip the byte-at-a-time continuation loop.

use recording_files::{
    Refusal,
    varint::{zigzag, zigzag_decode},
};

pub(super) struct Writer<'a> {
    bytes: &'a mut [u8],
    length: usize,
}

impl<'a> Writer<'a> {
    pub(super) fn new(bytes: &'a mut [u8]) -> Self {
        Self { bytes, length: 0 }
    }

    pub(super) fn length(&self) -> usize {
        self.length
    }

    pub(super) fn byte(&mut self, value: u8) -> Result<(), Refusal> {
        *self.bytes.get_mut(self.length).ok_or(Refusal)? = value;
        self.length += 1;
        Ok(())
    }

    pub(super) fn signed(&mut self, value: i64) -> Result<(), Refusal> {
        self.unsigned(zigzag(value))
    }

    pub(super) fn unsigned(&mut self, value: u64) -> Result<(), Refusal> {
        match value {
            0..=127 => self.byte(u8::try_from(value).map_err(|_| Refusal)?),
            128..=16_383 => {
                self.write(&(u16::try_from(value).map_err(|_| Refusal)? | 0x8000).to_be_bytes())
            }
            16_384..=2_097_151 => self.write(
                &(u32::try_from(value).map_err(|_| Refusal)? | 0xc0_0000).to_be_bytes()[1..],
            ),
            2_097_152..=268_435_455 => self
                .write(&(u32::try_from(value).map_err(|_| Refusal)? | 0xe000_0000).to_be_bytes()),
            268_435_456..=34_359_738_367 => {
                self.write(&(value | 0xf0_0000_0000).to_be_bytes()[3..])
            }
            34_359_738_368..=4_398_046_511_103 => {
                self.write(&(value | 0xf800_0000_0000).to_be_bytes()[2..])
            }
            4_398_046_511_104..=562_949_953_421_311 => {
                self.write(&(value | 0xfc_0000_0000_0000).to_be_bytes()[1..])
            }
            562_949_953_421_312..=72_057_594_037_927_935 => {
                self.write(&(value | 0xfe00_0000_0000_0000).to_be_bytes())
            }
            _ => {
                let mut bytes = [255; 9];
                bytes[1..].copy_from_slice(&value.to_be_bytes());
                self.write(&bytes)
            }
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), Refusal> {
        let end = self.length + bytes.len();
        self.bytes
            .get_mut(self.length..end)
            .ok_or(Refusal)?
            .copy_from_slice(bytes);
        self.length = end;
        Ok(())
    }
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
