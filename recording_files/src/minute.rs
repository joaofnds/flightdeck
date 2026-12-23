//! The minute file (docs/recording-format.md, The minute file): one run's part of one wall
//! minute, sealed from its open file, one column per series and reading, with the six ten-second
//! summaries a page draws older readings from.
use crate::Refusal;
use crate::convert::u32_from_u64;
use crate::machine::Kind;
use crate::second::{Attribution, COALITION_READINGS, PROCESS_READINGS, Usage};
use crate::summary::{AppSecond, MEASURES};

mod decode;
mod encode;
mod hour_members;
pub(crate) mod members;
#[cfg(test)]
mod tests;
mod whole;

/// Larger process detail reads use the reusable column buffers instead.
pub(crate) const DETAIL_PREFETCH_BYTES_MAX: u64 = 8 * 1_024 * 1_024;

pub use decode::{MinuteFile, MinuteHeader};
pub use encode::MinuteEncoder;
pub(crate) use whole::{OwnerRows, RowReadings};

pub const MINUTE_MAGIC: [u8; 8] = *b"FDMINUT4";
/// The values of a process in a minute's process table: pid, unique id, pid version, start and
/// program.
pub const PROCESS_FIELDS: usize = 5;
/// The values of an event in a minute's event column: second, number, process, kind, coalition
/// and how it was noticed.
pub const EVENT_FIELDS: usize = 6;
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
/// The 64-bit words of the bitmap of a file's seconds that each process group's seconds start
/// with, each a varint, the low bits first.
pub(crate) const SECONDS_BITMAP_WORDS: usize = 2;
const _: () = assert!(crate::bounds::SECONDS_MAX <= SECONDS_BITMAP_WORDS * 64);
const SECOND_NS: u64 = 1_000_000_000;

/// The ids of a file's columns. The top byte is the column's group and the rest its place in
/// it, so the columns one page reads lie next to each other. The App tables and the summaries
/// come first, right after the header, so a page of an hour or more reads them in one read and
/// never reads past them into seconds it does not draw.
pub mod ids {
    use crate::convert::u64_from_usize;
    use crate::second::{COALITION_READINGS, PROCESS_READINGS, Series};
    use crate::summary::MEASURES;

    pub const APPS: u64 = 1 << 56;
    pub const GROUPS: u64 = (1 << 56) | 1;
    pub const MEMBERS: u64 = super::members::MEMBERS;
    pub const LINE_COUNTS: u64 = crate::lines::counts::MINUTE_COUNTS;
    pub const SECONDS: u64 = 5 << 56;
    pub const PROGRAMS: u64 = 6 << 56;
    pub const PROCESSES: u64 = (6 << 56) | 1;
    pub const COALITIONS: u64 = (6 << 56) | 2;
    pub const LABELS: u64 = (6 << 56) | 3;
    /// Each coalition's program, in a minute that counts one's totals for an App.
    pub const COALITION_PROGRAMS: u64 = (6 << 56) | 4;
    /// The group of the whole-Mac series' columns.
    pub const MACHINE: u64 = 7 << 56;
    pub const PROCESS_PRESENCE: u64 = 8 << 56;
    pub const PROCESS_ABSENCES: u64 = PROCESS_PRESENCE | (2 << 16);
    pub const PROCESS_ATTRIBUTION: u64 = (8 << 56) | (3 << 16);
    pub const PROCESS_NETWORK: u64 = PROCESS_PRESENCE | (4 << 16);
    pub const COALITION_PRESENCE: u64 = 9 << 56;
    pub const COALITION_ABSENCES: u64 = COALITION_PRESENCE | (2 << 16);
    pub const EVENTS: u64 = 10 << 56;
    const TEN_SECONDS: u64 = 1 << 32;

    #[must_use]
    pub fn app_summary(measure: usize) -> u64 {
        assert!(measure < MEASURES.len());
        (2 << 56) | TEN_SECONDS | u64_from_usize(measure)
    }

    /// The column of each process group's seconds under measure `measure`, which lies right
    /// after the seconds column, so a chart by App or by process reads both in one read.
    #[must_use]
    pub fn group_seconds(measure: usize) -> u64 {
        assert!(measure < MEASURES.len());
        SECONDS | (2 << 16) | u64_from_usize(measure)
    }

    #[must_use]
    pub fn group_summary(measure: usize) -> u64 {
        assert!(measure < MEASURES.len());
        (3 << 56) | TEN_SECONDS | u64_from_usize(measure)
    }

    #[must_use]
    pub fn machine_summary(reading: u16) -> u64 {
        (4 << 56) | TEN_SECONDS | u64::from(reading)
    }

    /// The summary column of line `code` of `crate::lines`, which lies after every whole-Mac
    /// reading's.
    #[must_use]
    pub fn line_summary(code: u16) -> u64 {
        (4 << 56) | TEN_SECONDS | (1 << 16) | u64::from(code)
    }

    #[must_use]
    pub fn machine(series: Series) -> u64 {
        MACHINE | (u64::from(series.reading) << 32) | u64::from(series.instance)
    }

    #[must_use]
    pub fn process_values(reading: usize) -> u64 {
        assert!(reading < PROCESS_READINGS);
        PROCESS_PRESENCE | (1 << 16) | u64_from_usize(reading)
    }

    #[must_use]
    pub fn coalition_values(reading: usize) -> u64 {
        assert!(reading < COALITION_READINGS);
        COALITION_PRESENCE | (1 << 16) | u64_from_usize(reading)
    }

    /// What a minute file's column holds, as its id names it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Column {
        Apps,
        Groups,
        Members,
        LineCounts,
        AppSummary { measure: usize },
        GroupSummary { measure: usize },
        MachineSummary { reading: u16 },
        LineSummary { code: u16 },
        Seconds,
        GroupSeconds(usize),
        Programs,
        Processes,
        Coalitions,
        CoalitionPrograms,
        Labels,
        Machine(Series),
        ProcessPresence,
        ProcessValues(usize),
        ProcessAbsences,
        ProcessAttribution,
        ProcessNetwork,
        CoalitionPresence,
        CoalitionValues(usize),
        CoalitionAbsences,
        Events,
    }

    /// The column `id` names, found among the ids the functions above make, so a change to how
    /// they lay an id out changes what this finds with it; none for an id none of them makes.
    #[must_use]
    pub fn column_of(id: u64) -> Option<Column> {
        let fixed = [
            (APPS, Column::Apps),
            (GROUPS, Column::Groups),
            (MEMBERS, Column::Members),
            (LINE_COUNTS, Column::LineCounts),
            (SECONDS, Column::Seconds),
            (PROGRAMS, Column::Programs),
            (PROCESSES, Column::Processes),
            (COALITIONS, Column::Coalitions),
            (COALITION_PROGRAMS, Column::CoalitionPrograms),
            (LABELS, Column::Labels),
            (PROCESS_PRESENCE, Column::ProcessPresence),
            (PROCESS_ABSENCES, Column::ProcessAbsences),
            (PROCESS_ATTRIBUTION, Column::ProcessAttribution),
            (PROCESS_NETWORK, Column::ProcessNetwork),
            (COALITION_PRESENCE, Column::CoalitionPresence),
            (COALITION_ABSENCES, Column::CoalitionAbsences),
            (EVENTS, Column::Events),
        ];
        if let Some(&(_, column)) = fixed.iter().find(|&&(fixed_id, _)| fixed_id == id) {
            return Some(column);
        }
        let process = (0..PROCESS_READINGS).find(|&reading| process_values(reading) == id);
        let coalition = (0..COALITION_READINGS).find(|&reading| coalition_values(reading) == id);
        let group = (0..MEASURES.len()).find(|&measure| group_seconds(measure) == id);
        process
            .map(Column::ProcessValues)
            .or_else(|| coalition.map(Column::CoalitionValues))
            .or_else(|| group.map(Column::GroupSeconds))
            .or_else(|| summary_of(id))
            .or_else(|| machine_of(id))
    }

    /// The ten-second summary column `id` names.
    fn summary_of(id: u64) -> Option<Column> {
        for measure in 0..MEASURES.len() {
            if app_summary(measure) == id {
                return Some(Column::AppSummary { measure });
            }

            if group_summary(measure) == id {
                return Some(Column::GroupSummary { measure });
            }
        }

        let code = u16::try_from(id & 0xFFFF).ok()?;
        if machine_summary(code) == id {
            return Some(Column::MachineSummary { reading: code });
        }

        (line_summary(code) == id).then_some(Column::LineSummary { code })
    }

    /// The whole-Mac series column `id` names.
    fn machine_of(id: u64) -> Option<Column> {
        let series = Series {
            reading: u16::try_from((id >> 32) & 0xFFFF).ok()?,
            instance: u32::try_from(id & 0xFFFF_FFFF).ok()?,
        };
        (machine(series) == id).then_some(Column::Machine(series))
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

/// The columns besides the whole-Mac series and summaries, which the encoder writes whatever
/// the minute holds: the seconds; the programs, processes, coalitions, labels, Apps and process
/// groups; each process reading's values and absences, the presence bitmaps and the
/// attributions; each coalition reading's values and absences and their bitmaps; the events; a
/// column of each measure over the Apps and over the groups; and a column of each process
/// group's seconds of every measure.
const SECONDS_COLUMNS: usize = 1;
const TABLE_COLUMNS: usize = 6;
const PROCESS_COLUMNS: usize = PROCESS_READINGS + 3;
const COALITION_COLUMNS: usize = COALITION_READINGS + 2;
const EVENT_COLUMNS: usize = 1;
/// The App and process group summary columns, Apps' measures then groups'.
const APP_SUMMARY_COLUMNS: usize = 2 * MEASURES.len();
const GROUP_SECONDS_COLUMNS: usize = MEASURES.len();
const FIXED_COLUMNS: usize = SECONDS_COLUMNS
    + TABLE_COLUMNS
    + PROCESS_COLUMNS
    + COALITION_COLUMNS
    + EVENT_COLUMNS
    + APP_SUMMARY_COLUMNS
    + GROUP_SECONDS_COLUMNS
    + 2; // The member statuses and line counts shared by all measures.

/// Adds one member's value under `measure` to its App's second: known where every reading the
/// measure sums is present and, for a rate, where the App takes the member's changes. Refuses a
/// value that takes the App's sum past an `i64`, which only an open file a hand or a fault made
/// holds.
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
    readings_add(second, usage, measure.readings)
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
    readings_add(second, usage, measure.coalition_readings)
}

/// Adds the sum of `usage`'s readings `readings` to `second`, unknown where one is absent.
fn readings_add<const READINGS: usize>(
    second: &mut AppSecond,
    usage: &Usage<READINGS>,
    readings: &[usize],
) -> Result<(), Refusal> {
    if !readings.iter().all(|&reading| usage.has(reading)) {
        second.unknown = second.unknown.strict_add(1);
        return Ok(());
    }
    second.known = second.known.strict_add(1);
    for &reading in readings {
        second.known_sum = second
            .known_sum
            .checked_add(usage.values[reading])
            .ok_or(Refusal)?;
    }
    Ok(())
}

const _: () = assert!(SPANS * 10 == 60);
