//! A field of a table as its change from the row before, which is small where a table's rows come
//! in the field's order.
use crate::Refusal;
use crate::varint::{zigzag, zigzag_decode};

/// Takes the next code of a column.
pub(super) type Push<'column> = dyn FnMut(u64) -> std::io::Result<()> + 'column;

/// A field's value in the row before, which the next row's code is a change from.
#[derive(Clone, Copy, Default)]
pub(super) struct Before(u64);

impl Before {
    /// The code of `value`, less the `expected` it was likely to grow by.
    pub(super) fn code(&mut self, value: u64, expected: u64) -> u64 {
        let change = value.wrapping_sub(self.0).wrapping_sub(expected);
        self.0 = value;
        zigzag(change.cast_signed())
    }

    /// The value whose code is `code`. A change past a `u64` wraps, as it did when it was taken.
    pub(super) fn value(&mut self, code: u64, expected: u64) -> u64 {
        let change = zigzag_decode(code).cast_unsigned();
        self.0 = self.0.wrapping_add(change).wrapping_add(expected);
        self.0
    }

    pub(super) fn code_i32(&mut self, value: i32, expected: u64) -> u64 {
        self.code(i64::from(value).cast_unsigned(), expected)
    }

    /// The value whose code is `code`, refused past an `i32`.
    pub(super) fn value_i32(&mut self, code: u64, expected: u64) -> Result<i32, Refusal> {
        i32::try_from(self.value(code, expected).cast_signed()).map_err(|_| Refusal)
    }

    /// The value whose code is `code`, refused where it is not below `bound`.
    pub(super) fn index(&mut self, code: u64, bound: usize) -> Result<usize, Refusal> {
        let index = usize::try_from(self.value(code, 0)).map_err(|_| Refusal)?;
        if index < bound {
            Ok(index)
        } else {
            Err(Refusal)
        }
    }
}
