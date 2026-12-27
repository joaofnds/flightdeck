//! What the build of an hour takes from each of its minutes: the ten-second summaries of every
//! whole-Mac line and of every App and process group (docs/recording-format.md, Summaries), made
//! from the minute's seconds. A build comes back to each minute for every column it writes, so
//! this keeps the header of each and the summaries of its lines.
use std::ops::Range;

use super::decode::MinuteHeader;
use super::machine::{MachineStaged, STAGED_MACHINE_MAX};
use super::members::Observed;
use super::{Format, MinuteFile, SPANS, minute_offset};
use crate::bounds::{
    FACTS_BYTES_MAX, HOUR_INPUTS_MAX, LABELS_MAX, MACHINE_SERIES_MAX,
    MACHINE_VALUES_PER_SECOND_MAX, MINUTE_SUM_MAX, PROGRAMS_MAX, SECONDS_MAX,
};
use crate::column::CheckedColumns;
use crate::convert::{usize_from_u32, usize_from_u64};
use crate::facts::facts_decode;
use crate::lines::counts::{Count, Counts};
use crate::lines::{LINES_MAX, Line, LineCode, SecondReadings, line_each, line_value};
use crate::machine::{MACHINE_READINGS, machine_reading};
use crate::read_at::ReadAt;
use crate::second::{Label, MachineValue, Series, Tick};
use crate::summary::{AppSummary, LineSummary, MEASURES, Name};
use crate::{ReadError, Refusal};

/// One slot per minute of an ordinary hour. Extra parts and headers larger than
/// the slot cost another read, never another allocation.
struct HourInput {
    columns: CheckedColumns,
    header: MinuteHeader,
    format: Format,
    kept: bool,
}

const HOUR_INPUTS_KEPT: usize = 60;
const _: () = assert!(
    HOUR_INPUTS_KEPT * (size_of::<HourInput>() + CheckedColumns::BYTES + FACTS_BYTES_MAX)
        <= 8 * 1_024 * 1_024
);

/// The lines of all of an hour's minutes together that a build keeps: 400 of each of 60, more than
/// a Mac of 256 CPUs draws. A minute past them has its lines made again each time.
const LINES_KEPT_MAX: usize = 24_000;
const _: () = assert!(LINES_KEPT_MAX * size_of::<LineSpans>() <= 9 * 1_024 * 1_024);

/// What a build knows of the lines of one of its minutes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LinesHeld {
    #[default]
    Unread,
    Refused,
    /// Where they lie among those kept.
    Kept {
        start: usize,
        end: usize,
    },
    /// They found no room.
    Again,
}

/// The room of a build of hours, none for any other reader.
#[derive(Default)]
pub(super) struct HourRoom {
    inputs: Vec<HourInput>,
    /// Which of the build's minutes the reader is at.
    source: Option<usize>,
    lines: Option<LinesRoom>,
    /// The minute whose lines `lines` holds.
    lines_of: Option<usize>,
    lines_kept: Vec<LineSpans>,
    lines_held: Vec<LinesHeld>,
    /// The App of each process group of the minute at hand, and its ticks.
    group_apps: Vec<u32>,
    ticks: Vec<Tick>,
}

impl HourRoom {
    pub(super) fn new() -> Self {
        Self {
            inputs: (0..HOUR_INPUTS_KEPT)
                .map(|_| HourInput {
                    columns: CheckedColumns::new(),
                    header: MinuteHeader {
                        facts: Vec::with_capacity(FACTS_BYTES_MAX),
                        ..MinuteHeader::default()
                    },
                    format: Format::default(),
                    kept: false,
                })
                .collect(),
            source: None,
            lines: Some(LinesRoom::new()),
            lines_of: None,
            lines_kept: Vec::with_capacity(LINES_KEPT_MAX),
            lines_held: vec![LinesHeld::Unread; usize_from_u64(HOUR_INPUTS_MAX)],
            group_apps: Vec::with_capacity(PROGRAMS_MAX + 1),
            ticks: Vec::with_capacity(SECONDS_MAX),
        }
    }
}

impl MinuteFile {
    /// Starts another build. Its minutes are numbered from zero again, and the numbers name the
    /// same files only within one build.
    pub(crate) fn hour_begin(&mut self) {
        self.input_return();
        self.held_clear();
        for input in &mut self.hour.inputs {
            input.kept = false;
        }
        self.hour.lines_of = None;
        self.hour.lines_kept.clear();
        self.hour.lines_held.fill(LinesHeld::Unread);
    }

    /// Reads the header of the build's minute `index`, `source`, which the build may have read
    /// before.
    pub(crate) fn input_read(
        &mut self,
        index: usize,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<(), ReadError> {
        if self.hour.source == Some(index) {
            return Ok(());
        }
        self.input_return();
        if self.hour.inputs.get(index).is_some_and(|input| input.kept) {
            self.held_clear();
            self.input_exchange(index);
        } else {
            self.reread(source)?;
            if let Some(input) = self.hour.inputs.get_mut(index) {
                input.kept = input.columns.keep(&self.columns);
                if input.kept {
                    input.columns.exchange(&mut self.columns);
                }
            }
        }
        self.hour.source = Some(index);
        Ok(())
    }

    /// Puts the minute at hand back in its slot, restoring the reader's full header room.
    pub(super) fn input_return(&mut self) {
        if let Some(index) = self.hour.source.take()
            && self.hour.inputs.get(index).is_some_and(|input| input.kept)
        {
            self.input_exchange(index);
        }
    }

    fn input_exchange(&mut self, index: usize) {
        let input = &mut self.hour.inputs[index];
        input.columns.exchange(&mut self.columns);
        std::mem::swap(&mut input.header, &mut self.header);
        std::mem::swap(&mut input.format, &mut self.format);
    }
}

/// A line and the summary of each of its six spans.
#[derive(Clone, Copy)]
pub(super) struct LineSpans {
    line: Line,
    spans: [LineSummary; SPANS],
}

/// The room to summarize the lines of one minute in: its whole-Mac series and their values, where
/// each series' values not yet gathered lie, one second's values, the labels sorted by series, and
/// each line's spans in the order of its code and instance.
struct LinesRoom {
    series: Vec<Series>,
    machine: Vec<MachineStaged>,
    runs: Vec<Range<usize>>,
    second: Vec<MachineValue>,
    labels: Vec<Label>,
    lines: Vec<LineSpans>,
    counts: Counts,
    /// The readings a column of which failed its checks.
    refused: Vec<u16>,
}

impl LinesRoom {
    fn new() -> Self {
        Self {
            series: Vec::with_capacity(MACHINE_SERIES_MAX),
            machine: Vec::with_capacity(STAGED_MACHINE_MAX),
            runs: Vec::with_capacity(MACHINE_SERIES_MAX),
            second: Vec::with_capacity(MACHINE_VALUES_PER_SECOND_MAX),
            labels: Vec::with_capacity(LABELS_MAX),
            lines: Vec::with_capacity(LINES_MAX),
            counts: Counts::new(SPANS),
            refused: Vec::with_capacity(MACHINE_READINGS.len()),
        }
    }

    /// Adds the value of `series` in the second at place `second`, those of one series after
    /// another. Refuses more than a file holds.
    fn value_add(&mut self, series: Series, second: usize, value: i64) -> Result<(), Refusal> {
        if self.series.last() != Some(&series) {
            if self.series.len() == MACHINE_SERIES_MAX {
                return Err(Refusal);
            }
            self.series.push(series);
        }
        let place = self.machine.len();
        if place == STAGED_MACHINE_MAX {
            return Err(Refusal);
        }
        let series = self.series.len().strict_sub(1);
        self.machine
            .push(MachineStaged::new((series, place, second), value));
        Ok(())
    }

    /// Summarizes each line the seconds of `ticks`, of part `part`, draw from the values added,
    /// with the levels `levels` the file's facts name. Refuses a minute whose seconds draw a line
    /// no file holds, such as one of a CPU past the most a file names, which only a hand or a
    /// fault makes.
    fn summarize(
        &mut self,
        ticks: &[Tick],
        part: u32,
        levels: Option<[u32; 2]>,
    ) -> Result<(), Refusal> {
        let Self {
            series,
            machine,
            runs,
            second,
            labels,
            lines,
            counts,
            ..
        } = self;
        summarize_runs(machine, runs);
        labels.sort_unstable_by_key(|label| label.series);
        lines.clear();
        counts.clear();
        for (index, tick) in ticks.iter().enumerate() {
            summarize_gather(series, machine, index, runs, second)?;
            let readings = SecondReadings::new(tick, second, levels, labels);
            let name = name_of(tick, part);
            let span = usize_from_u32(name.offset.strict_div(10)); // floors
            counts.add(
                None,
                span,
                &Count {
                    ticks: 1,
                    evidence: readings.process_losses().total()?,
                },
            )?;
            let mut drawn = Ok(());
            line_each(&readings, |line| {
                drawn = drawn.and_then(|()| {
                    let value = line_value(line, &readings);
                    let evidence = readings.evidence(line, value.is_some());
                    // The reader can reconstruct a plain gap from the tick count.
                    // Preserve additional evidence even without a reading.
                    if matches!(line, Line::GpuDriver(_))
                        && value.is_none()
                        && evidence.dropped == 0
                        && evidence.refused == 0
                    {
                        return Ok(());
                    }
                    counts.add(Some(line), span, &Count { ticks: 1, evidence })?;
                    if let Some(value) = value {
                        summarize_add(lines, line, name, value)?;
                    }
                    Ok(())
                });
            });
            drawn?;
        }
        Ok(())
    }
}

/// The name of the readings of `tick`, of part `part`, in its minute.
fn name_of(tick: &Tick, part: u32) -> Name {
    Name {
        offset: minute_offset(tick.wall_ns),
        run: 0,
        part,
        tick: tick.tick,
    }
}

/// Puts in `runs` the range of `machine` each series' staged values lie in, in the order of the
/// series, so a seal reads each staged value once over all the seconds.
fn summarize_runs(machine: &[MachineStaged], runs: &mut Vec<Range<usize>>) {
    runs.clear();
    let mut start = 0_usize;
    for run in machine.chunk_by(|left, right| left.series() == right.series()) {
        // Each run is a series the census listed, of at most MACHINE_SERIES_MAX.
        assert!(runs.len() < MACHINE_SERIES_MAX);
        let end = start.strict_add(run.len());
        runs.push(start..end);
        start = end;
    }
}

/// Gathers into `second` the whole-Mac values of second `index` from the runs `runs` of
/// `machine`, in the order of their series, keeping the first of a series a second holds twice,
/// as the series' column does, and moves each run past the second. Refuses a second of more
/// values than an open file's second holds.
fn summarize_gather(
    series: &[Series],
    machine: &[MachineStaged],
    index: usize,
    runs: &mut [Range<usize>],
    second: &mut Vec<MachineValue>,
) -> Result<(), Refusal> {
    second.clear();
    for run in runs {
        let values = &machine[run.clone()];
        let held = values
            .iter()
            .take_while(|staged| staged.second() == index)
            .count();
        if let Some(rest) = values.get(held) {
            // A series' values lie in the order of their seconds, and each gather moves its
            // run past its second, so no value of an earlier second is left.
            assert!(rest.second() > index);
        }
        if let Some(first) = values[..held].first() {
            if second.len() == MACHINE_VALUES_PER_SECOND_MAX {
                return Err(Refusal);
            }
            second.push(MachineValue {
                series: series[first.series()],
                value: first.value,
            });
        }
        run.start = run.start.strict_add(held);
    }
    Ok(())
}

/// Adds `line`'s value `value` of the second `name` names to its span. Refuses a line no file
/// holds, so the lines stay within `LINES_MAX`.
fn summarize_add(
    lines: &mut Vec<LineSpans>,
    line: Line,
    name: Name,
    value: f64,
) -> Result<(), Refusal> {
    if Line::of(line.code(), line.instance()) != Some(line) {
        return Err(Refusal);
    }
    let key = (line.code(), line.instance());
    let place = match lines.binary_search_by_key(&key, |one| (one.line.code(), one.line.instance()))
    {
        Ok(place) => place,
        Err(place) => {
            assert!(
                lines.len() < LINES_MAX,
                "each line a file holds is one of LINES_MAX"
            );
            let spans = [LineSummary::default(); SPANS];
            lines.insert(place, LineSpans { line, spans });
            place
        }
    };
    let span = usize_from_u32(name.offset / 10);
    lines[place].spans[span].add(value, name);
    Ok(())
}

impl MinuteFile {
    /// The minute at hand's place among the build's.
    fn source(&self) -> usize {
        let Some(index) = self.hour.source else {
            unreachable!("a build asks for a minute's summaries only once it has read its header");
        };
        index
    }

    /// The summaries of every line of the minute at hand, in the order of their codes and
    /// instances.
    fn hour_lines(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<&[LineSpans], ReadError> {
        let index = self.source();
        match self.hour.lines_held[index] {
            LinesHeld::Kept { start, end } => return Ok(&self.hour.lines_kept[start..end]),
            LinesHeld::Refused => return Err(ReadError::Refused),
            LinesHeld::Unread | LinesHeld::Again => {}
        }
        let lines = self.hour_lines_make(source)?.lines.len();
        let kept = &mut self.hour.lines_kept;
        if kept.len().strict_add(lines) > LINES_KEPT_MAX {
            self.hour.lines_held[index] = LinesHeld::Again;
            return Ok(&self.hour_lines_make(source)?.lines);
        }
        let start = kept.len();
        if let Some(room) = &self.hour.lines {
            kept.extend_from_slice(&room.lines);
        }
        let end = kept.len();
        self.hour.lines_held[index] = LinesHeld::Kept { start, end };
        Ok(&self.hour.lines_kept[start..end])
    }

    /// The room that holds the lines of the minute at hand and their counts, made now where it
    /// holds another's.
    fn hour_lines_make(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<&LinesRoom, ReadError> {
        let index = self.source();
        let Some(mut room) = self.hour.lines.take() else {
            unreachable!("only a reader of an hour's minutes summarizes lines");
        };
        let made = if self.hour.lines_of == Some(index) {
            Ok(())
        } else {
            self.hour.lines_of = None;
            self.lines_make(source, &mut room)
        };
        let room = self.hour.lines.insert(room);
        if let Err(error) = made {
            if error == ReadError::Refused {
                self.hour.lines_held[index] = LinesHeld::Refused;
            }
            return Err(error);
        }
        self.hour.lines_of = Some(index);
        Ok(room)
    }

    /// Reads the whole Mac's values of the minute at hand into `room` and summarizes its lines.
    fn lines_make(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        room: &mut LinesRoom,
    ) -> Result<(), ReadError> {
        let facts = facts_decode(&self.header.facts)?;
        let levels = facts
            .levels
            .map(|levels| levels.map(|level| level.logical_cpus));
        self.ticks_hold(source)?;
        room.labels.clear();
        let labels = &mut room.labels;
        self.labels_each(source, |series, number, _text| {
            labels.push(Label {
                series,
                number,
                text: 0..0,
            });
            Ok(())
        })?;
        room.series.clear();
        room.machine.clear();
        let mut added = Ok(());
        // A reading that is no line's, such as a sensor's key, has no summary.
        let wanted = |reading| machine_reading(reading).is_some();
        let mut refused = std::mem::take(&mut room.refused);
        refused.clear();
        let read =
            self.machine_values_each(source, wanted, &mut refused, |series, second, value| {
                added = added.and_then(|()| room.value_add(series, second, value));
            });
        let lacks = !refused.is_empty();
        room.refused = refused;
        read?;
        added?;
        // A line drawn without a reading the file holds would read less than the Mac did.
        if lacks {
            return Err(ReadError::Refused);
        }
        let part = self.header.part;
        Ok(room.summarize(&self.ticks, part, levels)?)
    }

    /// The counts behind the minute at hand's lines.
    pub(crate) fn hour_counts(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<&Counts, ReadError> {
        self.hour_lines_make(source).map(|room| &room.counts)
    }

    /// Hands `each` the code of each line the minute at hand draws, in rising order.
    pub(crate) fn hour_line_codes(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        each: impl FnMut(LineCode),
    ) -> Result<(), ReadError> {
        self.hour_lines(source)?
            .chunk_by(|left, right| left.line.code() == right.line.code())
            .filter_map(|lines| LineCode::of(lines[0].line.code()))
            .for_each(each);
        Ok(())
    }

    /// Hands `each` the summary of each instance of the line `line` of the minute at hand over
    /// each of its spans, and nothing for a line no second drew.
    pub(crate) fn hour_lines_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        line: LineCode,
        mut each: impl FnMut(u32, usize, &LineSummary),
    ) -> Result<(), ReadError> {
        let lines = self.hour_lines(source)?;
        let start = lines.partition_point(|one| one.line.code() < line.code());
        let own = lines[start..]
            .iter()
            .take_while(|one| one.line.code() == line.code());
        for one in own {
            for (span, summary) in one.spans.iter().enumerate() {
                each(one.line.instance(), span, summary);
            }
        }
        Ok(())
    }

    /// Hands `each` the summary of measure `measure` of each App, or process group, of the rows
    /// `rows` of the file's `owners` that `wanted` takes, over each of its spans it had a member
    /// in. An App's second is the sum of its process groups', since each of its members is in one
    /// of them. A column that fails its checks part way has handed out some of them.
    pub(crate) fn hour_owners_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (measure, by_group): (usize, bool),
        (owners, rows): (usize, Range<usize>),
        wanted: impl Fn(usize) -> bool,
        mut each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        if rows.start > rows.end || rows.end > owners {
            return Err(ReadError::Refused);
        }
        let mut group_rows = rows.clone();
        let mut groups = owners;
        let mut apps = std::mem::take(&mut self.hour.group_apps);
        apps.clear();
        if !by_group {
            let read = self.groups_each(source, owners, |app, _| apps.push(app));
            let first = |app: usize| apps.partition_point(|&of| usize_from_u32(of) < app);
            group_rows = first(rows.start)..first(rows.end);
            groups = apps.len();
            if let Err(error) = read {
                self.hour.group_apps = apps;
                return Err(error);
            }
        }
        let read = self.ticks_hold(source).and_then(|()| {
            let mut ticks = std::mem::take(&mut self.hour.ticks);
            ticks.clone_from(&self.ticks);
            let mut folding = OwnerFolding::new(measure, (&ticks, self.header.part));
            let owner_of = |group: usize| {
                if by_group {
                    group
                } else {
                    usize_from_u32(apps[group])
                }
            };
            let read = self.group_seconds_where(
                source,
                (measure, groups),
                group_rows,
                |group| wanted(owner_of(group)),
                |group, second, one| folding.add(owner_of(group), second, one, &mut each),
            );
            let read = read.and_then(|()| Ok(folding.end(&mut each)?));
            self.hour.ticks = ticks;
            read
        });
        self.hour.group_apps = apps;
        read
    }
}

/// The seconds of the owner a read is at, which it folds into the owner's spans once it reaches
/// the next.
struct OwnerFolding<'read> {
    measure: usize,
    ticks: &'read [Tick],
    /// The name of each tick's readings.
    names: [Name; SECONDS_MAX],
    owner: Option<usize>,
    seconds: [Observed; SECONDS_MAX],
}

impl<'read> OwnerFolding<'read> {
    fn new(measure: usize, (ticks, part): (&'read [Tick], u32)) -> Self {
        let none = Name {
            offset: 0,
            run: 0,
            part: 0,
            tick: 0,
        };
        let mut names = [none; SECONDS_MAX];
        for (name, tick) in names.iter_mut().zip(ticks) {
            *name = name_of(tick, part);
        }
        Self {
            measure,
            ticks,
            names,
            owner: None,
            seconds: [Observed::default(); SECONDS_MAX],
        }
    }

    /// Adds second `second` of one process group of `owner`, each owner's after the last one's.
    fn add(
        &mut self,
        owner: usize,
        second: usize,
        one: &Observed,
        each: &mut impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), Refusal> {
        if self.owner != Some(owner) {
            self.end(each)?;
            self.owner = Some(owner);
        }
        let held = &mut self.seconds[second];
        if held.has_member() {
            held.add(one)
        } else {
            *held = *one;
            Ok(())
        }
    }

    /// Hands `each` the spans of the owner at hand, if there is one. Refuses sums past what a
    /// minute's summary holds, so an hour's stay within its own.
    fn end(&mut self, each: &mut impl FnMut(usize, usize, &AppSummary)) -> Result<(), Refusal> {
        let Some(owner) = self.owner.take() else {
            return Ok(());
        };
        let kind = MEASURES[self.measure].kind;
        let mut spans = [None::<AppSummary>; SPANS];
        let ticks = self.ticks.iter().zip(&self.names);
        for (one, (tick, &name)) in self.seconds.iter_mut().zip(ticks) {
            if one.has_member() {
                let one = std::mem::take(one);
                let span = usize_from_u32(name.offset.strict_div(10)); // floors
                let summary = spans[span].get_or_insert_default();
                one.summary_add(summary, kind, tick.elapsed_ns, name)?;
            }
        }
        for (span, summary) in spans.iter().enumerate() {
            if let Some(summary) = summary {
                summary.check(MINUTE_SUM_MAX)?;
                summary.check_evidence()?;
                each(owner, span, summary);
            }
        }
        Ok(())
    }
}
