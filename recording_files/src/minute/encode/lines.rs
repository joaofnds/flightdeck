//! The summary of each line a page reads of the whole Mac (docs/recording-format.md,
//! Summaries): each second's line values read by `crate::lines` from the whole-Mac values the
//! first staging pass staged, kept as floats, the first and the highest of each span.
use std::io;
use std::ops::Range;

use super::{MachineStaged, instance_spans_segment};
use crate::Refusal;
use crate::bounds::{LABELS_MAX, MACHINE_SERIES_MAX, MACHINE_VALUES_PER_SECOND_MAX};
use crate::column::Segments;
use crate::convert::usize_from_u32;
use crate::lines::counts::{Count, Counts};
use crate::lines::{LINES_MAX, Line, SecondReadings, line_each, line_value};
use crate::machine::Kind;
use crate::minute::{SPANS, minute_offset};
use crate::open_file::OpenTables;
use crate::second::{Label, MachineValue, Series};
use crate::summary::{Name, Named, Reading, SeriesSummary};

/// A line and the first and the highest of each of its six spans.
#[derive(Clone, Copy)]
pub(super) struct LineSpans {
    pub(super) line: Line,
    pub(super) spans: [SeriesSummary; SPANS],
}

/// The room a seal summarizes the lines in, taken at startup: where each staged series' values
/// not yet gathered lie, one second's whole-Mac values, the file's labels sorted by series, and
/// each line's spans in the order of its code and instance.
pub(super) struct LinesRoom {
    runs: Vec<Range<usize>>,
    second: Vec<MachineValue>,
    labels: Vec<Label>,
    pub(super) lines: Vec<LineSpans>,
    pub(super) counts: Counts,
}

impl LinesRoom {
    pub(super) fn new() -> Self {
        Self {
            runs: Vec::with_capacity(MACHINE_SERIES_MAX),
            second: Vec::with_capacity(MACHINE_VALUES_PER_SECOND_MAX),
            labels: Vec::with_capacity(LABELS_MAX),
            lines: Vec::with_capacity(LINES_MAX),
            counts: Counts::new(SPANS),
        }
    }

    /// Summarizes each line the seconds of `tables` draw, from the whole-Mac values `machine`
    /// staged of the series `series`, with the levels `levels` the file's facts name. Refuses a
    /// minute whose seconds draw a line no file holds, such as one of a CPU past the most a
    /// file names, which only a hand or a fault makes.
    pub(super) fn summarize(
        &mut self,
        tables: &OpenTables,
        levels: Option<[u32; 2]>,
        series: &[Series],
        machine: &[MachineStaged],
    ) -> Result<(), Refusal> {
        let Self {
            runs,
            second,
            labels,
            lines,
            counts,
        } = self;
        summarize_runs(machine, runs);
        labels.clear();
        labels.extend_from_slice(&tables.labels);
        labels.sort_unstable_by_key(|label| label.series);
        lines.clear();
        counts.clear();
        for (index, tick) in tables.ticks.iter().enumerate() {
            summarize_gather(series, machine, index, runs, second)?;
            let readings = SecondReadings::new(tick, second, levels, labels);
            let name = Name {
                offset: minute_offset(tick.wall_ns),
                run: 0,
                part: tables.part,
                tick: tick.tick,
            };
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

    /// The count of line codes the lines span, one summary column each.
    pub(super) fn columns_count(&self) -> usize {
        self.lines.chunk_by(same_code).count()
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
            let spans = [SeriesSummary::default(); SPANS];
            lines.insert(place, LineSpans { line, spans });
            place
        }
    };
    let reading = Reading::line(value);
    let span = usize_from_u32(name.offset / 10);
    lines[place].spans[span].add(Kind::Float, Named { reading, name });
    Ok(())
}

fn same_code(left: &LineSpans, right: &LineSpans) -> bool {
    left.line.code() == right.line.code()
}

/// The lines of one code, `lines`, as their column's segments: each instance, then its six
/// spans.
pub(super) fn line_summaries_segments(
    lines: &[LineSpans],
    segments: &mut impl Segments,
) -> io::Result<()> {
    for one in lines {
        instance_spans_segment(one.line.instance(), &one.spans, segments)?;
    }
    Ok(())
}

/// The lines `lines`, grouped by their code, one column each.
pub(super) fn line_columns(lines: &[LineSpans]) -> impl Iterator<Item = &[LineSpans]> {
    lines.chunk_by(same_code)
}
