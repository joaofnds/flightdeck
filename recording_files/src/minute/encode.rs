//! The seal (docs/recording-format.md, Sealing, How a seal transposes): it writes a minute file
//! from an open file without holding the minute. The open file's tables, its programs,
//! processes, coalitions and labels, are read whole first. Its seconds are then read in passes:
//! one counts each process's and coalition's seconds, lists the whole-Mac series and keeps the
//! events; the next keeps the whole-Mac values and what each row withholds; and it and those
//! after it stage as many columns of readings as fit in a buffer taken at startup. Each column is
//! measured, then written a block of codes at a time through a chunk compressed as it fills.
use std::io;

use super::change::{Before, Push};
use super::events::{ProcessEvent, events_codes, numbers_codes};
use super::machine::{MachineStaged, STAGED_MACHINE_MAX, machine_codes, machine_readings};
use super::members::{MemberRows, MembersRoom, members_codes, sums_codes, sums_layout};
use super::names::names_segments;
use super::processes::{processes_order, seconds_codes, table_codes};
use super::status::{RowStatus, StatusWriter};
use super::values::{Layout, ValuesWriter};
use super::{
    FIXED_COLUMNS, MINUTE_MAGIC, NETWORK_FIELDS, RowKind, SPANS, SpanTotals, ids, minute_offset,
};
use crate::Refusal;
use crate::apps::AppGrouping;
use crate::bounds::{
    COALITION_ROWS_MAX, EVENTS_MAX, MACHINE_SERIES_MAX, MACHINE_VALUES_PER_SECOND_MAX,
    MINUTE_SUM_MAX, NAME_BYTES_MAX, PROCESS_ROWS_MAX, SECOND_COALITIONS_MAX, SECOND_EVENTS_MAX,
    SECOND_PROCESSES_MAX, SECONDS_MAX,
};
use crate::column::{
    FORM_CODES, FORM_NAMES, FORM_UNSIGNED, Segments, StreamedColumnWriter, WriteAt,
};
use crate::convert::{u16_from_usize, u32_from_usize, u64_from_usize, usize_from_u32};
use crate::exit::EXIT_BYTES_MAX;
use crate::facts::facts_decode;
use crate::open_file::{DecodedEvent, DecodedFile, OpenFileReader, OpenTables, Rows, Visit};
use crate::read_at::ReadAt;
use crate::second::{COALITION_FOOTPRINT_BYTES, Series, Tick};
use crate::sparse::{BLOCK_CODES, CodesWriter};
use crate::steps::{COALITION_STEPS, PROCESS_STEPS};
use crate::summary::MEASURES;
use crate::varint::{VARINT_BYTES_MAX, Writer};
pub(crate) use passes::{DecodedRows, MinuteRows};
use passes::{NetworkReading, NetworkStaged, OpenFileRows, TicksChecked};
use staging::{
    Census, Counted, EXITS_STAGED_MAX, ExitStaged, Item, ItemRows, Once, Owners, STAGED_VALUES_MAX,
    Staging, place_of, second_next, second_of,
};

mod passes;
mod staging;

/// Writes a column measured first and then written, from the same segments, which `$body` gives
/// to `$segments`.
macro_rules! column_streamed {
    ($columns:expr, $id:expr, $form:expr, |$segments:ident| $body:expr) => {{
        let measured = $columns.writer.measure(|$segments| $body)?;
        $columns
            .writer
            .column($columns.out, $id, $form, measured, |$segments| $body)?;
    }};
}

/// Where a seal writes its columns, in the order of their ids.
struct Columns<'seal, Out: WriteAt> {
    writer: &'seal mut StreamedColumnWriter,
    block: &'seal mut Vec<u64>,
    out: &'seal mut Out,
}

impl<Out: WriteAt> Columns<'_, Out> {
    /// Writes the column of the codes `fill` gives, which gives the same ones each time.
    fn codes(
        &mut self,
        id: u64,
        mut fill: impl FnMut(&mut Push<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        column_streamed!(self, id, FORM_CODES, |segments| {
            let mut codes = CodesWriter::new(segments, self.block);
            fill(&mut |code| codes.push(code))?;
            codes.end()
        });
        Ok(())
    }
}

/// Seals open files into minute files through buffers taken once (coding-style.md, Memory).
pub struct MinuteEncoder {
    writer: StreamedColumnWriter,
    block: Vec<u64>,
    grouping: AppGrouping,
    /// The processes of the tables in the order the file stores them, and where each lies in it.
    order: Vec<u32>,
    places: Vec<u32>,
    series: Vec<Series>,
    processes: Owners,
    coalitions: Owners,
    network: NetworkStaged,
    network_order: Vec<u32>,
    events: Rows<ProcessEvent>,
    numbers: Vec<(u64, u32)>,
    machine: Vec<MachineStaged>,
    values: Vec<i64>,
    process_statuses: Vec<RowStatus>,
    coalition_statuses: Vec<RowStatus>,
    members: MembersRoom,
    exits: Vec<ExitStaged>,
}

impl MinuteEncoder {
    #[must_use]
    pub fn new() -> Self {
        Self::with_scratch(
            Rows::with_capacity(PROCESS_ROWS_MAX),
            Rows::with_capacity(EVENTS_MAX),
        )
    }

    pub(crate) fn for_sealing() -> io::Result<Self> {
        Ok(Self::with_scratch(
            Rows::mapped(PROCESS_ROWS_MAX)?,
            Rows::mapped(EVENTS_MAX)?,
        ))
    }

    pub(crate) fn release(&mut self) -> [io::Result<()>; 2] {
        [self.processes.presence.release(), self.events.release()]
    }

    fn with_scratch(presence: Rows<u128>, events: Rows<ProcessEvent>) -> Self {
        Self {
            writer: StreamedColumnWriter::new(3),
            block: Vec::with_capacity(BLOCK_CODES),
            grouping: AppGrouping::new(),
            order: Vec::with_capacity(PROCESS_ROWS_MAX),
            places: Vec::with_capacity(PROCESS_ROWS_MAX),
            series: Vec::with_capacity(MACHINE_SERIES_MAX + MACHINE_VALUES_PER_SECOND_MAX),
            processes: Owners::with_room(presence),
            coalitions: Owners::with_room(Rows::with_capacity(COALITION_ROWS_MAX)),
            network: NetworkStaged {
                owners: Vec::with_capacity(SECOND_PROCESSES_MAX),
                rows: Vec::with_capacity(PROCESS_ROWS_MAX),
            },
            network_order: Vec::with_capacity(PROCESS_ROWS_MAX),
            events,
            numbers: Vec::with_capacity(SECONDS_MAX),
            machine: Vec::with_capacity(STAGED_MACHINE_MAX),
            values: Vec::with_capacity(STAGED_VALUES_MAX),
            process_statuses: Vec::with_capacity(PROCESS_ROWS_MAX),
            coalition_statuses: Vec::with_capacity(COALITION_ROWS_MAX),
            members: MembersRoom::new(PROCESS_ROWS_MAX.max(COALITION_ROWS_MAX)),
            exits: Vec::with_capacity(EXITS_STAGED_MAX),
        }
    }

    /// Writes the minute file of `file`, a whole decoded minute, retained at `stamp`, to `out`,
    /// and returns its length.
    pub fn encode(
        &mut self,
        file: &DecodedFile,
        stamp: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<u64> {
        // A caller can regroup decoded rows without going through the open file's tick checks.
        for second in &file.seconds {
            if second.processes.len() > SECOND_PROCESSES_MAX
                || second.coalitions.len() > SECOND_COALITIONS_MAX
                || second.events.len() > SECOND_EVENTS_MAX
            {
                return Err(Refusal.into());
            }
        }
        if file.network.len() > file.process_rows.len()
            || !file
                .network
                .is_sorted_by(|left, right| left.row < right.row)
        {
            return Err(Refusal.into());
        }

        self.encode_passes(&file.tables, &mut DecodedRows(file), stamp, out)
    }

    /// Writes the minute file of the open file `source`, whose header, tables and ticks
    /// `read_tables` read into `tables`, retained at `stamp`, to `out`, and returns its length.
    /// It reads the file's seconds again in passes, through `reader`, so it never holds them.
    pub fn encode_open(
        &mut self,
        tables: &OpenTables,
        reader: &mut OpenFileReader,
        source: &(impl ReadAt + ?Sized),
        stamp: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<u64> {
        let mut rows = OpenFileRows {
            reader,
            source,
            whole_length: tables.whole_length,
        };
        self.encode_passes(tables, &mut rows, stamp, out)
    }

    /// Writes the minute file whose header, tables and ticks `tables` holds and whose seconds
    /// `rows` hands out a pass at a time, retained at `stamp`, to `out`, and returns its length.
    /// A pass whose seconds are not the tables' ticks fails it.
    pub(crate) fn encode_passes(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
        stamp: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<u64> {
        assert!(!tables.ticks.is_empty(), "an empty minute is not saved");
        assert!(tables.ticks.len() <= SECONDS_MAX);
        self.network.rows.clear();
        let mut checked = TicksChecked {
            rows,
            tables,
            network: std::mem::take(&mut self.network),
            census: true,
        };
        let result = self.encode_passes_checked(tables, &mut checked, stamp, out);
        self.network = checked.network;

        result
    }

    fn encode_passes_checked(
        &mut self,
        tables: &OpenTables,
        rows: &mut TicksChecked<'_, impl MinuteRows>,
        stamp: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<u64> {
        // A reader takes a line of the chip's levels from the facts, so they must read.
        facts_decode(&tables.facts)?;
        self.grouping.group(tables);
        processes_order(&tables.processes, &mut self.order, &mut self.places);
        let counted = self.encode_passes_census(tables, rows)?;
        let same_reading = |left: &Series, right: &Series| left.reading == right.reading;
        let column_count = FIXED_COLUMNS
            .strict_add(usize::from(!rows.network.rows.is_empty()))
            .strict_sub(usize::from(!counted.footprints))
            .strict_add(usize::from(counted.exits > 0))
            .strict_add(usize::from(!tables.starters.is_empty()))
            .strict_add(self.series.chunk_by(same_reading).count());
        let spans = span_totals(tables)?;
        self.writer.begin(column_count, |fields| {
            header_encode(tables, stamp, &spans, fields)
        })?;
        self.encode_passes_columns(tables, &rows.network.rows, out)?;
        self.encode_passes_staged(tables, rows, counted, out)?;
        self.writer.finish(out, MINUTE_MAGIC)
    }

    /// The first pass: each process's and coalition's seconds, the whole-Mac series, sorted, and
    /// the events, sorted by process, and returns what the columns the file takes depend on.
    /// Refuses a minute that names more series than a file holds.
    fn encode_passes_census(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
    ) -> io::Result<Counted> {
        self.processes.presence.prepare(tables.processes.len())?;
        self.processes.clear(tables.processes.len());
        self.coalitions.clear(tables.coalitions.len());
        self.series.clear();
        self.events.clear();
        self.numbers.clear();
        self.exits.clear();
        let mut census = Census {
            second: None,
            places: &self.places,
            series: &mut self.series,
            processes: &mut self.processes,
            coalitions: &mut self.coalitions,
            events: &mut self.events,
            numbers: &mut self.numbers,
            exits: &mut self.exits,
            counted: Counted::default(),
            failed: None,
        };
        let passed = rows.pass(&mut census);
        let counted = census.counted;
        // A list that found no room refused the pass, which the reader reports as a file that no
        // longer reads, so the list's own error goes up in its place.
        match census.failed {
            Some(error) => return Err(error),
            None => passed?,
        }
        self.processes.starts_count();
        self.coalitions.starts_count();
        self.events
            .sort_unstable_by_key(|event| (event.process, event.place));
        Ok(counted)
    }

    /// Writes the columns the census was enough for: the seconds, the labels, the traffic and the
    /// names.
    fn encode_passes_columns(
        &mut self,
        tables: &OpenTables,
        traffic: &[NetworkReading],
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let mut columns = Columns {
            writer: &mut self.writer,
            block: &mut self.block,
            out,
        };
        seconds_column(&mut columns, &tables.ticks)?;
        labels_column(&mut columns, tables)?;
        let owners = (self.places.as_slice(), &self.processes);
        network_column(&mut columns, traffic, &mut self.network_order, owners)?;
        column_streamed!(columns, ids::GROUP_NAMES, FORM_NAMES, |segments| {
            names_segments(&self.grouping, &tables.program_text, segments)
        });
        Ok(())
    }

    /// Stages the readings a pass at a time and writes the columns after the names, those the
    /// census `counted` a use for.
    fn encode_passes_staged(
        &mut self,
        tables: &OpenTables,
        rows: &mut TicksChecked<'_, impl MinuteRows>,
        counted: Counted,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let seconds = tables.ticks.len();
        let item_rows = self.item_rows(seconds);
        self.machine.clear();
        statuses_clear(&mut self.process_statuses, item_rows.processes);
        statuses_clear(&mut self.coalition_statuses, item_rows.coalitions);
        let mut columns = Columns {
            writer: &mut self.writer,
            block: &mut self.block,
            out,
        };
        let mut staging = Staging {
            passes: rows,
            rows: item_rows,
            values: &mut self.values,
            staged: 0..0,
            places: &self.places,
            grouping: &self.grouping,
            processes: &self.processes,
            coalitions: &self.coalitions,
        };
        staging.stage(
            0,
            Some(Once {
                series: &self.series,
                machine: &mut self.machine,
                process_statuses: &mut self.process_statuses,
                coalition_statuses: &mut self.coalition_statuses,
            }),
        )?;
        self.machine.sort_unstable_by_key(|staged| staged.key);
        let processes = KindRows::new(RowKind::Process, &self.processes, &self.process_statuses);
        let coalitions = KindRows::new(
            RowKind::Coalition,
            &self.coalitions,
            &self.coalition_statuses,
        );
        let presence = [processes, coalitions].map(|rows| rows.owners.presence.as_slice());
        self.members.list(&self.grouping, &self.order, presence);
        groups_columns(
            &mut columns,
            &mut staging,
            [processes, coalitions],
            &mut self.members,
        )?;
        machine_columns(&mut columns, (&self.series, &self.machine), seconds)?;
        let table = ProcessTable {
            tables,
            order: &self.order,
            places: &self.places,
            events: &self.events,
            numbers: &self.numbers,
            exits: counted.exits,
        };
        processes_columns(
            &mut columns,
            &mut staging,
            processes,
            (&table, &mut self.exits),
        )?;
        coalitions_columns(&mut columns, &mut staging, coalitions, (tables, counted))
    }

    /// The rows the census counted of a minute of `seconds` seconds.
    fn item_rows(&self, seconds: usize) -> ItemRows {
        ItemRows {
            groups: self.grouping.groups.len(),
            seconds,
            processes: self.processes.rows(),
            coalitions: self.coalitions.rows(),
        }
    }
}

impl Default for MinuteEncoder {
    fn default() -> Self {
        Self::new()
    }
}

/// The rows of one kind of owner, as the seal's passes counted them.
#[derive(Clone, Copy)]
struct KindRows<'seal> {
    kind: RowKind,
    owners: &'seal Owners,
    statuses: &'seal [RowStatus],
}

impl<'seal> KindRows<'seal> {
    fn new(kind: RowKind, owners: &'seal Owners, statuses: &'seal [RowStatus]) -> Self {
        Self {
            kind,
            owners,
            statuses,
        }
    }
}

/// Makes `statuses` those of `rows` rows that withhold nothing.
fn statuses_clear(statuses: &mut Vec<RowStatus>, rows: usize) {
    statuses.clear();
    statuses.resize(rows, RowStatus::default());
}

/// A column for each whole-Mac reading of `series`, of the values `staged`.
fn machine_columns(
    columns: &mut Columns<'_, impl WriteAt>,
    (series, staged): (&[Series], &[MachineStaged]),
    seconds: usize,
) -> io::Result<()> {
    for (reading, values) in machine_readings(series, staged) {
        columns.codes(ids::machine(reading), |push| {
            machine_codes((reading, series), values, seconds, push)
        })?;
    }
    Ok(())
}

/// The seconds of the file: each one's offset in the minute, tick number, clocks, elapsed time and
/// sources.
fn seconds_column(columns: &mut Columns<'_, impl WriteAt>, ticks: &[Tick]) -> io::Result<()> {
    column_streamed!(columns, ids::SECONDS, FORM_UNSIGNED, |segments| {
        for &tick in ticks {
            segments.segment(7 * VARINT_BYTES_MAX, |values| second_encode(tick, values))?;
        }
        Ok(())
    });
    Ok(())
}

/// The labels of the whole-Mac instances, such as an interface's name.
fn labels_column(columns: &mut Columns<'_, impl WriteAt>, tables: &OpenTables) -> io::Result<()> {
    column_streamed!(columns, ids::LABELS, FORM_NAMES, |segments| {
        for label in &tables.labels {
            segments.segment(4 * VARINT_BYTES_MAX + NAME_BYTES_MAX, |values| {
                values.unsigned(u64::from(label.series.reading))?;
                values.unsigned(u64::from(label.series.instance))?;
                values.unsigned(label.number)?;
                let text = DecodedFile::text(&tables.label_text, &label.text);
                values.unsigned(u64_from_usize(text.len()))?;
                values.bytes(text)?;
                Ok(1)
            })?;
        }
        Ok(())
    });
    Ok(())
}

/// The traffic of the process rows `traffic`, no column where none has any. `order` is a buffer to
/// put them in the order of the rows in.
fn network_column(
    columns: &mut Columns<'_, impl WriteAt>,
    traffic: &[NetworkReading],
    order: &mut Vec<u32>,
    (places, processes): (&[u32], &Owners),
) -> io::Result<()> {
    if traffic.is_empty() {
        return Ok(());
    }
    order.clear();
    order.extend((0..traffic.len()).map(u32_from_usize));
    order.sort_unstable_by_key(|&index| {
        let reading = &traffic[usize_from_u32(index)];
        let process = places[usize_from_u32(reading.owner)];
        (process, reading.second)
    });
    column_streamed!(columns, ids::PROCESS_NETWORK, FORM_UNSIGNED, |segments| {
        network_segments(traffic, order, (places, processes), segments)
    });
    Ok(())
}

/// The members of each process group, whose rows are `rows`, those of the processes and those of
/// the coalitions, and what they read together under each measure.
fn groups_columns(
    columns: &mut Columns<'_, impl WriteAt>,
    staging: &mut Staging<'_, impl MinuteRows>,
    rows: [KindRows<'_>; 2],
    members: &mut MembersRoom,
) -> io::Result<()> {
    let rows = rows.map(|rows| MemberRows {
        presence: &rows.owners.presence,
        statuses: rows.statuses,
        coalition: rows.kind == RowKind::Coalition,
    });
    let (groups, seconds) = (staging.rows.groups, staging.rows.seconds);
    columns.codes(ids::GROUP_MEMBERS, |push| {
        members_codes(groups, rows, seconds, members, push)
    })?;
    for measure in 0..MEASURES.len() {
        sums_column(columns, staging, measure)?;
    }
    Ok(())
}

/// What a minute says of its processes beside their rows: who they are, in the order `order` and
/// `places` give, and their events, `exits` of which have evidence.
struct ProcessTable<'seal> {
    tables: &'seal OpenTables,
    order: &'seal [u32],
    places: &'seal [u32],
    events: &'seal [ProcessEvent],
    numbers: &'seal [(u64, u32)],
    exits: usize,
}

/// The processes, their rows and their events, whose evidence a second at a time takes `staged`.
fn processes_columns(
    columns: &mut Columns<'_, impl WriteAt>,
    staging: &mut Staging<'_, impl MinuteRows>,
    rows: KindRows<'_>,
    (table, staged): (&ProcessTable<'_>, &mut Vec<ExitStaged>),
) -> io::Result<()> {
    let ProcessTable { order, places, .. } = *table;
    let (processes, grouping) = (&table.tables.processes, staging.grouping);
    columns.codes(ids::PROCESSES, |push| {
        let program = |process: usize| {
            let program = processes[process].program;
            program.map(|_| grouping.process_group[process])
        };
        table_codes(processes, order, program, push)
    })?;
    rows_columns(columns, rows, staging.rows.seconds)?;
    columns.codes(ids::EVENTS, |push| {
        events_codes(table.events, order.len(), push)?;
        numbers_codes(table.numbers, push)
    })?;
    if table.exits > 0 {
        exits_column(columns, staging.passes, (places, table.exits), staged)?;
    }
    if !table.tables.starters.is_empty() {
        columns.codes(ids::STARTERS, |push| {
            for &process in order {
                let starter = grouping.process_starter[usize_from_u32(process)];
                push(starter.map_or(0, |group| u64::from(group).strict_add(1)))?;
            }
            Ok(())
        })?;
    }
    values_columns(columns, staging, rows, ids::readings_in_order(rows.kind))
}

/// The coalitions and their rows.
fn coalitions_columns(
    columns: &mut Columns<'_, impl WriteAt>,
    staging: &mut Staging<'_, impl MinuteRows>,
    rows: KindRows<'_>,
    (tables, counted): (&OpenTables, Counted),
) -> io::Result<()> {
    columns.codes(ids::COALITIONS, |push| {
        coalitions_codes(tables, staging.grouping, push)
    })?;
    rows_columns(columns, rows, staging.rows.seconds)?;
    // A column in the file says that its version recorded the reading, which that of an open file
    // an older version wrote did not.
    let recorded = |&reading: &usize| reading != COALITION_FOOTPRINT_BYTES || counted.footprints;
    let readings = ids::readings_in_order(rows.kind).filter(recorded);
    values_columns(columns, staging, rows, readings)
}

/// The column of what each process group read under measure `measure` in each second.
fn sums_column(
    columns: &mut Columns<'_, impl WriteAt>,
    staging: &mut Staging<'_, impl MinuteRows>,
    measure: usize,
) -> io::Result<()> {
    let (groups, seconds) = (staging.rows.groups, staging.rows.seconds);
    let chunk = staging.rows.chunk();
    columns.codes(ids::group_sums(measure), |push| {
        let mut writer = ValuesWriter::new(sums_layout(measure), push)?;
        for start in (0..groups).step_by(chunk) {
            let groups = start..groups.min(start.strict_add(chunk));
            let staged = staging.values(&Item::Sums { measure, groups })?;
            for sums in staged.chunks(seconds) {
                sums_codes(measure, sums, &mut writer, push)?;
            }
        }
        Ok(())
    })
}

/// The seconds each owner of `rows` has a row in, and what each row withholds.
fn rows_columns(
    columns: &mut Columns<'_, impl WriteAt>,
    rows: KindRows<'_>,
    seconds: usize,
) -> io::Result<()> {
    columns.codes(ids::row_seconds(rows.kind), |push| {
        seconds_codes(&rows.owners.presence, seconds, push)
    })?;
    columns.codes(ids::row_statuses(rows.kind), |push| {
        let mut writer = StatusWriter::default();
        for &status in rows.statuses {
            writer.write(status, push)?;
        }
        Ok(())
    })
}

/// A column for each of the readings `readings` of the rows of `rows`: the values of those that
/// hold it, owner by owner and each owner's by its seconds.
fn values_columns(
    columns: &mut Columns<'_, impl WriteAt>,
    staging: &mut Staging<'_, impl MinuteRows>,
    rows: KindRows<'_>,
    readings: impl Iterator<Item = usize>,
) -> io::Result<()> {
    for reading in readings {
        let (item, step) = match rows.kind {
            RowKind::Process => (Item::Process(reading), PROCESS_STEPS[reading]),
            RowKind::Coalition => (Item::Coalition(reading), COALITION_STEPS[reading]),
        };
        let values = staging.values(&item)?;
        // A row that withholds the reading holds zero there, which is in every step.
        let layout = if rows.kind.gauge(reading) {
            Layout::of_gauge(step, values.iter().copied())
        } else {
            Layout::of_counter(step, values.iter().copied())
        };
        columns.codes(ids::row_values(rows.kind, reading), |push| {
            let mut writer = ValuesWriter::new(layout, push)?;
            for owner in 0..rows.owners.presence.len() {
                writer.owner();
                for place in rows.owners.places(owner) {
                    if rows.statuses[place].has(reading) {
                        push(writer.code(values[place])?)?;
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// The coalition table: each one's kernel ID as its change from the one before, then each one's
/// program as its number plus one, or 0 for a coalition that counts for no App.
fn coalitions_codes(
    tables: &OpenTables,
    grouping: &AppGrouping,
    push: &mut Push<'_>,
) -> io::Result<()> {
    let mut before = Before::default();
    for coalition in &tables.coalitions {
        push(before.code(coalition.id, 0))?;
    }
    for group in &grouping.coalition_group {
        push(group.map_or(0, |group| u64::from(group).strict_add(1)))?;
    }
    Ok(())
}

/// The most bytes of one exit's evidence: its process, its second and the evidence.
const EXIT_SEGMENT_BYTES: usize = 2 * VARINT_BYTES_MAX + EXIT_BYTES_MAX;

/// The evidence of the exits that have some, `count` of them. The census kept them in `staged`
/// where they fit there. Where they do not, a pass over the minute hands them out again a second at
/// a time.
fn exits_column(
    columns: &mut Columns<'_, impl WriteAt>,
    passes: &mut impl MinuteRows,
    (places, count): (&[u32], usize),
    staged: &mut Vec<ExitStaged>,
) -> io::Result<()> {
    if staged.len() == count {
        staged.sort_unstable_by_key(ExitStaged::key);
        column_streamed!(columns, ids::EXITS, FORM_NAMES, |segments| {
            exits_segments(staged, &mut Before::default(), segments)
        });
        return Ok(());
    }

    column_streamed!(columns, ids::EXITS, FORM_NAMES, |segments| {
        staged.clear();
        let mut evidence = Exits {
            of_second: staged,
            second: None,
            places,
            before: Before::default(),
            segments,
            left: count,
            failed: None,
        };
        let read = passes.pass(&mut evidence);
        // A write that failed refused the pass, which the reader reports as a file that no longer
        // reads, so the write's own error goes up in its place.
        match evidence.failed {
            Some(error) => Err(error),
            // A file that changed since the census lost the evidence of one it counted.
            None if read.is_ok() && evidence.left > 0 => Err(Refusal.into()),
            None => read,
        }
    });
    Ok(())
}

/// Writes the evidence of `exits`, in the order the file stores them. The process of the exit
/// before them is in `before`.
fn exits_segments(
    exits: &[ExitStaged],
    before: &mut Before,
    segments: &mut impl Segments,
) -> io::Result<()> {
    for exit in exits {
        let process = before.code(u64::from(exit.process), 0);
        segments.segment(EXIT_SEGMENT_BYTES, |values| {
            values.unsigned(process)?;
            values.unsigned(u64::from(exit.second))?;
            exit.evidence.write(values)?;
            Ok(1)
        })?;
    }
    Ok(())
}

/// The visitor of a pass that writes the evidence of each second's exits as the second ends, and
/// keeps the error of a write that failed.
struct Exits<'pass, Column: Segments> {
    of_second: &'pass mut Vec<ExitStaged>,
    second: Option<usize>,
    places: &'pass [u32],
    before: Before,
    segments: &'pass mut Column,
    /// How many of those the census counted are still to come.
    left: usize,
    failed: Option<io::Error>,
}

impl<Column: Segments> Visit for Exits<'_, Column> {
    fn second(&mut self, _tick: Tick) -> Result<(), Refusal> {
        self.second = Some(second_next(self.second));
        Ok(())
    }

    fn event(&mut self, event: &DecodedEvent) -> Result<(), Refusal> {
        let Some(evidence) = event.exit else {
            return Ok(());
        };
        self.left = self.left.checked_sub(1).ok_or(Refusal)?;
        if self.of_second.len() == self.of_second.capacity() {
            return Err(Refusal);
        }
        self.of_second.push(ExitStaged {
            second: u16_from_usize(second_of(self.second)),
            place: u16_from_usize(self.of_second.len()),
            process: place_of(self.places, event.process)?,
            evidence,
        });
        Ok(())
    }

    fn second_end(&mut self) -> Result<(), Refusal> {
        self.of_second.sort_unstable_by_key(ExitStaged::key);
        let written = exits_segments(self.of_second, &mut self.before, self.segments);
        if let Err(error) = written {
            self.failed = Some(error);
            return Err(Refusal);
        }

        self.of_second.clear();
        Ok(())
    }
}

/// The traffic of the process rows that have some: each row's place as its gap from the place after
/// the one before, then its bytes.
fn network_segments(
    rows: &[NetworkReading],
    order: &[u32],
    (places, owners): (&[u32], &Owners),
    segments: &mut impl Segments,
) -> io::Result<()> {
    let mut next = 0_usize;
    for &index in order {
        let row = &rows[usize_from_u32(index)];
        let process = place_of(places, row.owner)?;
        let place = owners.place(process, usize::from(row.second))?;
        let gap = place.checked_sub(next).ok_or(Refusal)?;
        next = place.strict_add(1);

        segments.segment(NETWORK_FIELDS * VARINT_BYTES_MAX, |values| {
            values.unsigned(u64_from_usize(gap))?;
            row.bytes.write(values)?;
            Ok(NETWORK_FIELDS)
        })?;
    }

    Ok(())
}

fn second_encode(tick: Tick, values: &mut Writer<'_>) -> Result<usize, Refusal> {
    values.unsigned(u64::from(minute_offset(tick.wall_ns)))?;
    values.unsigned(tick.tick)?;
    values.unsigned(tick.wall_ns)?;
    values.unsigned(tick.continuous_ns)?;
    values.unsigned(tick.awake_ns)?;
    let elapsed = match tick.elapsed_ns {
        Some(elapsed) => elapsed.checked_add(1).ok_or(Refusal)?,
        None => 0,
    };
    values.unsigned(elapsed)?;
    values.unsigned(u64::from(tick.sources))?;
    Ok(7)
}

/// The second count and elapsed sum of each ten-second span and of the minute. Refuses a file
/// whose elapsed times pass a minute file's sum bound, which only a hand or a fault makes.
fn span_totals(tables: &OpenTables) -> Result<[SpanTotals; SPANS + 1], Refusal> {
    let mut spans = [SpanTotals::default(); SPANS + 1];
    for tick in &tables.ticks {
        let span = usize_from_u32(minute_offset(tick.wall_ns) / 10);
        let elapsed_ns = tick.elapsed_ns.unwrap_or(0);
        for index in [span, SPANS] {
            spans[index].seconds = spans[index].seconds.strict_add(1);
            let elapsed_sum = spans[index].elapsed_ns.checked_add(elapsed_ns);
            spans[index].elapsed_ns = elapsed_sum
                .filter(|&sum| sum <= MINUTE_SUM_MAX)
                .ok_or(Refusal)?;
        }
    }
    Ok(spans)
}

fn header_encode(
    tables: &OpenTables,
    stamp: u64,
    spans: &[SpanTotals; SPANS + 1],
    fields: &mut Writer<'_>,
) -> Result<(), Refusal> {
    fields.bytes(&tables.run)?;
    fields.unsigned(u64::from(tables.part))?;
    fields.unsigned(tables.wall_minute)?;
    fields.bytes(&tables.boot.to_be_bytes())?;
    fields.signed(tables.retention_offset_ns)?;
    fields.unsigned(stamp)?;
    fields.unsigned(u64_from_usize(tables.facts.len()))?;
    fields.bytes(&tables.facts)?;
    fields.unsigned(u64_from_usize(tables.ticks.len()))?;
    for span in spans {
        fields.unsigned(span.seconds)?;
        fields.unsigned(span.elapsed_ns)?;
    }
    Ok(())
}
