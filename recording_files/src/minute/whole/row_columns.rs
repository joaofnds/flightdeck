//! What the columns beside a minute's rows give each row, in the order the file stores the rows.
use crate::column::Entry;
use crate::convert::usize_from_u32;
use crate::second::{Absence, Attribution};
use crate::varint::Cursor;
use crate::{ReadError, Refusal};

/// Hands `each` the absences a column gives `rows` rows of one kind of owner, by the row's place
/// in the order the file stores them: each row with an absent reading, its place as its gap from
/// the place after the row before, a bitmap of its absent readings and their reasons, with every
/// place inside the rows and every count checked.
pub(super) fn absences_each<const READINGS: usize>(
    (entry, bytes): (Entry, &[u8]),
    rows: usize,
    mut each: impl FnMut(usize, usize, Absence),
) -> Result<(), ReadError> {
    let values = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
    if values > rows.strict_mul(READINGS.strict_add(2)) {
        return Err(ReadError::Refused);
    }
    let mut cursor = Cursor::new(bytes);
    let mut next = 0_usize;
    let mut read = 0_usize;
    for _row in 0..rows {
        if cursor.is_empty() {
            break;
        }
        let place = next.strict_add(cursor.index(rows.strict_sub(next))?);
        let absent = cursor.unsigned()?;
        if absent == 0 || absent >> READINGS != 0 {
            return Err(ReadError::Refused);
        }
        for reading in (0..READINGS).filter(|&reading| absent & (1 << reading) != 0) {
            let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
            each(place, reading, Absence::from_code(code).ok_or(Refusal)?);
        }
        read = read
            .strict_add(2)
            .strict_add(usize_from_u32(absent.count_ones()));
        next = place.strict_add(1);
    }
    if cursor.is_empty() && read == values {
        Ok(())
    } else {
        Err(ReadError::Refused)
    }
}

/// Hands `each` the attributions a column gives `rows` process rows, by the row's place in the
/// order the file stores them. It leaves out the rows that count for their App.
pub(super) fn attributions_each(
    (entry, bytes): (Entry, &[u8]),
    rows: usize,
    mut each: impl FnMut(usize, Attribution),
) -> Result<(), ReadError> {
    let pairs = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
    if pairs % 2 != 0 || pairs / 2 > rows {
        return Err(ReadError::Refused);
    }
    let mut cursor = Cursor::new(bytes);
    let mut next = 0_usize;
    for _row in 0..pairs / 2 {
        let place = next.strict_add(cursor.index(rows.strict_sub(next))?);
        next = place.strict_add(1);
        let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
        let attribution = Attribution::from_code(code).ok_or(Refusal)?;
        if attribution == Attribution::App {
            return Err(ReadError::Refused);
        }
        each(place, attribution);
    }
    if cursor.is_empty() {
        Ok(())
    } else {
        Err(ReadError::Refused)
    }
}

/// The values a column gives the rows that hold one reading, in the order the file stores them.
pub(super) struct ReadingValues<'a> {
    cursor: Cursor<'a>,
    /// Whether each value is stored as its change from the owner's row before.
    gauge: bool,
    /// The owner of the last row and its value.
    before: (u32, i64),
}

impl<'a> ReadingValues<'a> {
    pub(super) fn new(bytes: &'a [u8], gauge: bool) -> Self {
        Self {
            cursor: Cursor::new(bytes),
            gauge,
            before: (u32::MAX, 0),
        }
    }

    /// The value of the next row, one of `owner`'s.
    pub(super) fn next(&mut self, owner: u32) -> Result<i64, Refusal> {
        if !self.gauge {
            return i64::try_from(self.cursor.unsigned()?).map_err(|_| Refusal);
        }
        if self.before.0 != owner {
            self.before = (owner, 0);
        }
        self.before.1 = (self.before.1)
            .checked_add(self.cursor.signed()?)
            .ok_or(Refusal)?;
        Ok(self.before.1)
    }

    pub(super) fn end(self) -> Result<(), ReadError> {
        if self.cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }
}
