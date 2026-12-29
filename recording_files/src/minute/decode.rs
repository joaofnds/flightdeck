//! Reads a minute file back: its header, any one column, or the whole minute as the open file
//! held it. Every count, index and offset taken from the file is checked against the file and
//! against the other columns before it is used.
//!
//! Each column has one decoder over its bytes, which a page's reader calls to gather what it draws
//! and a build calls to merge a minute into an hour without allocating.
use std::ops::Range;

use super::events::ProcessEvent;
use super::hour::HourRoom;
use super::ids::Column;
use super::members::{GroupMembers, Observed, members_unread, sums_read};
use super::names::{GroupNamed, NamesRoom, names_read};
use super::rows::RowsPlaced;
use super::{Format, MINUTE_MAGIC, OLDER_MAGIC, SPANS, SpanTotals, ids, older};
use crate::apps::KeyKind;
use crate::bounds::{
    COLUMN_BYTES_MAX, COLUMNS_MAX, FACTS_BYTES_MAX, MINUTE_SUM_MAX, PROGRAMS_MAX, SECONDS_MAX,
};
use crate::column::{ColumnFile, Entry, FORM_CODES, FORM_NAMES};
use crate::compression::Decompressor;
use crate::convert::{u32_from_usize, usize_from_u32, usize_from_u64};
use crate::open_file::OpenTables;
use crate::read_at::ReadAt;
use crate::second::{MachineValue, Tick};
use crate::sparse::Codes;
use crate::summary::MEASURES_LATER;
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
    pub(super) format: Format,
    pub(super) columns: ColumnFile,
    pub(super) header: MinuteHeader,
    decompressor: Decompressor,
    stored: Vec<u8>,
    output: Vec<u8>,
    /// The buffers a whole read places a minute's rows through, held across files so a read of
    /// minute after minute allocates nothing for one no larger than one it read.
    pub(super) placement: PlacementBuffers,
    names: NamesRoom,
    /// The members of the process groups, and whether they were read of the file at hand, or
    /// refused, so that several measures read them once.
    members: GroupMembers,
    members_held: Option<Result<(), Refusal>>,
    /// The same of its ticks.
    pub(super) ticks: Vec<Tick>,
    ticks_held: Option<Result<(), Refusal>>,
    pub(super) hour: HourRoom,
}

/// What a whole read of a minute file holds while it places the file's rows by second.
#[derive(Default)]
pub(super) struct PlacementBuffers {
    pub(super) placed: RowsPlaced,
    /// Each owner row's place in the decoded file, in the order the file stores the rows.
    pub(super) rows: Vec<u32>,
    /// The columns of the whole-Mac readings the file holds, and the reading of each.
    pub(super) readings: Vec<(u64, u16)>,
    /// Each whole-Mac value with its second's index, in the order the file stores them.
    pub(super) machine: Vec<(u32, MachineValue)>,
    /// The events by process, as the file stores them.
    pub(super) events: Vec<ProcessEvent>,
}

impl MinuteFile {
    /// Reads and checks the prefix and header of a minute file.
    pub fn read(source: &(impl ReadAt + ?Sized)) -> Result<Self, ReadError> {
        let mut file = Self::empty();
        file.reread(source)?;
        Ok(file)
    }

    fn empty() -> Self {
        Self {
            format: Format::default(),
            columns: ColumnFile::new(),
            header: MinuteHeader::default(),
            decompressor: Decompressor::new(),
            stored: Vec::new(),
            output: Vec::new(),
            placement: PlacementBuffers::default(),
            names: NamesRoom::default(),
            members: GroupMembers::default(),
            members_held: None,
            ticks: Vec::new(),
            ticks_held: None,
            hour: HourRoom::default(),
        }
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
            names: NamesRoom::new(),
            members: GroupMembers::with_room(),
            ticks: Vec::with_capacity(SECONDS_MAX),
            ..Self::with_header_room()
        }
    }

    /// Enough for recovery to check a header and walk its directory without decoding rows.
    pub(crate) fn with_header_room() -> Self {
        Self {
            header: MinuteHeader {
                facts: Vec::with_capacity(FACTS_BYTES_MAX),
                ..MinuteHeader::default()
            },
            ..Self::empty()
        }
    }

    /// A reader of an hour's minutes, which keeps what a build asks of each again and again.
    pub(crate) fn for_hour() -> Self {
        Self {
            hour: HourRoom::new(),
            placement: PlacementBuffers {
                readings: Vec::with_capacity(COLUMNS_MAX),
                ..PlacementBuffers::default()
            },
            ..Self::with_room()
        }
    }

    /// Reads and checks the prefix and header of another minute file into this reader.
    pub fn reread(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<(), ReadError> {
        self.input_return();
        self.held_clear();
        let magic = self
            .columns
            .read_one_of(source, &[MINUTE_MAGIC, OLDER_MAGIC])?;
        self.format = if magic == MINUTE_MAGIC {
            Format::Current
        } else {
            Format::Older
        };
        header_decode(self.columns.fields(), &mut self.header).map_err(ReadError::from)
    }

    /// Lets go of what was read of the file before this one.
    pub(super) fn held_clear(&mut self) {
        self.members_held = None;
        self.ticks_held = None;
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

    /// Reads the columns `wanted` takes the same way, whichever format the file is of.
    pub fn load_columns(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        wanted: impl Fn(Column) -> bool,
    ) -> Result<(), ReadError> {
        let format = self.format;
        self.columns
            .load_where(source, |id| format.column_of(id).is_some_and(&wanted))
    }

    /// What column `id` of the file holds, none for one nothing reads.
    #[must_use]
    pub fn column_of(&self, id: u64) -> Option<Column> {
        self.format.column_of(id)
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

    /// The codes of column `id`.
    pub(super) fn codes(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        id: u64,
    ) -> Result<Codes<'_>, ReadError> {
        let (entry, bytes) = self.column(source, id)?;
        if entry.form != FORM_CODES {
            return Err(ReadError::Refused);
        }
        Ok(Codes::new(bytes, usize_from_u32(entry.value_count)))
    }

    /// Hands `each` the process groups of a file of this version, in the order of the names column.
    fn names_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        mut each: impl FnMut(&GroupNamed<'_>) -> Result<(), Refusal>,
    ) -> Result<(), ReadError> {
        let mut room = std::mem::take(&mut self.names);
        let read = self
            .column(source, ids::GROUP_NAMES)
            .and_then(|(entry, bytes)| {
                if entry.form != FORM_NAMES {
                    return Err(ReadError::Refused);
                }
                let count = usize_from_u32(entry.value_count);
                // The whole table passes its checks before any of it is handed out.
                names_read(bytes, count, &mut room, |_| Ok(()))?;
                names_read(bytes, count, &mut room, &mut each).map_err(ReadError::from)
            });
        self.names = room;
        read
    }

    /// The file's Apps, each its key's kind and bytes, in table order.
    pub fn apps(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<Vec<(KeyKind, Vec<u8>)>, ReadError> {
        let mut apps = Vec::new();
        self.apps_each(source, |kind, key| apps.push((kind, key.to_vec())))?;
        Ok(apps)
    }

    /// Hands `each` the file's Apps in table order, once the whole table has passed its checks,
    /// and returns how many there are.
    pub fn apps_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        mut each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, ReadError> {
        if self.format == Format::Older {
            let column = self.column(source, older::ids::APPS)?;
            older::apps_decode(column, &mut |_, _| {})?;
            return older::apps_decode(column, &mut each).map_err(ReadError::from);
        }
        let mut apps = 0_usize;
        self.names_each(source, |group| {
            if group.begins {
                each(group.kind, group.key);
                apps = apps.strict_add(1);
            }
            Ok(())
        })?;
        Ok(apps)
    }

    /// The file's process groups, each its App's index and its executable's name, in table
    /// order.
    pub fn groups(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        apps: usize,
    ) -> Result<Vec<(u32, Vec<u8>)>, ReadError> {
        let mut groups = Vec::new();
        self.groups_each(source, apps, |app, name| groups.push((app, name.to_vec())))?;
        Ok(groups)
    }

    /// Hands `each` the file's process groups in table order, once the whole table has passed
    /// its checks, and returns how many there are. `apps` is how many Apps a read before this one
    /// found, none where the disk failed it, and a file that holds another count is refused.
    pub fn groups_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        apps: usize,
        mut each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, ReadError> {
        if self.format == Format::Older {
            let column = self.column(source, older::ids::GROUPS)?;
            older::groups_decode(column, apps, &mut |_, _| {})?;
            return older::groups_decode(column, apps, &mut each).map_err(ReadError::from);
        }
        let (mut begun, mut groups) = (0_usize, 0_usize);
        self.names_each(source, |group| {
            begun = begun.strict_add(usize::from(group.begins));
            each(u32_from_usize(begun.strict_sub(1)), group.name);
            groups = groups.strict_add(1);
            Ok(())
        })?;
        if begun != apps {
            return Err(ReadError::Refused);
        }
        Ok(groups)
    }

    /// Adds the file's programs to `tables`. Each process group is a program, but for the
    /// processes whose program was not read, and its number is the group's.
    pub(super) fn programs_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        tables: &mut OpenTables,
    ) -> Result<(), ReadError> {
        if self.format == Format::Older {
            let column = self.column(source, older::ids::PROGRAMS)?;
            return older::programs_decode(column, tables).map_err(ReadError::from);
        }
        let mut path = 0..0;
        self.names_each(source, |group| {
            if group.kind == KeyKind::Ungrouped {
                return Ok(());
            }
            let text = &mut tables.program_text;
            if group.begins && group.kind == KeyKind::Bundle {
                path = super::names::text_add(text, group.key)?;
            }
            let executable_name = super::names::text_add(text, group.name)?;
            tables.programs.push(crate::open_file::FileProgram {
                executable_name,
                app_path: (group.kind == KeyKind::Bundle).then(|| path.clone()),
            });
            Ok(())
        })
    }

    /// Reads the file's ticks into `self.ticks`, once for all that asks for them.
    pub(super) fn ticks_hold(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<(), ReadError> {
        if self.ticks_held.is_none() {
            let mut ticks = std::mem::take(&mut self.ticks);
            ticks.clear();
            let read = self.seconds_read(source, |tick| ticks.push(tick));
            self.ticks = ticks;
            self.ticks_held = Some(match read {
                Ok(()) => Ok(()),
                Err(ReadError::Refused) => Err(Refusal),
                Err(error) => return Err(error),
            });
        }
        held(self.ticks_held)
    }

    /// Reads the members of the file's `groups` process groups, once for all its measures.
    fn members_hold(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        groups: usize,
    ) -> Result<(), ReadError> {
        if groups > PROGRAMS_MAX + 1 {
            return Err(ReadError::Refused);
        }
        if self.members_held.is_none() {
            let seconds = self.header.seconds;
            let mut members = std::mem::take(&mut self.members);
            let read = match self.format {
                Format::Current => self
                    .codes(source, ids::GROUP_MEMBERS)
                    .and_then(|codes| Ok(members.read(codes, groups, seconds)?)),
                Format::Older => {
                    let spans = self.spans_of_seconds();
                    self.column(source, older::ids::MEMBERS).and_then(|column| {
                        let spans = &spans[..seconds];
                        Ok(older::members_decode(column, groups, spans, &mut members)?)
                    })
                }
            };
            members.coalition_gauges_held(self.holds_coalition_footprints());
            self.members = members;
            self.members_held = Some(match read {
                Ok(()) => Ok(()),
                Err(ReadError::Refused) => Err(Refusal),
                Err(error) => return Err(error),
            });
        }
        held(self.members_held)?;
        if self.members.groups() == groups {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    /// The ten-second span each second of the file lies in, which its header says, since its
    /// seconds come in the order of the wall clock.
    fn spans_of_seconds(&self) -> [usize; SECONDS_MAX] {
        let mut spans = [0; SECONDS_MAX];
        let mut start = 0_usize;
        for (span, total) in self.header.spans[..SPANS].iter().enumerate() {
            let end = start.strict_add(usize_from_u64(total.seconds));
            spans[start..end].fill(span);
            start = end;
        }
        assert_eq!(start, self.header.seconds);
        spans
    }

    /// Whether the file is of a version that kept the sums of measure `measure`.
    fn holds_measure(&self, measure: usize) -> bool {
        measure < MEASURES_LATER
            || self.format == Format::Current
                && self.columns.entry(ids::group_sums(measure)).is_some()
    }

    /// Hands `each` what each process group of the rows `rows` of the file's `groups` read under
    /// measure `measure` in each second it had a member in, by the group and the second's place in
    /// the file. A column that fails its checks part way has handed out some of them.
    pub fn group_seconds_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        measured: (usize, usize),
        rows: Range<usize>,
        each: impl FnMut(usize, usize, &Observed) -> Result<(), Refusal>,
    ) -> Result<(), ReadError> {
        self.group_seconds_where(source, measured, rows, |_| true, each)
    }

    /// The same of those of the groups that `wanted` takes. A column that fails its checks in
    /// another group may go unrefused.
    pub(super) fn group_seconds_where(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (measure, groups): (usize, usize),
        rows: Range<usize>,
        wanted: impl Fn(usize) -> bool,
        mut each: impl FnMut(usize, usize, &Observed) -> Result<(), Refusal>,
    ) -> Result<(), ReadError> {
        if rows.start > rows.end || rows.end > groups {
            return Err(ReadError::Refused);
        }
        self.members_hold(source, groups)?;
        if !self.holds_measure(measure) {
            return Ok(members_unread(&self.members, rows, wanted, each)?);
        }
        let members = std::mem::take(&mut self.members);
        let read = match self.format {
            Format::Current => self
                .codes(source, ids::group_sums(measure))
                .and_then(|codes| {
                    let asked = (measure, rows);
                    Ok(sums_read(codes, &members, asked, wanted, each)?)
                }),
            Format::Older => self.ticks_hold(source).and_then(|()| {
                let mut baselines = [false; SECONDS_MAX];
                for (baseline, tick) in baselines.iter_mut().zip(&self.ticks) {
                    *baseline = tick.elapsed_ns.is_none();
                }
                let column = self.column(source, older::ids::group_seconds(measure))?;
                let baseline = |second: usize| baselines[second];
                let read = (measure, rows);
                let each = |group: usize, second: usize, one: &Observed| {
                    if wanted(group) {
                        each(group, second, one)
                    } else {
                        Ok(())
                    }
                };
                Ok(older::group_seconds_decode(
                    column, &members, read, baseline, each,
                )?)
            }),
        };
        self.members = members;
        read
    }
}

/// What a read that was kept found.
fn held(read: Option<Result<(), Refusal>>) -> Result<(), ReadError> {
    match read {
        Some(read) => read.map_err(ReadError::from),
        None => unreachable!("a read is kept before it is asked for"),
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
