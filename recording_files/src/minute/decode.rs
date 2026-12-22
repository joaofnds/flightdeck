//! Reads a minute file back: its header, any one column, its summaries, or the whole minute as
//! the open file held it. Every count, index and offset taken from the file is checked against
//! the file and against the other columns before it is used.
//!
//! Each table and summary column has one decoder over its bytes, which a page's reader calls to
//! gather what it draws and a build calls to merge a minute into an hour without allocating. A
//! build checks a whole column before it merges any of it, so a column that fails its checks
//! adds nothing.
use std::ops::Range;

use super::hour_members::{self, HourMembers};
use super::ids::{self, Column};
use super::members::SelectedStatuses;
use super::{MINUTE_MAGIC, SECONDS_BITMAP_WORDS, SPANS, SpanTotals};
use crate::apps::KeyKind;
use crate::bounds::{
    COLUMN_BYTES_MAX, FACTS_BYTES_MAX, MINUTE_SUM_MAX, NAME_BYTES_MAX, PROGRAMS_MAX,
    SECOND_MEMBERS_MAX, SECONDS_MAX,
};
use crate::column::{CheckedColumns, ColumnFile, Entry};
use crate::compression::Decompressor;
use crate::convert::u64_from_usize;
use crate::read::Evidence;
use crate::read_at::ReadAt;
use crate::second::{MachineValue, Series};
use crate::summary::{
    AppSecond, AppSummary, Name, SeriesSummary, Summarized, app_summary_decode,
    series_summary_check, series_summary_decode,
};
use crate::varint::Cursor;
use crate::{ReadError, Refusal};

/// A minute file's header fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MinuteHeader {
    pub run: [u8; 16],
    pub part: u32,
    pub wall_minute: u64,
    pub boot: u128,
    pub retention_offset_ns: i64,
    pub stamp: u64,
    pub facts: Vec<u8>,
    pub seconds: usize,
    /// The six ten-second spans' totals, then the minute's.
    pub spans: [SpanTotals; SPANS + 1],
}

/// A minute file whose header a reader has checked, and the buffers it reads columns through.
pub struct MinuteFile {
    pub(super) columns: ColumnFile,
    pub(super) header: MinuteHeader,
    hour: Vec<HourInput>,
    source_index: Option<usize>,
    decompressor: Decompressor,
    stored: Vec<u8>,
    output: Vec<u8>,
    /// The buffers a whole read places a minute's rows through, held across files so a read of
    /// minute after minute allocates nothing for one no larger than one it read.
    pub(super) placement: PlacementBuffers,
    members: Vec<[Evidence; SPANS]>,
    hour_members: HourMembers,
}

/// One slot per minute of an ordinary hour. Extra parts and headers larger than
/// the slot cost another read, never another allocation.
struct HourInput {
    columns: CheckedColumns,
    header: MinuteHeader,
    kept: bool,
}

const HOUR_INPUTS_KEPT: usize = 60;
const _: () = assert!(
    HOUR_INPUTS_KEPT * (size_of::<HourInput>() + CheckedColumns::BYTES + FACTS_BYTES_MAX)
        <= 8 * 1_024 * 1_024
);

/// What a whole read of a minute file holds while it places the file's rows by second.
#[derive(Default)]
pub(super) struct PlacementBuffers {
    /// Each owner row's place in the decoded file, in the order the file stores the rows.
    pub(super) rows: Vec<u32>,
    /// The whole-Mac series the file has a column of.
    pub(super) series: Vec<Series>,
    /// Each whole-Mac value with its second's index, in the order the file stores them.
    pub(super) machine: Vec<(u32, MachineValue)>,
}

impl MinuteFile {
    /// Reads and checks the prefix and header of a minute file.
    pub fn read(source: &(impl ReadAt + ?Sized)) -> Result<Self, ReadError> {
        let mut file = Self {
            columns: ColumnFile::new(),
            header: MinuteHeader::default(),
            hour: Vec::new(),
            source_index: None,
            decompressor: Decompressor::new(),
            stored: Vec::new(),
            output: Vec::new(),
            placement: PlacementBuffers::default(),
            members: Vec::new(),
            hour_members: HourMembers::default(),
        };
        file.reread(source)?;
        Ok(file)
    }

    /// A reader whose header and column buffers hold any minute file within the format's
    /// bounds, so a build that reads minute file after minute file through it allocates nothing.
    /// Its buffers for placing a whole read's rows grow to the largest file it places, since a
    /// build places none.
    #[must_use]
    pub fn with_room() -> Self {
        Self {
            stored: Vec::with_capacity(COLUMN_BYTES_MAX),
            output: Vec::with_capacity(COLUMN_BYTES_MAX),
            members: Vec::with_capacity(PROGRAMS_MAX + 1),
            ..Self::with_header_room()
        }
    }

    /// Enough for recovery to check a header and walk its directory without decoding rows.
    pub(crate) fn with_header_room() -> Self {
        Self {
            columns: ColumnFile::new(),
            hour: Vec::new(),
            source_index: None,
            header: MinuteHeader {
                facts: Vec::with_capacity(FACTS_BYTES_MAX),
                ..MinuteHeader::default()
            },
            decompressor: Decompressor::new(),
            stored: Vec::new(),
            output: Vec::new(),
            placement: PlacementBuffers::default(),
            members: Vec::new(),
            hour_members: HourMembers::default(),
        }
    }

    pub(crate) fn for_hour() -> Self {
        Self {
            hour_members: HourMembers::new(),
            hour: (0..HOUR_INPUTS_KEPT)
                .map(|_| HourInput {
                    columns: CheckedColumns::new(),
                    header: MinuteHeader {
                        facts: Vec::with_capacity(FACTS_BYTES_MAX),
                        ..MinuteHeader::default()
                    },
                    kept: false,
                })
                .collect(),
            ..Self::with_room()
        }
    }

    /// Source positions name immutable files only within the same build.
    pub(crate) fn reset_hour(&mut self) {
        self.return_header();
        for input in &mut self.hour {
            input.kept = false;
        }
        self.hour_members.clear();
    }

    pub(crate) fn read_input(
        &mut self,
        index: usize,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<(), ReadError> {
        self.return_header();
        if let Some(input) = self.hour.get_mut(index)
            && input.kept
        {
            input.columns.exchange(&mut self.columns);
            std::mem::swap(&mut input.header, &mut self.header);
        } else {
            self.reread(source)?;
            if let Some(input) = self.hour.get_mut(index) {
                input.kept = input.columns.keep(&self.columns);
                if input.kept {
                    input.columns.exchange(&mut self.columns);
                }
            }
        }
        self.source_index = Some(index);
        Ok(())
    }

    /// Put the active input back in its slot, restoring the reader's full header room.
    fn return_header(&mut self) {
        if let Some(index) = self.source_index.take()
            && let Some(input) = self.hour.get_mut(index)
            && input.kept
        {
            input.columns.exchange(&mut self.columns);
            std::mem::swap(&mut input.header, &mut self.header);
        }
    }

    /// Reads and checks the prefix and header of another minute file into this reader.
    pub fn reread(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<(), ReadError> {
        self.return_header();
        self.columns.read(source, MINUTE_MAGIC)?;
        header_decode(self.columns.fields(), &mut self.header).map_err(ReadError::from)
    }

    /// The file's fields and directory, as the last read checked them.
    #[must_use]
    pub fn columns(&self) -> &ColumnFile {
        &self.columns
    }

    /// The file's header, as the last read checked it.
    #[must_use]
    pub fn header(&self) -> &MinuteHeader {
        &self.header
    }

    /// Reads the columns `ids` names in as few reads as lie between them, so the columns read
    /// after it take no read of their own.
    pub fn load(&mut self, source: &(impl ReadAt + ?Sized), ids: &[u64]) -> Result<(), ReadError> {
        self.columns.load(source, ids)
    }

    /// The decompressed bytes of column `id` and its entry.
    pub fn column(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        id: u64,
    ) -> Result<(Entry, &[u8]), ReadError> {
        let entry = *self.columns.entry(id).ok_or(Refusal)?;
        self.columns.column_read(
            source,
            &entry,
            &mut self.decompressor,
            &mut self.stored,
            &mut self.output,
        )?;
        Ok((entry, &self.output))
    }

    /// What the file's whole-Mac summary columns summarize that this build knows, in the order
    /// of their columns: each reading, then each line.
    pub fn summarized(&self) -> impl Iterator<Item = Summarized> + '_ {
        self.columns
            .entries()
            .iter()
            .filter_map(|entry| match ids::column_of(entry.id)? {
                Column::MachineSummary { reading } => Summarized::reading(reading),
                Column::LineSummary { code } => Summarized::line(code),
                _ => None,
            })
    }

    /// The summaries of each instance of the reading or line `summarized`: its instance and its
    /// six spans. One the file holds no column of has none, since no second of the minute read
    /// the reading or drew the line, as on a Mac with no battery, or where a source failed every
    /// second of the minute.
    pub fn summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        summarized: Summarized,
    ) -> Result<Vec<(u32, [SeriesSummary; SPANS])>, ReadError> {
        let seconds = self.header.seconds;
        let Some((entry, bytes)) = self.summary_column(source, summarized)? else {
            return Ok(Vec::new());
        };
        Ok(summaries_gathered(bytes, &entry, seconds, summarized)?)
    }

    /// Hands `each` the summary of each instance of the reading or line `summarized` over each
    /// span, once the whole column has passed its checks, and nothing for one the file holds no
    /// column of.
    pub fn summaries_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        summarized: Summarized,
        mut each: impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), ReadError> {
        let seconds = self.header.seconds;
        let Some((entry, bytes)) = self.summary_column(source, summarized)? else {
            return Ok(());
        };
        summaries_decode(bytes, &entry, seconds, summarized, &mut |_, _, _| {})?;
        summaries_decode(bytes, &entry, seconds, summarized, &mut each).map_err(ReadError::from)
    }

    /// The decompressed summary column of `summarized` and its entry, or none where the file
    /// holds no column of it.
    fn summary_column(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        summarized: Summarized,
    ) -> Result<Option<(Entry, &[u8])>, ReadError> {
        let id = if summarized.is_line() {
            ids::line_summary(summarized.code())
        } else {
            ids::machine_summary(summarized.code())
        };
        if self.columns.entry(id).is_none() {
            return Ok(None);
        }
        self.column(source, id).map(Some)
    }

    /// The summaries of measure `measure` for each App of the file, or each process group, in
    /// table order, none for a span the App had no member in.
    pub fn app_summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (measure, groups): (usize, bool),
        owners: usize,
    ) -> Result<Vec<[Option<AppSummary>; SPANS]>, ReadError> {
        let mut summaries = vec![[None; SPANS]; owners.min(PROGRAMS_MAX + 1)];
        self.app_summaries_rows(
            source,
            (measure, groups),
            owners,
            0..owners,
            |owner, span, summary| {
                summaries[owner][span] = Some(*summary);
            },
        )?;
        Ok(summaries)
    }

    /// Checks measure `measure` of the `owners` Apps, or process groups, the whole column.
    pub fn app_summaries_check(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (measure, groups): (usize, bool),
        owners: usize,
    ) -> Result<(), ReadError> {
        self.app_summaries_rows(source, (measure, groups), owners, 0..owners, |_, _, _| {})
    }

    /// Hands `each` the summary of measure `measure` of each App, or process group, of the rows
    /// `rows` of the `owners` there are, over each span it had a member in, as it decodes each.
    /// It decodes no row past them, so it checks only the column's CRC32C and those rows, and a
    /// build either checks the column first or stages all rows until this call succeeds.
    pub fn app_summaries_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (measure, groups): (usize, bool),
        owners: usize,
        rows: Range<usize>,
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        self.selected_summaries_rows(source, (measure, groups), owners, rows, None, each)
    }

    /// Share a checked selection only across measures of these rows in this file.
    pub(crate) fn selected_summaries_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (measure, groups): (usize, bool),
        owners: usize,
        rows: Range<usize>,
        selected: Option<&mut SelectedStatuses>,
        mut each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        if owners > PROGRAMS_MAX + 1 || rows.start > rows.end || rows.end > owners {
            return Err(ReadError::Refused);
        }
        if let Some(selected) = selected {
            let statuses = selected.gather(self, source, groups, &rows, owners)?;
            self.members.clear();
            self.members
                .resize(rows.len(), [Evidence::default(); SPANS]);
            for &(row, _, status) in statuses {
                if let Some(member) = status.member(measure) {
                    member.add(&mut self.members[usize::from(row)][status.span()]);
                }
            }
        } else {
            self.count_members(source, (measure, groups), owners, &rows)?;
        }
        let read = OwnerRows {
            owners,
            rows,
            seconds: self.header.seconds,
        };
        let id = app_summary_id(measure, groups);
        let entry = *self.columns.entry(id).ok_or(Refusal)?;
        self.columns.column_read(
            source,
            &entry,
            &mut self.decompressor,
            &mut self.stored,
            &mut self.output,
        )?;
        owners_decode(&self.output, &entry, read, &self.members, &mut each)?;
        Ok(())
    }

    fn count_members(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (measure, groups): (usize, bool),
        owners: usize,
        rows: &Range<usize>,
    ) -> Result<(), ReadError> {
        if let Some(index) = self.source_index {
            let mut hour = std::mem::take(&mut self.hour_members);
            let counted = hour
                .count(self, source, index, (measure, groups), owners)
                .map(|table| {
                    if let Some(table) = table {
                        self.members.clear();
                        self.members
                            .extend(table[rows.clone()].iter().map(hour_members::expanded));
                    }
                    table.is_some()
                });
            self.hour_members = hour;
            if counted? {
                return Ok(());
            }
        }
        let mut counts = std::mem::take(&mut self.members);
        counts.clear();
        counts.resize(rows.len(), [Evidence::default(); SPANS]);
        let counted = self.members(
            source,
            (measure, groups),
            owners,
            |owner, _, span, member| {
                if rows.contains(&owner) {
                    member.add(&mut counts[owner.strict_sub(rows.start)][span]);
                }
            },
        );
        self.members = counts;
        counted
    }

    /// Hands `each` each second, with its index in the file's seconds, in which a process group
    /// of the rows `rows` of the `groups` there are had a member, under measure `measure`, once
    /// the rows up to the last of them have passed their checks. It decodes no row past them, so
    /// it checks only the column's CRC32C and those rows.
    pub fn group_seconds_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        measure: usize,
        groups: usize,
        rows: Range<usize>,
        mut each: impl FnMut(usize, usize, AppSecond),
    ) -> Result<(), ReadError> {
        let id = ids::group_seconds(measure);
        let seconds = self.header.seconds;
        let (entry, bytes) = self.column(source, id)?;
        let read = OwnerRows {
            owners: groups,
            rows,
            seconds,
        };
        group_seconds_decode(bytes, &entry, read.clone(), &mut |_, _, _| {})?;
        group_seconds_decode(bytes, &entry, read, &mut each)?;
        Ok(())
    }

    /// The file's Apps, each its key's kind and bytes, in table order.
    pub fn apps(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<Vec<(KeyKind, Vec<u8>)>, ReadError> {
        let (entry, bytes) = self.column(source, ids::APPS)?;
        let mut apps = Vec::new();
        apps_decode(bytes, &entry, &mut |kind, key| {
            apps.push((kind, key.to_vec()));
        })?;
        Ok(apps)
    }

    /// Hands `each` the file's Apps in table order, once the whole table has passed its checks,
    /// and returns how many there are.
    pub fn apps_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        mut each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, ReadError> {
        let (entry, bytes) = self.column(source, ids::APPS)?;
        apps_decode(bytes, &entry, &mut |_, _| {})?;
        apps_decode(bytes, &entry, &mut each).map_err(ReadError::from)
    }

    /// The file's process groups, each its App's index and its executable's name, in table
    /// order.
    pub fn groups(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        apps: usize,
    ) -> Result<Vec<(u32, Vec<u8>)>, ReadError> {
        let (entry, bytes) = self.column(source, ids::GROUPS)?;
        let mut groups = Vec::new();
        groups_decode(bytes, &entry, apps, &mut |app, name| {
            groups.push((app, name.to_vec()));
        })?;
        Ok(groups)
    }

    /// Hands `each` the file's process groups in table order, once the whole table has passed
    /// its checks, and returns how many there are.
    pub fn groups_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        apps: usize,
        mut each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, ReadError> {
        let (entry, bytes) = self.column(source, ids::GROUPS)?;
        groups_decode(bytes, &entry, apps, &mut |_, _| {})?;
        groups_decode(bytes, &entry, apps, &mut each).map_err(ReadError::from)
    }
}

fn app_summary_id(measure: usize, groups: bool) -> u64 {
    if groups {
        ids::group_summary(measure)
    } else {
        ids::app_summary(measure)
    }
}

/// Each instance of a summary column of `summarized` in a file of `seconds` seconds, with its
/// six spans.
fn summaries_gathered(
    bytes: &[u8],
    entry: &Entry,
    seconds: usize,
    summarized: Summarized,
) -> Result<Vec<(u32, [SeriesSummary; SPANS])>, Refusal> {
    let mut summaries: Vec<(u32, [SeriesSummary; SPANS])> = Vec::new();
    summaries_decode(
        bytes,
        entry,
        seconds,
        summarized,
        &mut |instance, span, summary| match summaries.last_mut() {
            Some(last) if last.0 == instance => last.1[span] = *summary,
            Some(_) | None => {
                let mut spans = [SeriesSummary::default(); SPANS];
                spans[span] = *summary;
                summaries.push((instance, spans));
            }
        },
    )?;
    Ok(summaries)
}

/// Decodes a summary column of `summarized` in a file of `seconds` seconds: each instance, in
/// rising order, then its six spans.
fn summaries_decode(
    bytes: &[u8],
    entry: &Entry,
    seconds: usize,
    summarized: Summarized,
    each: &mut impl FnMut(u32, usize, &SeriesSummary),
) -> Result<(), Refusal> {
    let (kind, instances_max) = summarized.shape();
    let mut cursor = Cursor::new(bytes);
    let mut read = 0_usize;
    let mut last = None;
    for _instance in 0..instances_max {
        if cursor.is_empty() {
            break;
        }
        let instance = cursor.unsigned_u32()?;
        if last.is_some_and(|last| instance <= last) || !summarized.has(instance) {
            return Err(Refusal);
        }
        last = Some(instance);
        read = read.strict_add(1);
        for span in 0..SPANS {
            let (summary, count) = series_summary_decode(&mut cursor)?;
            summary_check(&summary, span, seconds)?;
            series_summary_check(kind, &summary)?;
            each(instance, span, &summary);
            read = read.strict_add(count);
        }
    }
    if !cursor.is_empty() {
        return Err(Refusal);
    }
    values_counted(read, entry)
}

/// The rows `rows` a decode of a column of `owners` Apps' or process groups' summaries or seconds
/// hands on, in a file of `seconds` seconds.
#[derive(Clone)]
struct OwnerRows {
    owners: usize,
    rows: Range<usize>,
    seconds: usize,
}

/// Decodes a column of App or process group summaries of `owners` owners in a file of `seconds`
/// seconds: for each owner and span a flag and, where set, its summary.
fn owners_decode(
    bytes: &[u8],
    entry: &Entry,
    read: OwnerRows,
    counts: &[[Evidence; SPANS]],
    each: &mut impl FnMut(usize, usize, &AppSummary),
) -> Result<(), Refusal> {
    let OwnerRows {
        owners,
        rows,
        seconds,
    } = read;
    if owners > PROGRAMS_MAX + 1 || rows.start > rows.end || rows.end > owners {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut read = 0_usize;
    for owner in 0..rows.end {
        for span in 0..SPANS {
            read = read.strict_add(1);
            let evidence = owner.checked_sub(rows.start).map(|row| counts[row][span]);
            match cursor.unsigned()? {
                0 if evidence.is_some_and(|count| count != Evidence::default()) => {
                    return Err(Refusal);
                }
                0 => {}
                1 => {
                    let (mut summary, count) = app_summary_decode(&mut cursor)?;
                    summary.check(MINUTE_SUM_MAX)?;
                    if let Some(high) = summary.high {
                        name_check(high.name, span, seconds)?;
                    }
                    if let Some(counts) = evidence {
                        summary.evidence = counts;
                        summary.check_evidence()?;
                        each(owner, span, &summary);
                    }
                    read = read.strict_add(count);
                }
                _ => return Err(Refusal),
            }
        }
    }
    if rows.end < owners {
        return Ok(());
    }
    if !cursor.is_empty() {
        return Err(Refusal);
    }
    values_counted(read, entry)
}

/// Decodes a column of the seconds of `owners` process groups in a file of `seconds` seconds, up
/// to the last of the rows `rows`, handing `each` those rows': for each group, its
/// bitmap of the seconds it had a member in, as two varints, then for each of those its known and
/// unknown members and, where any is known, its known sum's change from the last such second's.
fn group_seconds_decode(
    bytes: &[u8],
    entry: &Entry,
    read: OwnerRows,
    each: &mut impl FnMut(usize, usize, AppSecond),
) -> Result<(), Refusal> {
    let OwnerRows {
        owners,
        rows,
        seconds,
    } = read;
    if owners > PROGRAMS_MAX + 1 || rows.start > rows.end || rows.end > owners {
        return Err(Refusal);
    }
    if seconds > SECONDS_MAX {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut read = 0_usize;
    for owner in 0..rows.end {
        let mut present = [0_u64; SECONDS_BITMAP_WORDS];
        for word in &mut present {
            *word = cursor.unsigned()?;
        }
        read = read.strict_add(SECONDS_BITMAP_WORDS);
        let mut before = 0_i64;
        for second in 0..SECONDS_BITMAP_WORDS * 64 {
            if present[second / 64] & (1 << (second % 64)) == 0 {
                continue;
            }
            if second >= seconds {
                return Err(Refusal);
            }
            let known = cursor.unsigned_u32()?;
            let unknown = cursor.unsigned_u32()?;
            read = read.strict_add(2);
            let members = u64::from(known).strict_add(u64::from(unknown));
            if members == 0 || members > u64_from_usize(SECOND_MEMBERS_MAX) {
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
            if owner >= rows.start {
                each(
                    owner,
                    second,
                    AppSecond {
                        known_sum,
                        known,
                        unknown,
                    },
                );
            }
        }
    }
    if rows.end < owners {
        return Ok(());
    }
    if !cursor.is_empty() {
        return Err(Refusal);
    }
    values_counted(read, entry)
}

/// Decodes an App table: each App's key kind and bytes, the keys strictly increasing.
fn apps_decode(
    bytes: &[u8],
    entry: &Entry,
    each: &mut impl FnMut(KeyKind, &[u8]),
) -> Result<usize, Refusal> {
    let count = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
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
    if cursor.is_empty() {
        Ok(count)
    } else {
        Err(Refusal)
    }
}

/// Decodes a process group table of a file of `apps` Apps: each group's App and executable
/// name, the pairs strictly increasing.
fn groups_decode(
    bytes: &[u8],
    entry: &Entry,
    apps: usize,
    each: &mut impl FnMut(u32, &[u8]),
) -> Result<usize, Refusal> {
    let count = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
    if count > PROGRAMS_MAX + 1 {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut last: Option<(u32, &[u8])> = None;
    for _group in 0..count {
        let app = u32::try_from(cursor.index(apps)?).map_err(|_| Refusal)?;
        let length = cursor.index(NAME_BYTES_MAX + 1)?;
        let name = cursor.take(length)?;
        if last.is_some_and(|last| last >= (app, name)) {
            return Err(Refusal);
        }
        last = Some((app, name));
        each(app, name);
    }
    if cursor.is_empty() {
        Ok(count)
    } else {
        Err(Refusal)
    }
}

/// Checks that a column held exactly the values its entry counts.
fn values_counted(read: usize, entry: &Entry) -> Result<(), Refusal> {
    if usize::try_from(entry.value_count) == Ok(read) {
        Ok(())
    } else {
        Err(Refusal)
    }
}

fn summary_check(summary: &SeriesSummary, span: usize, seconds: usize) -> Result<(), Refusal> {
    for named in [summary.first, summary.high].into_iter().flatten() {
        name_check(named.name, span, seconds)?;
    }
    Ok(())
}

/// Checks a kept reading's name against a ten-second span of a minute: its offset within the
/// span and its run the file's own.
fn name_check(name: Name, span: usize, seconds: usize) -> Result<(), Refusal> {
    let in_span = usize::try_from(name.offset / 10) == Ok(span);
    if name.offset < 60 && in_span && name.run == 0 && seconds > 0 {
        Ok(())
    } else {
        Err(Refusal)
    }
}

/// Decodes and checks a minute file's header fields into `header`, reusing its facts' room.
fn header_decode(fields: &[u8], header: &mut MinuteHeader) -> Result<(), Refusal> {
    let mut cursor = Cursor::new(fields);
    let mut run = [0; 16];
    run.copy_from_slice(cursor.take(16)?);
    let part = cursor.unsigned_u32()?;
    let wall_minute = cursor.unsigned()?;
    let boot = crate::open_file::boot_of(cursor.take(16)?);
    let retention_offset_ns = cursor.signed()?;
    let stamp = cursor.unsigned()?;
    let facts_length = cursor.index(FACTS_BYTES_MAX + 1)?;
    let facts = cursor.take(facts_length)?;
    let seconds = cursor.index(SECONDS_MAX + 1)?;
    let mut spans = [SpanTotals::default(); SPANS + 1];
    for span in &mut spans {
        span.seconds = cursor.unsigned()?;
        span.elapsed_ns = cursor.unsigned()?;
    }
    let seconds_count = u64::try_from(seconds).map_err(|_| Refusal)?;
    if !cursor.is_empty() || seconds == 0 || spans[SPANS].seconds != seconds_count {
        return Err(Refusal);
    }
    let within = spans
        .iter()
        .all(|span| span.seconds <= seconds_count && span.elapsed_ns <= MINUTE_SUM_MAX);
    if !within || wall_minute.checked_mul(60_000_000_000).is_none() {
        return Err(Refusal);
    }
    let in_spans = spans[..SPANS]
        .iter()
        .try_fold(SpanTotals::default(), |sum, span| {
            Some(SpanTotals {
                seconds: sum.seconds.checked_add(span.seconds)?,
                elapsed_ns: sum.elapsed_ns.checked_add(span.elapsed_ns)?,
            })
        });
    if in_spans != Some(spans[SPANS]) {
        return Err(Refusal);
    }
    header.run = run;
    header.part = part;
    header.wall_minute = wall_minute;
    header.boot = boot;
    header.retention_offset_ns = retention_offset_ns;
    header.stamp = stamp;
    header.facts.clear();
    header.facts.extend_from_slice(facts);
    header.seconds = seconds;
    header.spans = spans;
    Ok(())
}
