//! The columns of the minute files Flightdeck 0.8.17 and before sealed, which a reader takes until
//! retention has deleted the last of them (docs/recording-format.md, The older minute file). Such
//! a file keeps a column for each instance of a whole-Mac reading, each process row's absences
//! and attribution apart, and a table for the names of its Apps, its process groups and its
//! programs each. It also holds ten-second summaries, which nothing reads any more, since the
//! seconds they were made from say the same.
use std::ops::Range;

use super::members::{GroupMembers, Observed};
use super::rows::RowKind;
use super::status::RowStatus;
use super::{EVENT_FIELDS, EXIT_WITH_EVIDENCE, SPANS};
use crate::Refusal;
use crate::apps::KeyKind;
use crate::bounds::{
    COALITION_ROWS_MAX, EVENTS_MAX, MEMBER_ROWS_MAX, MINUTE_SUM_MAX, NAME_BYTES_MAX,
    PROCESS_ROWS_MAX, PROGRAM_TEXT_BYTES_MAX, PROGRAMS_MAX, SECOND_MEMBERS_MAX,
};
use crate::column::{Entry, FORM_EVENTS, FORM_NAMES, FORM_SIGNED};
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u32};
use crate::exit::ExitEvidence;
use crate::machine::Kind;
use crate::open_file::{DecodedEvent, FileCoalition, FileProcess, FileProgram, OpenTables, Rows};
use crate::second::{
    Absence, Attribution, COALITION_FASTEST_NS, PROCESS_READINGS, ProcessIdentity,
};
use crate::summary::{AppSecond, MEASURES, MEASURES_LATER};
use crate::varint::Cursor;

pub const OLDER_MAGIC: [u8; 8] = *b"FDMINUT4";

/// The values of a process in the process table: pid, unique id, pid version, start and program.
const PROCESS_FIELDS: usize = 5;

/// The ids of the columns only the older files hold.
pub mod ids {
    use super::RowKind;
    use crate::convert::u64_from_usize;
    use crate::minute::ids::{self, Column};
    use crate::second::{FASTEST_NS, Series};
    use crate::summary::MEASURES_LATER;

    pub const APPS: u64 = 1 << 56;
    pub const GROUPS: u64 = (1 << 56) | 1;
    pub const MEMBERS: u64 = (3 << 56) | (2 << 32);
    pub const PROGRAMS: u64 = 6 << 56;
    pub const PROCESSES: u64 = (6 << 56) | 1;
    pub const COALITIONS: u64 = (6 << 56) | 2;
    /// Each coalition's program, in a minute that counts one's totals for an App.
    pub const COALITION_PROGRAMS: u64 = (6 << 56) | 4;
    const MACHINE: u64 = 7 << 56;
    pub const ATTRIBUTIONS: u64 = (8 << 56) | (3 << 16);
    pub const EVENTS: u64 = 10 << 56;

    /// The seconds of each process group under measure `measure`.
    #[must_use]
    pub fn group_seconds(measure: usize) -> u64 {
        assert!(measure < MEASURES_LATER);
        (5 << 56) | (2 << 16) | u64_from_usize(measure)
    }

    #[must_use]
    pub fn machine(series: Series) -> u64 {
        MACHINE | (u64::from(series.reading) << 32) | u64::from(series.instance)
    }

    /// The whole-Mac series column `id` holds, none for another column's.
    #[must_use]
    pub fn machine_of(id: u64) -> Option<Series> {
        let series = Series {
            reading: u16::try_from((id >> 32) & 0xFFFF).ok()?,
            instance: u32::try_from(id & 0xFFFF_FFFF).ok()?,
        };
        (machine(series) == id).then_some(series)
    }

    /// The seconds each owner of `kind` has a row in.
    #[must_use]
    pub fn presence(kind: RowKind) -> u64 {
        match kind {
            RowKind::Process => 8 << 56,
            RowKind::Coalition => 9 << 56,
        }
    }

    #[must_use]
    pub fn values(kind: RowKind, reading: usize) -> u64 {
        assert!(reading < super::readings(kind));
        presence(kind) | (1 << 16) | u64_from_usize(reading)
    }

    #[must_use]
    pub fn absences(kind: RowKind) -> u64 {
        presence(kind) | (2 << 16)
    }

    /// The column of today's files that says what column `id` does, none for a column nothing
    /// reads.
    #[must_use]
    pub fn column_of(id: u64) -> Option<Column> {
        let fixed = [
            (ids::SECONDS, Column::Seconds),
            (ids::LABELS, Column::Labels),
            (ids::PROCESS_NETWORK, Column::ProcessNetwork),
            (APPS, Column::GroupNames),
            (GROUPS, Column::GroupNames),
            (PROGRAMS, Column::GroupNames),
            (MEMBERS, Column::GroupMembers),
            (PROCESSES, Column::Processes),
            (COALITIONS, Column::Coalitions),
            (COALITION_PROGRAMS, Column::Coalitions),
            (ATTRIBUTIONS, Column::RowStatuses(RowKind::Process)),
            (EVENTS, Column::Events),
        ];
        if let Some(&(_, column)) = fixed.iter().find(|&&(fixed_id, _)| fixed_id == id) {
            return Some(column);
        }
        if let Some(series) = machine_of(id) {
            return Some(Column::Machine(series.reading));
        }
        if let Some(measure) = (0..MEASURES_LATER).find(|&measure| group_seconds(measure) == id) {
            return Some(Column::GroupSums(measure));
        }
        [RowKind::Process, RowKind::Coalition]
            .into_iter()
            .find_map(|kind| {
                if presence(kind) == id {
                    return Some(Column::RowSeconds(kind));
                }
                if absences(kind) == id {
                    return Some(Column::RowStatuses(kind));
                }
                let reading =
                    (0..super::readings(kind)).find(|&reading| values(kind, reading) == id)?;
                // Instructions run on the fastest cores stood where the time on them does.
                let kept = kind == RowKind::Coalition || reading != FASTEST_NS;
                kept.then_some(Column::RowValues(kind, reading))
            })
    }
}

/// How many readings a row of `kind` had.
pub(super) fn readings(kind: RowKind) -> usize {
    match kind {
        RowKind::Process => PROCESS_READINGS,
        RowKind::Coalition => COALITION_FASTEST_NS,
    }
}

/// Decodes an App table: each App's key kind and bytes, the keys strictly increasing.
pub(super) fn apps_decode(
    (entry, bytes): (Entry, &[u8]),
    each: &mut dyn FnMut(KeyKind, &[u8]),
) -> Result<usize, Refusal> {
    let count = usize_from_u32(entry.value_count);
    if count > PROGRAMS_MAX + 1 {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut last: Option<(KeyKind, &[u8])> = None;
    for _app in 0..count {
        let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
        let kind = KeyKind::from_code(code).ok_or(Refusal)?;
        let length = cursor.index(NAME_BYTES_MAX + 1)?;
        let key = cursor.take(length)?;
        if last.is_some_and(|last| last >= (kind, key)) {
            return Err(Refusal);
        }
        last = Some((kind, key));
        each(kind, key);
    }
    ended(&cursor)?;
    Ok(count)
}

/// Decodes a process group table of a file of `apps` Apps: each group's App and executable
/// name, the pairs strictly increasing.
pub(super) fn groups_decode(
    (entry, bytes): (Entry, &[u8]),
    apps: usize,
    each: &mut dyn FnMut(u32, &[u8]),
) -> Result<usize, Refusal> {
    let count = usize_from_u32(entry.value_count);
    if count > PROGRAMS_MAX + 1 {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut last: Option<(u32, &[u8])> = None;
    for _group in 0..count {
        let app = u32_from_usize(cursor.index(apps)?);
        let length = cursor.index(NAME_BYTES_MAX + 1)?;
        let name = cursor.take(length)?;
        if last.is_some_and(|last| last >= (app, name)) {
            return Err(Refusal);
        }
        last = Some((app, name));
        each(app, name);
    }
    ended(&cursor)?;
    Ok(count)
}

/// Adds the programs a column holds to `tables`.
pub(super) fn programs_decode(
    (entry, bytes): (Entry, &[u8]),
    tables: &mut OpenTables,
) -> Result<(), Refusal> {
    let count = usize_from_u32(entry.value_count);
    if count > PROGRAMS_MAX {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    for _program in 0..count {
        let executable_name = name_decode(&mut cursor, &mut tables.program_text)?;
        let app_path = match cursor.unsigned()? {
            0 => None,
            1 => Some(name_decode(&mut cursor, &mut tables.program_text)?),
            _ => return Err(Refusal),
        };
        tables.programs.push(FileProgram {
            executable_name,
            app_path,
        });
    }
    ended(&cursor)
}

fn name_decode(cursor: &mut Cursor<'_>, text: &mut Rows<u8>) -> Result<Range<u32>, Refusal> {
    let length = cursor.index(NAME_BYTES_MAX + 1)?;
    let start = text.len();
    let end = start.strict_add(length);
    if end > PROGRAM_TEXT_BYTES_MAX {
        return Err(Refusal);
    }
    text.extend_from_slice(cursor.take(length)?);
    Ok(u32_from_usize(start)..u32_from_usize(end))
}

/// Adds the processes a column holds to `processes`, none of whose programs is past `programs`.
pub(super) fn processes_decode(
    (entry, bytes): (Entry, &[u8]),
    programs: usize,
    processes: &mut Rows<FileProcess>,
) -> Result<(), Refusal> {
    let values = usize_from_u32(entry.value_count);
    if !values.is_multiple_of(PROCESS_FIELDS) || values / PROCESS_FIELDS > PROCESS_ROWS_MAX {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut before = ProcessIdentity {
        pid: 0,
        unique_id: 0,
        pid_version: 0,
        start_awake_ns: 0,
    };
    for _process in 0..values / PROCESS_FIELDS {
        let identity = ProcessIdentity {
            pid: changed_i32(before.pid, cursor.signed()?)?,
            unique_id: before
                .unique_id
                .wrapping_add(cursor.signed()?.cast_unsigned()),
            pid_version: changed_i32(before.pid_version, cursor.signed()?)?,
            start_awake_ns: before
                .start_awake_ns
                .wrapping_add(cursor.signed()?.cast_unsigned()),
        };
        before = identity;
        let reference = usize::try_from(cursor.signed()?).map_err(|_| Refusal)?;
        if reference > programs {
            return Err(Refusal);
        }
        let program = reference.checked_sub(1).map(u32_from_usize);
        processes.push(FileProcess { identity, program });
    }
    ended(&cursor)
}

/// The value a change of `change` takes `before` to, refused where it leaves an `i32`.
fn changed_i32(before: i32, change: i64) -> Result<i32, Refusal> {
    let value = i64::from(before).checked_add(change).ok_or(Refusal)?;
    i32::try_from(value).map_err(|_| Refusal)
}

/// Adds the coalitions a column holds to `coalitions`, none with a program.
pub(super) fn coalitions_decode(
    (entry, bytes): (Entry, &[u8]),
    coalitions: &mut Vec<FileCoalition>,
) -> Result<(), Refusal> {
    let count = usize_from_u32(entry.value_count);
    if count > COALITION_ROWS_MAX {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    for _coalition in 0..count {
        coalitions.push(FileCoalition {
            id: cursor.unsigned()?,
            program: None,
        });
    }
    ended(&cursor)
}

/// Gives each of `coalitions` its program, none past `programs`.
pub(super) fn coalition_programs_decode(
    (entry, bytes): (Entry, &[u8]),
    programs: usize,
    coalitions: &mut [FileCoalition],
) -> Result<(), Refusal> {
    if usize_from_u32(entry.value_count) != coalitions.len() {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    for coalition in coalitions {
        let reference = cursor.index(programs.strict_add(1))?;
        coalition.program = reference.checked_sub(1).map(u32_from_usize);
    }
    ended(&cursor)
}

/// Hands `each` the values of one whole-Mac series, a bitmap of the seconds that hold it and its
/// value in each, by the second's place in the file.
pub(super) fn machine_decode(
    (entry, bytes): (Entry, &[u8]),
    seconds: usize,
    mut each: impl FnMut(usize, i64),
) -> Result<(), Refusal> {
    let mut cursor = Cursor::new(bytes);
    let bitmap = bitmap_decode(&mut cursor, seconds)?;
    if usize_from_u32(entry.value_count) != usize_from_u32(bitmap.count_ones()).strict_add(2) {
        return Err(Refusal);
    }
    for second in 0..seconds {
        if bitmap & 1_u128.strict_shl(u32_from_usize(second)) != 0 {
            each(second, cursor.signed()?);
        }
    }
    ended(&cursor)
}

/// Adds to `presence` the bitmap of the seconds each of `owners` owners has a row in.
pub(super) fn presence_decode(
    (entry, bytes): (Entry, &[u8]),
    owners: usize,
    seconds: usize,
    presence: &mut Vec<u128>,
) -> Result<(), Refusal> {
    if usize_from_u32(entry.value_count) != owners.strict_mul(2) {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    for _owner in 0..owners {
        presence.push(bitmap_decode(&mut cursor, seconds)?);
    }
    ended(&cursor)
}

/// Decodes a bitmap of the file's seconds, refusing a bit past them.
fn bitmap_decode(cursor: &mut Cursor<'_>, seconds: usize) -> Result<u128, Refusal> {
    let low = u128::from(cursor.unsigned()?);
    let high = u128::from(cursor.unsigned()?);
    let bitmap = low | (high << 64);
    if seconds < 128 && bitmap.strict_shr(u32_from_usize(seconds)) != 0 {
        return Err(Refusal);
    }
    Ok(bitmap)
}

/// Takes from `statuses`, one a row, the readings a column says each lacks: each row that lacks
/// any, its place as its gap from the place after the row before, a bitmap of what it lacks of
/// `readings` readings and each one's reason.
pub(super) fn absences_decode(
    (entry, bytes): (Entry, &[u8]),
    readings: usize,
    statuses: &mut [RowStatus],
) -> Result<(), Refusal> {
    let values = usize_from_u32(entry.value_count);
    let mut cursor = Cursor::new(bytes);
    let mut next = 0_usize;
    let mut read = 0_usize;
    for _row in 0..statuses.len() {
        if cursor.is_empty() {
            break;
        }
        let place = next.strict_add(cursor.index(statuses.len().strict_sub(next))?);
        let absent = cursor.unsigned()?;
        if absent == 0 || absent.strict_shr(u32_from_usize(readings)) != 0 {
            return Err(Refusal);
        }
        for reading in 0..readings {
            if absent & 1_u64.strict_shl(u32_from_usize(reading)) != 0 {
                let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
                statuses[place].withhold(reading, Absence::from_code(code).ok_or(Refusal)?);
            }
        }
        read = read
            .strict_add(2)
            .strict_add(usize_from_u32(absent.count_ones()));
        next = place.strict_add(1);
    }
    if read == values {
        ended(&cursor)
    } else {
        Err(Refusal)
    }
}

/// Gives each of `statuses` the attribution a column says it has, which holds those of the rows
/// that do not count for their App.
pub(super) fn attributions_decode(
    (entry, bytes): (Entry, &[u8]),
    statuses: &mut [RowStatus],
) -> Result<(), Refusal> {
    let pairs = usize_from_u32(entry.value_count);
    if !pairs.is_multiple_of(2) || pairs / 2 > statuses.len() {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut next = 0_usize;
    for _row in 0..pairs / 2 {
        let place = next.strict_add(cursor.index(statuses.len().strict_sub(next))?);
        next = place.strict_add(1);
        let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
        let attribution = Attribution::from_code(code).ok_or(Refusal)?;
        if attribution == Attribution::App {
            return Err(Refusal);
        }
        statuses[place].attribute(attribution);
    }
    ended(&cursor)
}

/// The values a column gives the rows that hold one reading, in the order the file stores them.
#[derive(Clone)]
pub(super) struct ReadingValues<'a> {
    cursor: Cursor<'a>,
    /// Whether each value is stored as its change from the owner's row before.
    gauge: bool,
    before: i64,
}

impl<'a> ReadingValues<'a> {
    pub(super) fn new(bytes: &'a [u8], gauge: bool) -> Self {
        Self {
            cursor: Cursor::new(bytes),
            gauge,
            before: 0,
        }
    }

    /// Starts the values of another owner.
    pub(super) fn owner(&mut self) {
        self.before = 0;
    }

    pub(super) fn next(&mut self) -> Result<i64, Refusal> {
        if !self.gauge {
            return i64::try_from(self.cursor.unsigned()?).map_err(|_| Refusal);
        }
        self.before = (self.before)
            .checked_add(self.cursor.signed()?)
            .ok_or(Refusal)?;
        Ok(self.before)
    }

    pub(super) fn end(&self) -> Result<(), Refusal> {
        ended(&self.cursor)
    }
}

/// Hands `each` the events a column holds of `processes` processes in `seconds` seconds, each with
/// its second, in the order of their seconds.
pub(super) fn events_decode(
    (entry, bytes): (Entry, &[u8]),
    processes: usize,
    seconds: usize,
    mut each: impl FnMut(usize, DecodedEvent) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let extended = match entry.form {
        FORM_SIGNED => false,
        FORM_EVENTS => true,
        _ => return Err(Refusal),
    };
    let values = usize_from_u32(entry.value_count);
    if !values.is_multiple_of(EVENT_FIELDS) || values / EVENT_FIELDS > EVENTS_MAX {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let (mut second, mut number, mut process) = (0_i64, 0_u64, 0_i64);
    for _event in 0..values / EVENT_FIELDS {
        // A second never goes back, and stays among the file's seconds.
        let second_change = cursor.signed()?;
        if second_change < 0 {
            return Err(Refusal);
        }
        second = second.checked_add(second_change).ok_or(Refusal)?;
        number = number.wrapping_add(cursor.signed()?.cast_unsigned());
        process = process.checked_add(cursor.signed()?).ok_or(Refusal)?;
        let mut event = DecodedEvent {
            exit: None,
            number,
            process: u32_from_usize(index_in(process, processes)?),
            kind: u8::try_from(cursor.signed()?).map_err(|_| Refusal)?,
            coalition: cursor.signed()?.cast_unsigned(),
            noticed: u8::try_from(cursor.signed()?).map_err(|_| Refusal)?,
        };
        if event.kind == EXIT_WITH_EVIDENCE {
            if !extended {
                return Err(Refusal);
            }
            event.kind = 3;
            event.exit = Some(ExitEvidence::read(&mut cursor)?);
        } else if !matches!(event.kind, 1..=3) {
            return Err(Refusal);
        }
        each(index_in(second, seconds)?, event)?;
    }
    ended(&cursor)
}

/// `value` as an index below `count`, refused where it is not one.
fn index_in(value: i64, count: usize) -> Result<usize, Refusal> {
    let index = usize::try_from(value).map_err(|_| Refusal)?;
    if index < count {
        Ok(index)
    } else {
        Err(Refusal)
    }
}

/// The bits of a member's status: three for its span, then two for each measure, then one for a
/// coalition.
const SPAN_BITS: u32 = 3;
const COALITION_BIT: u32 = 23;
const _: () = assert!(3 + 2 * MEASURES_LATER == 23);
const _: () = assert!(SPANS <= 8);

/// Reads into `members` the members a column gives each process group: each process or coalition,
/// its App, its group and how many seconds it had, then each second and its status there. `spans`
/// gives the span each second lies in.
pub(super) fn members_decode(
    (entry, bytes): (Entry, &[u8]),
    groups: usize,
    spans: &[usize],
    members: &mut GroupMembers,
) -> Result<(), Refusal> {
    let seconds = spans.len();
    members.clear(groups, seconds);
    let rows = usize_from_u32(entry.value_count);
    if entry.form != FORM_NAMES || rows > MEMBER_ROWS_MAX {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut read = 0_usize;
    while read < rows {
        cursor.index(PROGRAMS_MAX + 1)?;
        let group = cursor.index(groups)?;
        let count = cursor.index(seconds.strict_add(1))?;
        if count == 0 || count > rows.strict_sub(read) {
            return Err(Refusal);
        }
        read = read.strict_add(count);
        for _ in 0..count {
            let second = cursor.index(seconds)?;
            let status = cursor.unsigned_u32()?;
            let coalition = status.strict_shr(COALITION_BIT);
            let span = usize_from_u32(status & 7);
            if coalition > 1 || spans[second] != span {
                return Err(Refusal);
            }
            let withheld =
                (status & 1_u32.strict_shl(COALITION_BIT).strict_sub(1)).strict_shr(SPAN_BITS);
            members.member_add((group, second), coalition == 1, withheld)?;
        }
    }
    members.members_added();
    ended(&cursor)
}

/// Hands `each` what each group of the rows `rows` read under measure `measure` in each second it
/// had a member in, from the column of the measure's seconds of every group of `members`: for each
/// group a bitmap of those seconds, then in each its known and unknown members and, where any is
/// known, their sum's change from the last such second's. `baseline` says which seconds follow no
/// tick, where the members column has no counter as known.
pub(super) fn group_seconds_decode(
    (entry, bytes): (Entry, &[u8]),
    members: &GroupMembers,
    (measure, rows): (usize, Range<usize>),
    baseline: impl Fn(usize) -> bool,
    mut each: impl FnMut(usize, usize, &Observed) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let mut cursor = Cursor::new(bytes);
    let mut read = 0_usize;
    let mut under = members.under(measure, 0);
    let counter = MEASURES[measure].kind == Kind::Counter;
    for group in 0..rows.end {
        let present = bitmap_decode(&mut cursor, members.seconds())?;
        read = read.strict_add(2);
        let mut before = 0_i64;
        for second in 0..members.seconds() {
            let mut one = under.next()?;
            if present & 1_u128.strict_shl(u32_from_usize(second)) == 0 {
                if one.has_member() {
                    return Err(Refusal);
                }
                continue;
            }
            let known = cursor.unsigned_u32()?;
            let unknown = cursor.unsigned_u32()?;
            read = read.strict_add(2);
            let total = u64::from(known).strict_add(u64::from(unknown));
            if total == 0 || total > u64_from_usize(SECOND_MEMBERS_MAX) {
                return Err(Refusal);
            }
            let mut known_sum = 0_i64;
            if known > 0 {
                known_sum = before.checked_add(cursor.signed()?).ok_or(Refusal)?;
                if known_sum.unsigned_abs() > MINUTE_SUM_MAX {
                    return Err(Refusal);
                }
                before = known_sum;
                read = read.strict_add(1);
            }
            let listed = one.second;
            let measured = if counter && baseline(second) {
                0
            } else {
                known
            };
            if u64::from(listed.known).strict_add(u64::from(listed.unknown)) != total
                || listed.known != measured
            {
                return Err(Refusal);
            }
            one.second = AppSecond {
                known_sum,
                known,
                unknown,
            };
            if group >= rows.start {
                each(group, second, &one)?;
            }
        }
    }
    if rows.end < members.groups() {
        return Ok(());
    }
    if usize_from_u32(entry.value_count) != read {
        return Err(Refusal);
    }
    ended(&cursor)
}

fn ended(cursor: &Cursor<'_>) -> Result<(), Refusal> {
    if cursor.is_empty() {
        Ok(())
    } else {
        Err(Refusal)
    }
}
