//! Rows of codes most of which are zero (docs/recording-format.md, Sparse rows): how many are not,
//! the zeros before each of those, and then each. A row of an App that did nothing takes one byte,
//! and like values lie together, so they compress. A minute file's column is one such row after
//! another, each of a block of the column's codes.
use std::io;

use crate::Refusal;
use crate::column::{SEGMENT_CHUNK_BYTES, Segments};
use crate::convert::u64_from_usize;
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer};

#[cfg(test)]
mod tests;

/// The codes of one block of a column, which a seal holds until the block is full.
pub(crate) const BLOCK_CODES: usize = 4_096;
/// The most bytes a block takes: a count, then a gap and a value for each code.
const BLOCK_BYTES_MAX: usize = (1 + 2 * BLOCK_CODES) * VARINT_BYTES_MAX;
const _: () = assert!(BLOCK_BYTES_MAX <= SEGMENT_CHUNK_BYTES);

/// The most bytes a column of `codes` codes takes, none past a `usize`.
pub(crate) fn codes_bytes_max(codes: usize) -> Option<usize> {
    codes
        .checked_mul(2)?
        .checked_add(codes.div_ceil(BLOCK_CODES))?
        .checked_mul(VARINT_BYTES_MAX)
}

/// Writes a column's codes a block at a time, through `block`, which has room for one.
pub(crate) struct CodesWriter<'column, Column: Segments> {
    segments: &'column mut Column,
    block: &'column mut Vec<u64>,
}

impl<'column, Column: Segments> CodesWriter<'column, Column> {
    pub(crate) fn new(segments: &'column mut Column, block: &'column mut Vec<u64>) -> Self {
        assert!(block.capacity() >= BLOCK_CODES);
        block.clear();
        Self { segments, block }
    }

    pub(crate) fn push(&mut self, code: u64) -> io::Result<()> {
        self.block.push(code);
        if self.block.len() == BLOCK_CODES {
            self.end()?;
        }
        Ok(())
    }

    /// Writes the codes of the last block, which may hold fewer than a block does.
    pub(crate) fn end(&mut self) -> io::Result<()> {
        let codes = &mut *self.block;
        if !codes.is_empty() {
            self.segments.segment(BLOCK_BYTES_MAX, |values| {
                sparse_write(codes, values)?;
                Ok(codes.len())
            })?;
            codes.clear();
        }
        Ok(())
    }
}

/// The codes of a column in their order, read without holding any.
#[derive(Clone)]
pub(crate) struct Codes<'column> {
    /// The gaps of the block being read, and then its values, which lie after them.
    gaps: Cursor<'column>,
    values: Cursor<'column>,
    /// The codes of the column after this block.
    after: usize,
    /// The codes of this block not read yet, and how many of them are not zero.
    block: usize,
    held: usize,
    /// The zeros before the next code that is not.
    zeros: usize,
}

impl<'column> Codes<'column> {
    /// The `count` codes a column's `bytes` hold.
    pub(crate) fn new(bytes: &'column [u8], count: usize) -> Self {
        Self {
            gaps: Cursor::new(&[]),
            values: Cursor::new(bytes),
            after: count,
            block: 0,
            held: 0,
            zeros: 0,
        }
    }

    /// The next code. Refuses to read past the column's last, and a block whose gaps pass its
    /// codes or that gives a zero as a code that is not.
    #[inline]
    pub(crate) fn next(&mut self) -> Result<u64, Refusal> {
        if self.block == 0 {
            self.block_begin()?;
        }
        self.block = self.block.strict_sub(1);
        if self.held == 0 {
            return Ok(0);
        }
        if self.zeros > 0 {
            self.zeros = self.zeros.strict_sub(1);
            return Ok(0);
        }
        self.held = self.held.strict_sub(1);
        if self.held > 0 {
            self.gap_read()?;
        }
        match self.values.unsigned()? {
            0 => Err(Refusal),
            code => Ok(code),
        }
    }

    /// Steps past the zeros among the next `most` codes that come before any other code, and
    /// returns how many it did. It stops at the end of a block, so the code after can be a zero.
    #[inline]
    pub(crate) fn zeros(&mut self, most: usize) -> Result<usize, Refusal> {
        if most == 0 {
            return Ok(0);
        }
        if self.block == 0 {
            self.block_begin()?;
        }
        if self.held == 0 {
            let taken = self.block.min(most);
            self.block = self.block.strict_sub(taken);
            return Ok(taken);
        }
        let taken = self.zeros.min(most);
        self.zeros = self.zeros.strict_sub(taken);
        self.block = self.block.strict_sub(taken);
        Ok(taken)
    }

    /// Steps past the next `count` codes.
    pub(crate) fn skip(&mut self, count: usize) -> Result<(), Refusal> {
        let mut left = count;
        while left > 0 {
            left = left.strict_sub(self.zeros(left)?);
            if left > 0 {
                self.next()?;
                left = left.strict_sub(1);
            }
        }
        Ok(())
    }

    /// Checks that every code of the column was read, and that its bytes hold no more.
    pub(crate) fn end(&self) -> Result<(), Refusal> {
        if self.after == 0 && self.block == 0 && self.values.is_empty() {
            Ok(())
        } else {
            Err(Refusal)
        }
    }

    fn block_begin(&mut self) -> Result<(), Refusal> {
        assert_eq!(self.held, 0);
        self.block = self.after.min(BLOCK_CODES);
        if self.block == 0 {
            return Err(Refusal);
        }
        self.after = self.after.strict_sub(self.block);
        self.held = self.values.index(self.block.strict_add(1))?;
        self.gaps = self.values.clone();
        self.values.skip(self.held)?;
        self.zeros = 0;
        if self.held > 0 {
            self.gap_read()?;
        }
        Ok(())
    }

    /// Reads the zeros before the next code that is not, which leave room for each code left.
    fn gap_read(&mut self) -> Result<(), Refusal> {
        assert!(self.held > 0);
        let room = self.block.checked_sub(self.held).ok_or(Refusal)?;
        self.zeros = self.gaps.index(room.strict_add(1))?;
        Ok(())
    }
}

/// Writes the row `codes`.
pub(crate) fn sparse_write(codes: &[u64], values: &mut Writer<'_>) -> Result<(), Refusal> {
    let held = codes.iter().filter(|&&code| code != 0).count();
    values.unsigned(u64_from_usize(held))?;
    let mut zeros = 0_u64;
    for &code in codes {
        if code == 0 {
            zeros = zeros.strict_add(1);
        } else {
            values.unsigned(zeros)?;
            zeros = 0;
        }
    }
    for &code in codes.iter().filter(|&&code| code != 0) {
        values.unsigned(code)?;
    }
    Ok(())
}

/// Reads a row of `codes.len()` codes into `codes`. Refuses one that holds more codes than that, or
/// a zero among those it says are not.
pub(crate) fn sparse_read(cursor: &mut Cursor<'_>, codes: &mut [u64]) -> Result<(), Refusal> {
    codes.fill(0);
    let held = cursor.index(codes.len().strict_add(1))?;
    let mut place = 0_usize;
    for _ in 0..held {
        place = place.strict_add(cursor.index(codes.len())?);
        *codes.get_mut(place).ok_or(Refusal)? = 1;
        place = place.strict_add(1);
    }
    if held == 0 {
        return Ok(());
    }
    for code in codes.iter_mut().filter(|code| **code != 0) {
        *code = cursor.unsigned()?;
        if *code == 0 {
            return Err(Refusal);
        }
    }
    Ok(())
}
