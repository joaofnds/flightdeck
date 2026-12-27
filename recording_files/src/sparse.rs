//! Rows of codes most of which are zero (docs/recording-format.md, Sparse rows): how many are not,
//! the zeros before each of those, and then each. A row of an App that did nothing takes one byte,
//! and like values lie together, so they compress.
use crate::Refusal;
use crate::convert::u64_from_usize;
use crate::varint::{Cursor, Writer};

#[cfg(test)]
mod tests;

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
