//! The whole-Mac values of a minute, one column a reading (docs/recording-format.md, The whole
//! Mac's columns): every instance of a reading together, such as each CPU's user ticks, since a
//! page draws them together and most of a core's frequency states stand still.
use std::io;

use super::change::Push;
use super::values::{Layout, ValuesReader, ValuesWriter};
use crate::Refusal;
use crate::bounds::{MACHINE_SERIES_MAX, MACHINE_VALUES_PER_SECOND_MAX, SECONDS_MAX};
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u64};
use crate::second::Series;
use crate::sparse::Codes;

#[cfg(test)]
mod tests;

/// The whole-Mac values a file holds at most.
pub(super) const STAGED_MACHINE_MAX: usize = SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX;

// A staged whole-Mac value's key holds its place in the file in 25 bits and its second in 7.
const _: () = assert!(STAGED_MACHINE_MAX < 1 << 25);
const _: () = assert!(SECONDS_MAX < 1 << 7);

/// A staged whole-Mac value: its series' place in the list, its place in the file and its
/// second, as one key that sorts by series and then by the file's order, and its value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct MachineStaged {
    pub(super) key: u64,
    pub(super) value: i64,
}

impl MachineStaged {
    pub(super) fn new((series, place, second): (usize, usize, usize), value: i64) -> Self {
        assert!(place < STAGED_MACHINE_MAX);
        assert!(second < SECONDS_MAX);
        let [series, place, second] = [series, place, second].map(u64_from_usize);
        Self {
            key: (series << 32) | (place << 7) | second,
            value,
        }
    }

    pub(super) fn series(self) -> usize {
        usize_from_u64(self.key >> 32)
    }

    pub(super) fn second(self) -> usize {
        usize_from_u64(self.key & 0x7F)
    }
}

/// The values of one series, the first where a second holds two. `staged` holds them in the order
/// of their seconds.
fn firsts(staged: &[MachineStaged]) -> impl Iterator<Item = &MachineStaged> + Clone {
    let before = std::iter::once(None).chain(staged.iter().map(|value| Some(value.second())));
    staged
        .iter()
        .zip(before)
        .filter(|(value, before)| Some(value.second()) != *before)
        .map(|(value, _)| value)
}

/// The columns of the whole Mac, by reading: the staged values of each reading's series, which
/// lie together.
pub(super) fn machine_readings<'seal>(
    series: &'seal [Series],
    staged: &'seal [MachineStaged],
) -> impl Iterator<Item = (u16, &'seal [MachineStaged])> {
    staged
        .chunk_by(|left, right| series[left.series()].reading == series[right.series()].reading)
        .map(|values| (series[values[0].series()].reading, values))
}

/// The whole-Mac values `staged` of reading `reading`, one or more of each of its instances among
/// `series`, over a file of `seconds` seconds: how the column keeps its values, how many
/// instances it holds, how many numbers each one skips after the one before and the seconds it
/// has no value in, the low half of that bitmap and then the high, and then each one's values.
pub(super) fn machine_codes(
    (reading, series): (u16, &[Series]),
    staged: &[MachineStaged],
    seconds: usize,
    push: &mut Push<'_>,
) -> io::Result<()> {
    let instances = || staged.chunk_by(|left, right| left.series() == right.series());
    let values = instances().flat_map(firsts).map(|value| value.value);
    let mut writer = ValuesWriter::new(Layout::of_machine(reading, values), push)?;
    push(u64_from_usize(instances().count()))?;
    let mut next = 0_u64;
    for values in instances() {
        let instance = u64::from(series[values[0].series()].instance);
        push(instance.checked_sub(next).ok_or(Refusal)?)?;
        next = instance.strict_add(1);
        let mut missing = every(seconds);
        for value in values {
            missing &= !1_u128.strict_shl(u32_from_usize(value.second()));
        }
        for half in halves(missing) {
            push(half)?;
        }
    }
    for values in instances() {
        writer.owner();
        for value in firsts(values) {
            push(writer.code(value.value)?)?;
        }
    }
    Ok(())
}

/// Hands `each` the values of reading `reading` a column of a file of `seconds` seconds holds, by
/// series in rising order and then by second. A column that fails its checks part way has handed
/// out some of them.
pub(super) fn machine_read(
    mut codes: Codes<'_>,
    reading: u16,
    seconds: usize,
    mut each: impl FnMut(Series, usize, i64),
) -> Result<(), Refusal> {
    let mut reader = ValuesReader::read(&mut codes)?;
    let count = usize::try_from(codes.next()?).map_err(|_| Refusal)?;
    if count > MACHINE_SERIES_MAX {
        return Err(Refusal);
    }
    let mut table = codes.clone();
    for _ in 0..count {
        for _field in 0..3 {
            codes.next()?;
        }
    }
    let mut next = 0_u64;
    for _ in 0..count {
        let instance = next.checked_add(table.next()?).ok_or(Refusal)?;
        next = instance.checked_add(1).ok_or(Refusal)?;
        let series = Series {
            reading,
            instance: u32::try_from(instance).map_err(|_| Refusal)?,
        };
        let missing = u128::from(table.next()?) | u128::from(table.next()?).strict_shl(64);
        let mut left = every(seconds) & !missing;
        if missing & !every(seconds) != 0 || left == 0 {
            return Err(Refusal);
        }
        reader.owner();
        for second in 0..seconds {
            if left & 1 != 0 {
                each(series, second, reader.value(codes.next()?)?);
            }
            left = left.strict_shr(1);
        }
    }
    codes.end()
}

/// A bitmap of every second of a file of `seconds`.
fn every(seconds: usize) -> u128 {
    assert!((1..=SECONDS_MAX).contains(&seconds));
    1_u128.strict_shl(u32_from_usize(seconds)).strict_sub(1)
}

/// The two halves of `bitmap`, the low one first.
pub(super) fn halves(bitmap: u128) -> [u64; 2] {
    [0, 64].map(
        |shift| match u64::try_from(bitmap.strict_shr(shift) & u128::from(u64::MAX)) {
            Ok(half) => half,
            Err(error) => unreachable!("the low 64 bits fit a u64: {error}"),
        },
    )
}
