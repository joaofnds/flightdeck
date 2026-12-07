//! Reads a minute file back: its header, any one column, its summaries, or the whole minute as
//! the open file held it. Every count, index and offset taken from the file is checked against
//! the file and against the other columns before it is used.
//!
//! Each table and summary column has one decoder over its bytes, which a page's reader calls to
//! gather what it draws and a build calls to merge a minute into an hour without allocating. A
//! build checks a whole column before it merges any of it, so a column that fails its checks
//! adds nothing.
use std::ops::Range;

use super::{MINUTE_MAGIC, SECONDS_BITMAP_WORDS, SPANS, SpanTotals, ids};
use crate::apps::KeyKind;
use crate::bounds::{
    COLUMN_BYTES_MAX, FACTS_BYTES_MAX, MINUTE_SUM_MAX, NAME_BYTES_MAX, PROGRAMS_MAX,
    SECOND_PROCESSES_MAX, SECONDS_MAX,
};
use crate::column::{ColumnFile, Entry};
use crate::compression::Decompressor;
use crate::convert::{u64_from_usize, usize_from_u32};
use crate::lines::{LINE_INSTANCES_MAX, Line};
use crate::machine::{Kind, instances_max, machine_reading};
use crate::read_at::ReadAt;
use crate::summary::{
    AppSecond, AppSummary, Name, SeriesSummary, app_summary_decode, series_summary_check,
    series_summary_decode,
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
    decompressor: Decompressor,
    stored: Vec<u8>,
    output: Vec<u8>,
}

impl MinuteFile {
    /// Reads and checks the prefix and header of a minute file.
    pub fn read(source: &(impl ReadAt + ?Sized)) -> Result<Self, ReadError> {
        let mut file = Self {
            columns: ColumnFile::new(),
            header: MinuteHeader::default(),
            decompressor: Decompressor::new(),
            stored: Vec::new(),
            output: Vec::new(),
        };
        file.reread(source)?;
        Ok(file)
    }

    /// A reader whose buffers hold any minute file within the format's bounds, so a build
    /// that reads minute file after minute file through it allocates nothing.
    #[must_use]
    pub fn with_room() -> Self {
        Self {
            columns: ColumnFile::new(),
            header: MinuteHeader {
                facts: Vec::with_capacity(FACTS_BYTES_MAX),
                ..MinuteHeader::default()
            },
            decompressor: Decompressor::new(),
            stored: Vec::with_capacity(COLUMN_BYTES_MAX),
            output: Vec::with_capacity(COLUMN_BYTES_MAX),
        }
    }

    /// Reads and checks the prefix and header of another minute file into this reader.
    pub fn reread(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<(), ReadError> {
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

    /// The whole-Mac readings the file summarizes that this build knows, in the order of their
    /// codes.
    pub fn machine_codes(&self) -> impl Iterator<Item = u16> + '_ {
        let summaries = ids::machine_summary(ids::TEN_SECONDS, 0);
        self.columns
            .entries()
            .iter()
            .filter(move |entry| entry.id & !0xFFFF == summaries)
            .filter_map(|entry| u16::try_from(entry.id & 0xFFFF).ok())
            .filter(|&code| machine_reading(code).is_some())
    }

    /// The summaries of each instance of whole-Mac reading `code`: its instance and its six
    /// spans. A reading the file holds no column of has none, since no second of the minute read
    /// it.
    pub fn machine_summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        code: u16,
    ) -> Result<Vec<(u32, [SeriesSummary; SPANS])>, ReadError> {
        let seconds = self.header.seconds;
        let Some((entry, bytes)) = self.machine_column(source, code)? else {
            return Ok(Vec::new());
        };
        let shape = machine_shape(code)?;
        Ok(summaries_gathered(bytes, &entry, seconds, &shape)?)
    }

    /// Hands `each` the summary of each instance of whole-Mac reading `code` over each span,
    /// once the whole column has passed its checks, and nothing for a reading the file holds no
    /// column of.
    pub fn machine_summaries_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        code: u16,
        mut each: impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), ReadError> {
        let seconds = self.header.seconds;
        let Some((entry, bytes)) = self.machine_column(source, code)? else {
            return Ok(());
        };
        let shape = machine_shape(code)?;
        summaries_decode(bytes, &entry, seconds, &shape, &mut |_, _, _| {})?;
        summaries_decode(bytes, &entry, seconds, &shape, &mut each).map_err(ReadError::from)
    }

    /// The decompressed summary column of whole-Mac reading `code` and its entry, or none where
    /// the file holds no column of it. A minute holds a reading's column only where a second of
    /// it read the reading, so its absence is no damage: the battery is read once a minute, and
    /// a source can fail every second of a minute.
    fn machine_column(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        code: u16,
    ) -> Result<Option<(Entry, &[u8])>, ReadError> {
        self.summary_column(source, ids::machine_summary(ids::TEN_SECONDS, code))
    }

    /// The summaries of each instance of line `code` of `crate::lines`: its instance and its
    /// six spans. A line the file holds no column of has none, since no second of the minute
    /// drew it.
    pub fn line_summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        code: u16,
    ) -> Result<Vec<(u32, [SeriesSummary; SPANS])>, ReadError> {
        let seconds = self.header.seconds;
        let id = ids::line_summary(ids::TEN_SECONDS, code);
        let Some((entry, bytes)) = self.summary_column(source, id)? else {
            return Ok(Vec::new());
        };
        Ok(summaries_gathered(
            bytes,
            &entry,
            seconds,
            &line_shape(code),
        )?)
    }

    /// The decompressed summary column `id` and its entry, or none where the file holds no
    /// column of that id.
    fn summary_column(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        id: u64,
    ) -> Result<Option<(Entry, &[u8])>, ReadError> {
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
        let seconds = self.header.seconds;
        let (entry, bytes) = self.column(source, app_summary_id(measure, groups))?;
        let mut summaries = vec![[None; SPANS]; owners.min(PROGRAMS_MAX + 1)];
        let read = OwnerRows {
            owners,
            rows: 0..owners,
            seconds,
        };
        owners_decode(bytes, &entry, read, &mut |owner, span, summary| {
            summaries[owner][span] = Some(*summary);
        })?;
        Ok(summaries)
    }

    /// Checks measure `measure` of the `owners` Apps, or process groups, the whole column.
    pub fn app_summaries_check(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (measure, groups): (usize, bool),
        owners: usize,
    ) -> Result<(), ReadError> {
        let seconds = self.header.seconds;
        let (entry, bytes) = self.column(source, app_summary_id(measure, groups))?;
        let read = OwnerRows {
            owners,
            rows: 0..owners,
            seconds,
        };
        owners_decode(bytes, &entry, read, &mut |_, _, _| {}).map_err(ReadError::from)
    }

    /// Hands `each` the summary of measure `measure` of each App, or process group, of the rows
    /// `rows` of the `owners` there are, over each span it had a member in, as it decodes each.
    /// It decodes no row past them, so it checks only the column's CRC32C and those rows, and a
    /// build hands it only a column `app_summaries_check` passed.
    pub fn app_summaries_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (measure, groups): (usize, bool),
        owners: usize,
        rows: Range<usize>,
        mut each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        let seconds = self.header.seconds;
        let (entry, bytes) = self.column(source, app_summary_id(measure, groups))?;
        let read = OwnerRows {
            owners,
            rows,
            seconds,
        };
        owners_decode(bytes, &entry, read, &mut each).map_err(ReadError::from)
    }

    /// Hands `each` each second of each of the file's `apps` Apps in which the App had a member,
    /// under measure `measure`, one of `SECOND_MEASURES`, with the second's index in the file's
    /// seconds, once the whole column has passed its checks. Returns whether the file holds the
    /// column: a file sealed before the seal wrote it holds none, which reads as a gap
    /// (docs/recording-format.md, Versions).
    pub fn app_seconds_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        measure: usize,
        apps: usize,
        mut each: impl FnMut(usize, usize, AppSecond),
    ) -> Result<bool, ReadError> {
        let id = ids::app_seconds(measure);
        if self.columns.entry(id).is_none() {
            return Ok(false);
        }
        let seconds = self.header.seconds;
        let (entry, bytes) = self.column(source, id)?;
        app_seconds_decode(bytes, &entry, (apps, seconds), &mut |_, _, _| {})?;
        app_seconds_decode(bytes, &entry, (apps, seconds), &mut each)?;
        Ok(true)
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
        ids::group_summary(ids::TEN_SECONDS, measure)
    } else {
        ids::app_summary(ids::TEN_SECONDS, measure)
    }
}

/// The shape of whole-Mac reading `code`'s summary column: the reading's kind, of the instances
/// it has.
fn machine_shape(code: u16) -> Result<SummariesShape<impl Fn(u32) -> bool>, Refusal> {
    let reading = machine_reading(code).ok_or(Refusal)?;
    Ok(SummariesShape {
        kind: reading.kind,
        instances_max: instances_max(reading),
        instance_valid: move |instance| instance < reading.instances,
    })
}

/// What a column of instances' summaries may hold: readings of kind `kind`, compared as it
/// compares them, and at most `instances_max` instances, each one `instance_valid` takes.
struct SummariesShape<Valid: Fn(u32) -> bool> {
    kind: Kind,
    instances_max: usize,
    instance_valid: Valid,
}

/// The shape of line `code`'s summary column: floats, of the instances its line has.
fn line_shape(code: u16) -> SummariesShape<impl Fn(u32) -> bool> {
    SummariesShape {
        kind: Kind::Float,
        instances_max: usize_from_u32(LINE_INSTANCES_MAX),
        instance_valid: move |instance| Line::of(code, instance).is_some(),
    }
}

/// Each instance of a column of `shape`'s instances' summaries in a file of `seconds` seconds,
/// with its six spans.
fn summaries_gathered<Valid: Fn(u32) -> bool>(
    bytes: &[u8],
    entry: &Entry,
    seconds: usize,
    shape: &SummariesShape<Valid>,
) -> Result<Vec<(u32, [SeriesSummary; SPANS])>, Refusal> {
    let mut summaries: Vec<(u32, [SeriesSummary; SPANS])> = Vec::new();
    summaries_decode(
        bytes,
        entry,
        seconds,
        shape,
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

/// Decodes a column of `shape`'s instances' summaries in a file of `seconds` seconds: each
/// instance, in rising order, then its six spans.
fn summaries_decode<Valid: Fn(u32) -> bool>(
    bytes: &[u8],
    entry: &Entry,
    seconds: usize,
    shape: &SummariesShape<Valid>,
    each: &mut impl FnMut(u32, usize, &SeriesSummary),
) -> Result<(), Refusal> {
    let mut cursor = Cursor::new(bytes);
    let mut read = 0_usize;
    let mut last = None;
    for _instance in 0..shape.instances_max {
        if cursor.is_empty() {
            break;
        }
        let instance = cursor.unsigned_u32()?;
        if last.is_some_and(|last| instance <= last) || !(shape.instance_valid)(instance) {
            return Err(Refusal);
        }
        last = Some(instance);
        read = read.strict_add(1);
        for span in 0..SPANS {
            let (summary, count) = series_summary_decode(&mut cursor)?;
            summary_check(&summary, span, seconds)?;
            series_summary_check(shape.kind, &summary)?;
            each(instance, span, &summary);
            read = read.strict_add(count);
        }
    }
    if !cursor.is_empty() {
        return Err(Refusal);
    }
    values_counted(read, entry)
}

/// The rows `rows` a decode of a column of `owners` App or process group summaries hands on, in a
/// file of `seconds` seconds.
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
            match cursor.unsigned()? {
                0 => {}
                1 => {
                    let (summary, count) = app_summary_decode(&mut cursor)?;
                    summary.check(MINUTE_SUM_MAX)?;
                    if let Some(high) = summary.high {
                        name_check(high.name, span, seconds)?;
                    }
                    if owner >= rows.start {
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

/// Decodes a column of `apps` Apps' seconds in a file of `seconds` seconds: for each App, its
/// bitmap of the seconds it had a member in, as two varints, then for each of those its known
/// and unknown members and, where any is known, its known sum's change from the last such
/// second's.
fn app_seconds_decode(
    bytes: &[u8],
    entry: &Entry,
    (apps, seconds): (usize, usize),
    each: &mut impl FnMut(usize, usize, AppSecond),
) -> Result<(), Refusal> {
    if apps > PROGRAMS_MAX + 1 || seconds > SECONDS_MAX {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut read = 0_usize;
    for app in 0..apps {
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
            if members == 0 || members > u64_from_usize(SECOND_PROCESSES_MAX) {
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
            each(
                app,
                second,
                AppSecond {
                    known_sum,
                    known,
                    unknown,
                },
            );
        }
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
