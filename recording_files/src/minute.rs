//! The minute file (docs/recording-format.md, The minute file): one run's part of one wall
//! minute, sealed from its open file, one column for each reading and each table. Nearly every
//! column is a list of codes most of which are zero, since most of what a Mac reads in a second
//! is what it read the second before.
use crate::Refusal;
use crate::convert::u32_from_u64;
use crate::machine::Kind;
use crate::second::{Attribution, COALITION_READINGS, PROCESS_READINGS, Usage};
use crate::summary::{AppSecond, MEASURES};

mod change;
mod decode;
mod encode;
mod events;
mod hour;
mod machine;
pub(crate) mod members;
mod names;
mod older;
mod processes;
mod rows;
mod status;
#[cfg(test)]
mod tests;
mod values;
mod whole;

/// Larger process detail reads use the reusable column buffers instead.
pub(crate) const DETAIL_PREFETCH_BYTES_MAX: u64 = 8 * 1_024 * 1_024;

pub use decode::{MinuteFile, MinuteHeader};
pub use encode::MinuteEncoder;
pub use members::Observed;
pub use older::{OLDER_MAGIC, ids as older_ids};
pub use rows::RowKind;
pub(crate) use whole::{OwnerRows, Row, RowReadings};

pub const MINUTE_MAGIC: [u8; 8] = *b"FDMINUT5";

/// The columns a minute file holds: those this version seals, or those Flightdeck 0.8.17 and
/// before sealed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Format {
    #[default]
    Current,
    Older,
}

impl Format {
    /// What the column `id` of a file of this format holds, none for an id the format has not. An
    /// older file's tables of names, of which it has three, count as the one that took their
    /// place, and each of its whole-Mac series as a column of its reading.
    fn column_of(self, id: u64) -> Option<ids::Column> {
        match self {
            Self::Current => ids::column_of(id),
            Self::Older => older_ids::column_of(id),
        }
    }
}

/// The values of an event in an older minute's event column: second, number, process, kind,
/// coalition and how it was noticed.
pub const EVENT_FIELDS: usize = 6;
/// The values of a process in the process table: pid, unique id, pid version, start and program.
const PROCESS_FIELDS: usize = 5;
/// The gap to a process row, six byte counts and a partial flag.
const NETWORK_FIELDS: usize = 8;
const _: () = {
    let values = crate::bounds::PROCESS_ROWS_MAX * NETWORK_FIELDS;
    assert!(values <= crate::bounds::COLUMN_VALUES_MAX);
    assert!(values * crate::varint::VARINT_BYTES_MAX <= crate::bounds::COLUMN_BYTES_MAX);
};
/// The six base fields still count the events. An extended exit adds one bounded payload.
const EXIT_WITH_EVIDENCE: u8 = 4;
pub(crate) const EVENT_BYTES_MAX: usize =
    EVENT_FIELDS * crate::varint::VARINT_BYTES_MAX + crate::exit::EXIT_BYTES_MAX;
const _: () =
    assert!(crate::bounds::EVENTS_MAX * EVENT_BYTES_MAX <= crate::bounds::COLUMN_BYTES_MAX);
/// The ten-second spans of a minute.
pub const SPANS: usize = 6;
const SECOND_NS: u64 = 1_000_000_000;

/// The ids of a file's columns. The top byte is the column's group and the rest its place in
/// it, so the columns one page reads lie next to each other. The seconds and what the process
/// groups read in them come first, right after the header, so a chart by App reads them in one
/// read.
pub mod ids {
    use super::RowKind;
    use crate::convert::u64_from_usize;
    use crate::second::{
        COALITION_READINGS, FASTEST_NS, PROCESS_READINGS, PROCESS_READINGS_NO_NETWORK,
    };
    use crate::summary::MEASURES;

    pub const SECONDS: u64 = 5 << 56;
    pub const LABELS: u64 = (6 << 56) | 3;
    pub const PROCESS_NETWORK: u64 = (8 << 56) | (4 << 16);
    pub const GROUP_NAMES: u64 = 11 << 56;
    pub const GROUP_MEMBERS: u64 = (11 << 56) | 1;
    pub const PROCESSES: u64 = 13 << 56;
    pub const EVENTS: u64 = (13 << 56) | 3;
    /// The evidence of the exits that have some, in a minute with one.
    pub const EXITS: u64 = (13 << 56) | 4;
    /// The program that started each process, in a minute that says it of one.
    pub const STARTERS: u64 = (13 << 56) | 5;
    pub const COALITIONS: u64 = 14 << 56;
    const VALUES: u64 = 1 << 32;

    /// What each process group read under measure `measure` in each second.
    #[must_use]
    pub fn group_sums(measure: usize) -> u64 {
        assert!(measure < MEASURES.len());
        (11 << 56) | VALUES | u64_from_usize(measure)
    }

    /// Every instance of whole-Mac reading `reading`.
    #[must_use]
    pub fn machine(reading: u16) -> u64 {
        (12 << 56) | u64::from(reading)
    }

    /// The table of the owners of `kind`, whose other columns follow it.
    fn table(kind: RowKind) -> u64 {
        match kind {
            RowKind::Process => PROCESSES,
            RowKind::Coalition => COALITIONS,
        }
    }

    /// The seconds each owner of `kind` has a row in.
    #[must_use]
    pub fn row_seconds(kind: RowKind) -> u64 {
        table(kind) | 1
    }

    /// What each row of `kind` withholds.
    #[must_use]
    pub fn row_statuses(kind: RowKind) -> u64 {
        table(kind) | 2
    }

    /// The values of reading `reading` of each row of `kind`.
    #[must_use]
    pub fn row_values(kind: RowKind, reading: usize) -> u64 {
        assert!(reading < readings(kind));
        // Until Flightdeck 0.8.19 the place of the time on the fastest cores held the instructions
        // run there, so the time has the number past those of the readings of that version, and the
        // readings recorded later come after it.
        let number = match kind {
            RowKind::Process if reading == FASTEST_NS => PROCESS_READINGS_NO_NETWORK,
            RowKind::Process if reading >= PROCESS_READINGS_NO_NETWORK => reading.strict_add(1),
            RowKind::Process | RowKind::Coalition => reading,
        };
        table(kind) | VALUES | u64_from_usize(number)
    }

    /// The readings of a row of `kind`, in the order of their columns.
    pub(in crate::minute) fn readings_in_order(kind: RowKind) -> impl Iterator<Item = usize> {
        let (moved, later) = match kind {
            RowKind::Process => (Some(FASTEST_NS), PROCESS_READINGS_NO_NETWORK),
            RowKind::Coalition => (None, COALITION_READINGS),
        };
        (0..later)
            .filter(move |&reading| Some(reading) != moved)
            .chain(moved)
            .chain(later..readings(kind))
    }

    /// How many readings a row of `kind` has.
    fn readings(kind: RowKind) -> usize {
        match kind {
            RowKind::Process => PROCESS_READINGS,
            RowKind::Coalition => COALITION_READINGS,
        }
    }

    /// What a minute file's column holds, as its id names it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Column {
        Seconds,
        Labels,
        ProcessNetwork,
        GroupNames,
        GroupMembers,
        GroupSums(usize),
        Machine(u16),
        Processes,
        Events,
        Exits,
        Starters,
        Coalitions,
        RowSeconds(RowKind),
        RowStatuses(RowKind),
        RowValues(RowKind, usize),
    }

    /// The column `id` names, found among the ids the functions above make, so a change to how
    /// they lay an id out changes what this finds with it; none for an id none of them makes.
    #[must_use]
    pub fn column_of(id: u64) -> Option<Column> {
        let fixed = [
            (SECONDS, Column::Seconds),
            (LABELS, Column::Labels),
            (PROCESS_NETWORK, Column::ProcessNetwork),
            (GROUP_NAMES, Column::GroupNames),
            (GROUP_MEMBERS, Column::GroupMembers),
            (PROCESSES, Column::Processes),
            (EVENTS, Column::Events),
            (EXITS, Column::Exits),
            (STARTERS, Column::Starters),
            (COALITIONS, Column::Coalitions),
        ];
        if let Some(&(_, column)) = fixed.iter().find(|&&(fixed_id, _)| fixed_id == id) {
            return Some(column);
        }
        let reading = u16::try_from(id & 0xFFFF).ok()?;
        if machine(reading) == id {
            return Some(Column::Machine(reading));
        }
        if let Some(measure) = (0..MEASURES.len()).find(|&measure| group_sums(measure) == id) {
            return Some(Column::GroupSums(measure));
        }
        [RowKind::Process, RowKind::Coalition]
            .into_iter()
            .find_map(|kind| {
                if row_seconds(kind) == id {
                    return Some(Column::RowSeconds(kind));
                }
                if row_statuses(kind) == id {
                    return Some(Column::RowStatuses(kind));
                }
                let reading =
                    (0..readings(kind)).find(|&reading| row_values(kind, reading) == id)?;
                Some(Column::RowValues(kind, reading))
            })
    }
}

/// The count of seconds a span holds and the sum of their elapsed times, for the seconds that
/// have one: each summary's denominator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpanTotals {
    pub seconds: u64,
    pub elapsed_ns: u64,
}

impl SpanTotals {
    /// Takes in the totals of other seconds, `other`. Refuses totals past a `u64`, which only
    /// files a hand or a fault made reach.
    pub fn add(&mut self, other: SpanTotals) -> Result<(), Refusal> {
        self.seconds = self.seconds.checked_add(other.seconds).ok_or(Refusal)?;
        self.elapsed_ns = self
            .elapsed_ns
            .checked_add(other.elapsed_ns)
            .ok_or(Refusal)?;
        Ok(())
    }
}

/// A second's offset in its wall minute.
#[must_use]
pub fn minute_offset(wall_ns: u64) -> u32 {
    u32_from_u64(wall_ns / SECOND_NS % 60)
}

/// The most columns the encoder writes whatever the minute holds: the seconds, the labels, the
/// names and the members of the process groups and what those read under each measure; the tables
/// of the processes and the coalitions, the seconds and the statuses of the rows of each and each
/// reading's values; and the events.
const FIXED_COLUMNS: usize = 4 + MEASURES.len() + 2 * 3 + PROCESS_READINGS + COALITION_READINGS + 1;

/// Adds one member's value under `measure` to its App's second: known where every reading the
/// measure sums is present and, for a rate, where the App takes the member's changes. Refuses a
/// value that takes the App's sum past an `i64`, which only an open file a hand or a fault made
/// holds. A process that had ended by the tick is known to add nothing to a gauge.
pub fn member_add(
    second: &mut AppSecond,
    usage: &Usage<PROCESS_READINGS>,
    attribution: Attribution,
    measure: crate::summary::Measure,
) -> Result<(), Refusal> {
    if measure.kind == Kind::Counter && attribution != Attribution::App {
        second.unknown = second.unknown.strict_add(1);
        return Ok(());
    }
    if measure.has_ended(&usage.absences) {
        second.known = second.known.strict_add(1);
        return Ok(());
    }
    readings_add(second, usage, (measure.readings, measure.without_last))
}

/// Adds a coalition's value under `measure` to its App's second as `member_add` adds a process's,
/// and nothing where a coalition has no reading of the measure.
pub(crate) fn coalition_add(
    second: &mut AppSecond,
    usage: &Usage<COALITION_READINGS>,
    measure: &crate::summary::Measure,
) -> Result<(), Refusal> {
    if measure.coalition_readings.is_empty() {
        return Ok(());
    }
    let readings = (measure.coalition_readings, measure.without_last);
    readings_add(second, usage, readings)
}

/// Adds the sum of `usage`'s readings `readings` to `second`, unknown where one is absent. Where it
/// is `without_last`, that is the part of the others the last of them leaves. Each was rounded to a
/// step of its own, so the last can pass the others by a step, where it leaves nothing.
fn readings_add<const READINGS: usize>(
    second: &mut AppSecond,
    usage: &Usage<READINGS>,
    (readings, without_last): (&[usize], bool),
) -> Result<(), Refusal> {
    if !readings.iter().all(|&reading| usage.has(reading)) {
        second.unknown = second.unknown.strict_add(1);
        return Ok(());
    }
    let read = read_together(|reading| usage.values[reading], (readings, without_last))?;
    second.read_add(read)
}

/// What the `readings` whose values `value` gives come to, and where they are `without_last`, the
/// part of the others the last of them leaves. Each was rounded to a step of its own, so the last
/// can pass the others by a step, where it leaves nothing.
#[inline]
fn read_together(
    value: impl Fn(usize) -> i64,
    (readings, without_last): (&[usize], bool),
) -> Result<i64, Refusal> {
    let (added, taken) = readings.split_at(readings.len().strict_sub(usize::from(without_last)));
    let sum = |readings: &[usize]| {
        let mut values = readings.iter().map(|&reading| value(reading));
        values.try_fold(0_i64, i64::checked_add).ok_or(Refusal)
    };
    let read = sum(added)?;
    if !without_last {
        return Ok(read);
    }
    Ok(read.checked_sub(sum(taken)?).ok_or(Refusal)?.max(0))
}

const _: () = assert!(SPANS * 10 == 60);
