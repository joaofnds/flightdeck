//! The line of the recording's files each whole-Mac chart key draws, and the charts of a dashboard
//! drawn from those lines.
use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use num_traits::ToPrimitive;
use recording_files::level::Level;
use recording_files::lines::{CpuLevel, GpuStatistic, Line, LoadWindow};
use recording_files::machine::FANS_MAX;
use recording_files::read::{
    Evidence, FileFacts, High, Place, Points, ReadingName, on_threads_each,
};
use serde_json::{Value, json};

use super::{
    Coordinates, Domain, LineReach, NANOSECONDS_PER_SECOND, Observations, Panel, Peak,
    PerformanceLevel, Reading,
};
use crate::data::NamedReading;
use crate::live_graph_readings::{CoreCounts, line_units};
use crate::live_graphs::Graphs;

#[path = "live_files_apps.rs"]
mod apps;
#[path = "live_files_board_charts.rs"]
pub(crate) mod board_charts;
#[cfg(test)]
#[path = "live_files_projection_tests.rs"]
pub(crate) mod tests;

pub use apps::{
    AppColors, AppKeyed, AppsQuestions, BoardApp, BoardAsked, BoardLeaders, BoardRanks,
    BoardStarter, BoardStarters, BoardTable, CHART_LINES_MAX, COLORS_KEPT_BYTES_MAX, ColorsKept,
    LineRanged, MAIN_PROGRAM, Opened, OwnersDrawn, PROCESSES_MEASURE, PacedRange, REST_OF_MAC,
    RangePace, RangeRead, SizesKept, StackRoom, TableList, TableListed, WholeRanged,
    app_display_name, app_known, app_measures, app_name, app_program_name, apps_questions,
    board_asks, board_leader, board_ranked, board_rankings, measure_index, owner_name,
    ranked_with_table,
};
use apps::{board_total_lines, process_unread_mark};

/// The width of a chart's plot at the default window, in a Retina display's device pixels
/// (docs/recording-format.md, Which level a chart reads), at which the minutes it draws read each
/// second. The charts read for it until a frame measured the page's plots.
pub const PLOT_PIXELS: u32 = 568;

/// The most fans the readouts of a second read, every fan a Mac's files may hold.
const _: () = assert!(FANS_MAX == 10);

/// The second after the newest point of `points`, its reading's second or its span's last, where
/// a chart that follows the newest second ends, none where they hold no point.
#[must_use]
pub fn newest_end(points: &Points) -> Option<u64> {
    let newest = points.count().checked_sub(1)?;
    Some(points.wall_second(newest) + points.level().span_seconds())
}

/// Which charts of a page read the files.
#[derive(Clone, Copy, Debug)]
pub enum Shown<'a> {
    /// Every chart, before a frame has shown which are in view.
    Every,
    /// The charts of these ids, those a frame drew.
    Drawn(&'a BTreeSet<String>),
    /// Those a frame drew and those that stand on the page out of view.
    DrawnAndPlaced(&'a BTreeSet<String>, &'a BTreeSet<String>),
}

impl Shown<'_> {
    pub(crate) fn shows(self, id: &str) -> bool {
        match self {
            Self::Every => true,
            Self::Drawn(ids) => ids.contains(id),
            Self::DrawnAndPlaced(drawn, placed) => drawn.contains(id) || placed.contains(id),
        }
    }
}

impl Reading {
    fn file_line(&self, key: &str) -> Line {
        let Some(line) = line_of(self.resource, key, self.channel) else {
            unreachable!("the files hold no {key} line");
        };
        line
    }
}

/// The lines the `shown` ones of `graphs` read of the files: each line such a chart draws and each
/// the whole Mac's reading a chart by App ends at, once, with the count of the Mac's cores, where
/// the processor chart ends, and what tells a resting disk from one that gave no reading.
#[must_use]
pub fn page_lines(graphs: &Graphs, shown: Shown<'_>) -> Vec<Line> {
    let mut lines = vec![Line::LogicalCpus];
    let specifications = board_charts::board_specifications(graphs, board_charts::Mac::UNKNOWN);
    let drawn = specifications.iter().filter(|chart| shown.shows(&chart.id));
    let read = drawn.flat_map(|chart| &chart.lines);
    let read = read.map(|reading| reading.file_line(&reading.key));
    let read = read.flat_map(|line| std::iter::once(line).chain(line_counted(line)));
    for line in read.chain(board_total_lines(graphs, shown)) {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines
}

/// The line of how often the disk did what `line` gives the time of, which was not at all where it
/// had nothing to take the time of. None of any other line.
const fn line_counted(line: Line) -> Option<Line> {
    match line {
        Line::DiskReadLatency => Some(Line::DiskReads),
        Line::DiskWriteLatency => Some(Line::DiskWrites),
        _ => None,
    }
}

/// A reading the readouts of a second read, such as the facts of This Mac, where the summary of a
/// second keeps it: the object it sits in, its key, and its place in the key's list, as a chart's
/// reading names them.
struct Readout {
    resource: Option<&'static str>,
    key: &'static str,
    channel: Option<usize>,
    form: Form,
}

/// How the summary of a second keeps a reading.
#[derive(Clone, Copy)]
enum Form {
    Number,
    /// A whole number, as it keeps bytes, states and counts, which the readouts read only as one.
    Whole,
    /// Yes or no, as it keeps whether the battery charges, which its line reads as one or zero.
    Flag,
}

impl Readout {
    const fn machine(key: &'static str) -> Self {
        Self {
            resource: None,
            key,
            channel: None,
            form: Form::Number,
        }
    }

    const fn kept_as(self, form: Form) -> Self {
        Self { form, ..self }
    }

    const fn channel(key: &'static str, channel: usize) -> Self {
        Self {
            channel: Some(channel),
            ..Self::machine(key)
        }
    }

    const fn within(resource: &'static str, key: &'static str) -> Self {
        Self {
            resource: Some(resource),
            ..Self::machine(key)
        }
    }

    fn line(&self) -> Line {
        let Some(line) = line_of(self.resource, self.key, self.channel) else {
            unreachable!("the files hold no {} line", self.key);
        };
        line
    }
}

/// What the facts of This Mac read of a second. A key's channels come in order.
const READOUTS: [Readout; 33] = [
    Readout::channel("load_average", 0),
    Readout::channel("load_average", 1),
    Readout::channel("load_average", 2),
    Readout::machine("open_files").kept_as(Form::Whole),
    Readout::machine("open_files_percent"),
    Readout::machine("gpu_memory_in_use_bytes").kept_as(Form::Whole),
    Readout::machine("memory_wired_bytes").kept_as(Form::Whole),
    Readout::machine("memory_compressed_bytes").kept_as(Form::Whole),
    Readout::machine("memory_free_bytes").kept_as(Form::Whole),
    Readout::machine("memory_file_backed_bytes").kept_as(Form::Whole),
    Readout::machine("memory_purgeable_bytes").kept_as(Form::Whole),
    Readout::machine("swap_used_bytes").kept_as(Form::Whole),
    Readout::machine("swap_total_bytes").kept_as(Form::Whole),
    Readout::machine("pressure").kept_as(Form::Whole),
    Readout::machine("soc_celsius"),
    Readout::machine("thermal_state").kept_as(Form::Whole),
    Readout::channel("fan_rpm", 0),
    Readout::channel("fan_rpm", 1),
    Readout::channel("fan_rpm", 2),
    Readout::channel("fan_rpm", 3),
    Readout::channel("fan_rpm", 4),
    Readout::channel("fan_rpm", 5),
    Readout::channel("fan_rpm", 6),
    Readout::channel("fan_rpm", 7),
    Readout::channel("fan_rpm", 8),
    Readout::channel("fan_rpm", 9),
    Readout::within("battery", "charge_percent"),
    Readout::within("battery", "charging").kept_as(Form::Flag),
    Readout::within("battery", "health_percent"),
    Readout::within("battery", "cycle_count").kept_as(Form::Whole),
    Readout::within("battery", "adapter_watts").kept_as(Form::Whole),
    Readout::machine("recording_cpu_percent"),
    Readout::machine("recording_footprint_bytes").kept_as(Form::Whole),
];

/// The lines the readouts of a second read of the files.
#[must_use]
pub fn readout_lines() -> Vec<Line> {
    READOUTS.iter().map(Readout::line).collect()
}

/// What the readouts read of point `index` of `points`, which hold `readout_lines`, keyed as the
/// summary of a second keys them, with the Mac's uptime there.
#[must_use]
pub fn readout_summary(points: &Points, index: usize) -> Value {
    let mut summary = readout_summary_of(points.facts(), |line| point_value(points, index, line));
    // Whole seconds since boot, both clocks floored to the second, none where the boot is unknown
    // or later.
    let boot_second = points
        .boot_wall_ns()
        .map(|boot_wall_ns| boot_wall_ns / NANOSECONDS_PER_SECOND);
    let uptime_seconds = boot_second.and_then(|boot| points.wall_second(index).checked_sub(boot));
    summary["uptime_seconds"] = Value::from(uptime_seconds);
    summary
}

/// What point `index` of `points` reads of `line`: the mean of its seconds, or the highest of a
/// state macOS gives, since a second of a warning in ten is one, and a mean of states is none.
#[must_use]
pub fn point_value(points: &Points, index: usize, line: Line) -> Option<f64> {
    if line_units(line).format.names_states() {
        Some(points.high(index, line)?.value)
    } else {
        points.value(index, line)
    }
}

/// The readings the readouts read, keyed as the summary of a second keys them: the `facts` of the
/// Mac that recorded them, and each line's `value`.
#[must_use]
pub fn readout_summary_of(facts: Option<&FileFacts>, value: impl Fn(Line) -> Option<f64>) -> Value {
    let levels = facts.and_then(|facts| facts.levels.as_ref()).map(|levels| {
        levels
            .each_ref()
            .map(|level| json!({"name": level.name.as_str(), "logical_cpus": level.logical_cpus}))
    });
    let mut summary = json!({
        "performance_levels": levels,
        "machine_model": facts.and_then(|facts| facts.model.as_deref()),
        "machine_chip": facts.and_then(|facts| facts.chip.as_deref()),
        "machine_cpu_cores": facts.and_then(|facts| facts.cpu_cores),
        "machine_gpu_cores": facts.and_then(|facts| facts.gpu_cores),
        "machine_memory_bytes": facts.and_then(|facts| facts.memory_bytes),
    });
    for readout in &READOUTS {
        let number = value(readout.line());
        let number = match readout.form {
            Form::Number => number.map(Value::from),
            Form::Whole => number.and_then(|number| number.to_u64()).map(Value::from),
            Form::Flag => number.map(|number| Value::from(number != 0.0)),
        };
        readout_summary_put(&mut summary, readout, number.unwrap_or(Value::Null));
    }
    summary
}

/// Puts `number` where `summary` keeps `readout`.
fn readout_summary_put(summary: &mut Value, readout: &Readout, number: Value) {
    match (readout.resource, readout.channel) {
        (None, None) => summary[readout.key] = number,
        (Some(resource), None) => summary[resource][readout.key] = number,
        (None, Some(channel)) => {
            let list = &mut summary[readout.key];
            if list.is_null() {
                *list = Value::Array(Vec::new());
            }
            let Value::Array(list) = list else {
                unreachable!("a key with channels holds a list");
            };
            assert_eq!(list.len(), channel, "a key's channels come in order");
            list.push(number);
        }
        (Some(_), Some(_)) => unreachable!("no readout reads a channel within an object"),
    }
}

/// The charts of `graphs` over wall seconds `seconds`, the charts' range: the `shown` charts of
/// `points`, which hold their lines as a read that ends with the range gave them, then its charts
/// by owner `owners`, and the others with no reading, since they read none. Include the ticks in
/// cut spans when finding the inspected chart's peaks. Where `points` are of spans, each of
/// `owners` lets go of what it drew.
pub fn page_panels(
    graphs: &Graphs,
    points: &Points,
    owners: &mut [OwnersDrawn],
    (seconds, reach): (&Range<u64>, Option<&Range<u64>>),
    shown: Shown<'_>,
    inspected: Option<(&str, &[Points], &Range<u64>)>,
) -> Result<Vec<Rc<Panel>>, String> {
    let levels = files_levels(points);
    let mac = board_charts::Mac {
        levels: levels.as_ref(),
        memory_bytes: points.facts().and_then(|facts| facts.memory_bytes),
        cores: cpu_count(points),
    };
    let specifications = board_charts::board_specifications(graphs, mac);

    let mut charts = |seconds, reached| {
        let asked = (specifications.as_slice(), &mut *owners);
        files_panels(asked, (points, seconds), shown, reached)
    };
    let reached = reach.map(|reach| charts(reach, None)).transpose()?;
    let reached = reached.zip(reach);
    let cut = reached
        .as_ref()
        .map(|(panels, seconds)| Reached { panels, seconds });
    let mut panels = charts(seconds, cut)?;
    if let Some((reached, _)) = reached {
        assert_eq!(panels.len(), reached.len());
        for (panel, reached) in panels.iter_mut().zip(reached) {
            Rc::make_mut(panel).reach = Some(Arc::new(Rc::unwrap_or_clone(reached)));
        }
    }
    if let Some((id, edges, view)) = inspected
        && !edges.is_empty()
        && let Some(panel) = panels.iter_mut().find(|panel| panel.id == id)
    {
        let panel = Rc::make_mut(panel);
        if let Some(chart) = specifications.iter().find(|chart| chart.id == id) {
            for (line, reading) in panel.lines.iter_mut().zip(&chart.lines) {
                line.machine
                    .get_or_insert_with(|| (reading.file_line(&reading.key), reading.divisor));
            }
        }
        for line in &mut panel.lines {
            if let Some((source, divisor)) = line.machine {
                line.edge_peak = page_panels_edge_peak((edges, view), source, divisor);
            }
        }
    }

    Ok(panels)
}

/// The highest reading of `source` in wall seconds `view` that `edges` hold. A span that reaches
/// past the view may name a second outside it, which says nothing of the view.
fn page_panels_edge_peak(
    (edges, view): (&[Points], &Range<u64>),
    source: Line,
    divisor: f32,
) -> Option<NamedReading<f64>> {
    let mut highest: Option<(High, bool)> = None;
    for edge in edges {
        for index in 0..edge.count() {
            if let Some(reading) = edge.high(index, source)
                && view.contains(&reading.name.wall_second)
                && highest.is_none_or(|(high, _)| reading.value > high.value)
            {
                highest = Some((reading, edge.evidence(index, source).incomplete()));
            }
        }
    }

    let (reading, partial) = highest?;
    Some(NamedReading {
        value: reading.value / f64::from(divisor),
        place: reading.name,
        partial,
    })
}

/// The performance levels as the facts of the file that holds the newest of `points` name them.
fn files_levels(points: &Points) -> Option<[PerformanceLevel; 2]> {
    let levels = points.levels()?.each_ref().map(|level| PerformanceLevel {
        name: level.name.clone(),
        logical_cpus: level.logical_cpus,
    });
    crate::live_inventory::checked_levels(levels, cpu_count_read(points))
}

/// What the Mac that recorded `points` calls its fastest cores, none where its files don't say.
pub(crate) fn fastest_name(points: &Points) -> Option<String> {
    let [fastest, _] = files_levels(points)?;
    Some(fastest.name)
}

/// How many cores the Mac that recorded `points` has. Points that hold none of its readings, as
/// those of every process do, say it by the facts of their files.
pub(crate) fn cpu_count(points: &Points) -> Option<u64> {
    cpu_count_read(points)
        .or_else(|| {
            let levels = files_levels(points)?;
            Some(
                levels
                    .iter()
                    .map(|level| u64::from(level.logical_cpus))
                    .sum(),
            )
        })
        .or_else(|| points.facts()?.cpu_cores.map(u64::from))
}

/// How many cores of each kind the Mac that recorded `points` has.
pub(crate) fn core_counts(points: &Points) -> CoreCounts {
    let levels = files_levels(points);
    CoreCounts {
        all: cpu_count(points),
        levels: levels.map(|levels| levels.map(|level| u64::from(level.logical_cpus))),
    }
}

/// How many logical CPUs the newest of `points` that counts them has. The first tick after a missed
/// one counts none, since they are counted by how far their readings changed.
fn cpu_count_read(points: &Points) -> Option<u64> {
    if !points.lines().contains(&Line::LogicalCpus) {
        return None;
    }
    let mut newest_first = (0..points.count()).rev();
    let count = newest_first.find_map(|index| points.value(index, Line::LogicalCpus))?;
    count.to_u64()
}

/// The charts drawn over wall seconds that hold those of others to draw.
#[derive(Clone, Copy)]
struct Reached<'a> {
    panels: &'a [Rc<Panel>],
    seconds: &'a Range<u64>,
}

/// The charts of `specifications`, then the charts by owner `owners`, over the
/// whole spans of `points`' level inside wall seconds `seconds`, leaving out the points outside
/// them. A span the range's edge cuts draws nothing, since a range is any length the user picks
/// or drags. The charts by owner are cut from `reached` where given, since adding up what every
/// owner read takes most of the time a page's charts do.
fn files_panels(
    (specifications, owners): (&[super::Specification], &mut [OwnersDrawn]),
    (points, seconds): (&Points, &Range<u64>),
    shown: Shown<'_>,
    reached: Option<Reached<'_>>,
) -> Result<Vec<Rc<Panel>>, String> {
    let mut panels = Vec::with_capacity(specifications.len() + 1);
    let Some((drawn, domain)) = files_drawn(points, seconds) else {
        return files_panels_empty(specifications, owners, points.level());
    };

    let coordinates = files_panels_coordinates(&drawn, &domain)?;
    for specification in specifications {
        let panel = if shown.shows(&specification.id) {
            let mut panel = super::panels_panel(specification, &domain, &drawn, &coordinates)?;
            for (line, reading) in panel.lines.iter_mut().zip(&specification.lines) {
                let source = reading.file_line(&reading.key);
                files_panels_idle(line, source, &drawn);
                if points.level() == Level::Second {
                    continue;
                }

                line.machine = Some((source, reading.divisor));
                if specification.stack && reading.stack != Some(false) {
                    line.layer = Some(
                        (drawn.first..drawn.end)
                            .map(|index| {
                                let high = points.high(index, source)?;
                                Some(LineReach {
                                    high: high.value / f64::from(reading.divisor),
                                    peak: high.name,
                                })
                            })
                            .collect(),
                    );
                }
            }
            panel
        } else {
            super::empty_panel(specification)?
        };
        panels.push(Rc::new(panel));
    }
    let by_owner = if let Some(reached) = reached {
        files_panels_cut((owners, shown), &drawn, &coordinates, reached)?
    } else {
        let by_owner = on_threads_each(owners.iter_mut().collect(), |owners| {
            let panel = owners.panel(&domain, &drawn, &coordinates, shown);
            if points.level() > Level::Second {
                owners.points_let_go();
            }
            panel
        });
        let mut by_owner = by_owner.into_iter().collect::<Result<Vec<_>, _>>()?;
        process_unread_mark(owners, &mut by_owner);
        by_owner
    };
    panels.extend(by_owner.into_iter().map(Rc::new));
    Ok(panels)
}

/// The charts by owner `owners` at the points `drawn`, cut from those of `reached`.
fn files_panels_cut(
    (owners, shown): (&[OwnersDrawn], Shown<'_>),
    drawn: &FilesPoints<'_>,
    coordinates: &Coordinates,
    reached: Reached<'_>,
) -> Result<Vec<Panel>, String> {
    let Some((whole, _)) = files_drawn(drawn.points, reached.seconds) else {
        unreachable!("the seconds reached hold the points drawn");
    };
    let places = drawn.first.strict_sub(whole.first)..drawn.end.strict_sub(whole.first);
    assert!(places.end <= whole.count());
    let panels = &reached.panels[reached.panels.len() - owners.len()..];
    let cut = owners.iter().zip(panels).map(|(owners, panel)| {
        if owners.draws(shown) {
            Ok(super::panel_cut(panel, &places, coordinates))
        } else {
            owners.empty_panel()
        }
    });
    cut.collect()
}

/// The charts `files_panels` gives where no point stands in the range.
fn files_panels_empty(
    specifications: &[super::Specification],
    owners: &[OwnersDrawn],
    level: Level,
) -> Result<Vec<Rc<Panel>>, String> {
    let mut panels = Vec::with_capacity(specifications.len() + owners.len());
    for specification in specifications {
        let mut panel = super::empty_panel(specification)?;
        if level != Level::Second {
            // A peak picked in a span the range cuts reads its own tick with no point drawn.
            for (line, reading) in panel.lines.iter_mut().zip(&specification.lines) {
                line.machine = Some((reading.file_line(&reading.key), reading.divisor));
            }
        }
        panels.push(Rc::new(panel));
    }
    for owners in owners {
        panels.push(Rc::new(owners.empty_panel()?));
    }
    Ok(panels)
}

/// Marks the points of `line` at which the part of the Mac that `source` reads did nothing. Only
/// ticks without a measured mean can be idle. Keep their chart-local indices so that cropping a
/// recording leaves the marks beside their ticks. A summary does not keep which of its seconds were
/// idle, but the disk did nothing in one that counts no operation and lost no reading.
fn files_panels_idle(line: &mut crate::data::Line, source: Line, drawn: &FilesPoints<'_>) {
    let points = drawn.points;
    let counted = line_counted(source);
    if !matches!(source, Line::CpuLevelFrequency(_)) && counted.is_none() {
        return;
    }

    let seconds = points.level() == Level::Second;
    let idle = |mark: &&u16| {
        let index = drawn.first + usize::from(**mark);
        if seconds {
            return points.idle_at(index, source);
        }
        let none = |line| {
            let evidence = points.evidence(index, line);
            let whole = points.seconds_read(index, line) == points.ticks(index)
                && evidence.refused == 0
                && evidence.dropped == 0;
            whole && points.value(index, line).is_some_and(|count| count <= 0.0)
        };
        points.value(index, source).is_none() && counted.is_some_and(none)
    };
    line.idle = line.partial.iter().filter(idle).copied().collect();
}

/// The point of the charts drawn of `points` over wall seconds `seconds` that shows wall second
/// `second`: where they draw readings and `name` names one, the point of that reading, and
/// otherwise the newest whose reading or span holds the second, since a span has no one reading.
/// None where no point drawn shows it.
#[must_use]
pub fn files_point_index(
    points: &Points,
    seconds: &Range<u64>,
    second: u64,
    name: Option<ReadingName>,
) -> Option<usize> {
    let (drawn, domain) = files_drawn(points, seconds)?;
    if !(domain.first..domain.end).contains(&second) {
        return None;
    }
    let end = points.count_before(second + 1);
    let index = match name {
        Some(name) if points.level() == Level::Second => {
            assert_eq!(name.wall_second, second);
            (points.count_before(second)..end).find(|&index| points.place(index).name() == name)?
        }
        _ => {
            let last = end.checked_sub(1)?;
            // The point before a gap ends short of the pointer.
            (second - points.wall_second(last) < domain.stride).then_some(last)?
        }
    };
    index.checked_sub(drawn.first)
}

/// The wall seconds point `index` of the charts drawn of `points` over wall seconds `seconds`
/// stands for, its reading's second or its span. None where the charts draw no such point.
#[must_use]
pub fn files_point_seconds(
    points: &Points,
    seconds: &Range<u64>,
    index: usize,
) -> Option<Range<u64>> {
    let (drawn, domain) = files_drawn(points, seconds)?;
    (index < drawn.count()).then(|| {
        let first = drawn.wall_second(index);
        first..first + domain.stride
    })
}

/// The points of `points` the charts over wall seconds `seconds` draw, those of the whole spans of
/// `points`' level inside them, and the seconds those spans cover: none where no span lies whole
/// inside them or `points` hold none.
fn files_drawn<'points>(
    points: &'points Points,
    seconds: &Range<u64>,
) -> Option<(FilesPoints<'points>, Domain)> {
    let whole = files_whole_spans(points, seconds);
    if points.count() == 0 || whole.is_empty() {
        return None;
    }

    let domain = Domain::spanning(&whole, points.level().span_seconds());
    let first = points.count_before(domain.first);
    let end = points.count_before(domain.end);
    Some((FilesPoints { points, first, end }, domain))
}

/// The wall seconds of the whole spans of `points`' level inside wall seconds `seconds`, which the
/// charts draw and rank their owners over: empty where no span lies whole inside them.
pub(crate) fn files_whole_spans(points: &Points, seconds: &Range<u64>) -> Range<u64> {
    let stride = points.level().span_seconds();
    let start = seconds.start.div_ceil(stride).strict_mul(stride);
    // Floors the end, so the last span lies whole inside the range.
    let end = seconds.end / stride * stride;
    start..end.max(start)
}

/// The wall seconds the charts show for a range of wall seconds `seconds` read at `level`: the
/// range, or where no span lies whole inside it, as in a few seconds of an hour whose single
/// seconds have gone, those of the spans that hold it.
pub(crate) fn files_seconds_shown(level: Level, seconds: &Range<u64>) -> Range<u64> {
    let stride = level.span_seconds();
    // Rounds the start up and the end down, to the first whole span and past the last.
    let whole = seconds.start.div_ceil(stride)..seconds.end / stride;
    if whole.is_empty() {
        return files_spans_over(level, seconds);
    }
    seconds.clone()
}

/// The wall seconds of the spans of `level` that hold any of wall seconds `seconds`.
pub(crate) fn files_spans_over(level: Level, seconds: &Range<u64>) -> Range<u64> {
    let stride = level.span_seconds();
    let start = seconds.start / stride * stride; // floors to the span the first second is in
    start..seconds.end.div_ceil(stride).strict_mul(stride)
}

/// A chart cannot extend past the longest retention period.
const SPAN_SECONDS_MAX: u64 = recording_files::retention::RetentionPeriod::SECONDS_MAX;

impl Domain {
    /// The wall seconds `seconds`, a chart's range, each reading of which stands for `stride`
    /// seconds, a read's level's span. The range starts and ends on a span's edge, so each span
    /// lies whole inside it or wholly outside.
    fn spanning(seconds: &std::ops::Range<u64>, stride: u64) -> Self {
        let span = seconds.end - seconds.start;
        assert!(span > 0);
        assert!(span <= SPAN_SECONDS_MAX);
        assert!(stride > 0);
        assert!(seconds.start.is_multiple_of(stride));
        assert!(seconds.end.is_multiple_of(stride));
        Self {
            first: seconds.start,
            end: seconds.end,
            span,
            stride,
        }
    }
}

/// Where each of `points` sits in `domain`, its segment and, where it is a reading, the reading
/// it is. The newest point is selected.
fn files_panels_coordinates(
    points: &FilesPoints<'_>,
    domain: &Domain,
) -> Result<Coordinates, String> {
    let count = points.count();
    let mut positions = Vec::with_capacity(count);
    for index in 0..count {
        positions.push(domain.position(points.wall_ns(index)?)?);
    }
    let (segments, places, recorded) = if points.points.level() == Level::Second {
        let (segments, places) = files_panels_coordinates_readings(points);
        (segments, Some(places.into()), None)
    } else {
        // A span can hold the readings of several runs, and the chart breaks its line where no
        // reading covers a span.
        let recorded = (points.first..points.end).map(|index| points.points.ticks(index));
        (vec![0; count], None, Some(recorded.collect()))
    };

    Ok(Coordinates {
        window: crate::chart_axes::TimeWindow {
            first: domain.first,
            span: domain.span,
        },
        thinning: domain.thinning(),
        positions,
        segments,
        places,
        recorded,
        selected_index: count.checked_sub(1),
    })
}

/// The segment of each of `points`, readings of the second level, numbered from zero and one more
/// at each change of run, since a chart breaks its line where neighbouring points' segments
/// differ, and the reading each is.
fn files_panels_coordinates_readings(points: &FilesPoints<'_>) -> (Vec<u64>, Vec<Peak>) {
    let count = points.count();
    let mut segments = Vec::with_capacity(count);
    let mut places = Vec::with_capacity(count);
    let mut segment_count = 0_u64;
    let mut previous: Option<&Place> = None;
    for index in 0..count {
        let place = points.place(index);
        places.push(place.name());
        if previous.is_none_or(|previous| previous.run != place.run) {
            segment_count += 1;
        }
        segments.push(segment_count - 1);
        previous = Some(place);
    }
    (segments, places)
}

/// The line of the files that a chart's reading of `key` on `channel` draws, where `resource`
/// names the page's device, or `None` where the files hold no such line.
pub(crate) fn line_of(resource: Option<&str>, key: &str, channel: Option<usize>) -> Option<Line> {
    match (resource, channel) {
        (None, None) => line_of_machine(key),
        (None, Some(channel)) => line_of_channel(key, channel),
        (Some("storage"), None) => line_of_storage(key),
        (Some("battery"), None) => line_of_battery(key),
        _ => None,
    }
}

fn line_of_machine(key: &str) -> Option<Line> {
    let line = match key {
        "cpu_percent" => Line::CpuBusy,
        "logical_cpu_count" => Line::LogicalCpus,
        "open_files" => Line::OpenFiles,
        "open_files_percent" => Line::OpenFilesShare,
        "cpu_celsius" => Line::CpuCelsius,
        "gpu_active_percent" => Line::GpuActive,
        "gpu_device_percent" => Line::GpuDriver(GpuStatistic::DevicePercent),
        "gpu_renderer_percent" => Line::GpuDriver(GpuStatistic::RendererPercent),
        "gpu_tiler_percent" => Line::GpuDriver(GpuStatistic::TilerPercent),
        "gpu_driver_in_use_bytes" => Line::GpuDriver(GpuStatistic::DriverInUseBytes),
        "gpu_tiled_scene_bytes" => Line::GpuDriver(GpuStatistic::TiledSceneBytes),
        "gpu_allocated_pb_size" => Line::GpuDriver(GpuStatistic::AllocatedPBSize),
        "gpu_split_scene_count" => Line::GpuDriver(GpuStatistic::SplitSceneCount),
        "gpu_recovery_count" => Line::GpuDriver(GpuStatistic::RecoveryCount),
        "gpu_watts" => Line::GpuPower,
        "gpu_memory_in_use_bytes" => Line::GpuMemoryInUse,
        "gpu_memory_allocated_bytes" => Line::GpuMemoryAllocated,
        "gpu_celsius" => Line::GpuCelsius,
        "memory_app_bytes" => Line::MemoryApp,
        "memory_wired_bytes" => Line::MemoryWired,
        "memory_compressed_bytes" => Line::MemoryCompressed,
        "memory_total_bytes" => Line::MemoryTotal,
        "memory_used_bytes" => Line::MemoryUsed,
        "pressure" => Line::MemoryPressure,
        "swap_used_bytes" => Line::SwapUsed,
        "swap_total_bytes" => Line::SwapTotal,
        "swap_in_bytes_per_second" => Line::SwapIn,
        "swap_out_bytes_per_second" => Line::SwapOut,
        "memory_pageins_per_second" => Line::Pageins,
        "memory_compressions_per_second" => Line::Compressions,
        "memory_decompressions_per_second" => Line::Decompressions,
        "memory_free_bytes" => Line::MemoryFree,
        "memory_file_backed_bytes" => Line::MemoryFileBacked,
        "memory_purgeable_bytes" => Line::MemoryPurgeable,
        "power_watts" => Line::Power,
        "power_remainder_watts" => Line::PowerRemainder,
        "soc_celsius" => Line::SocCelsius,
        "fan_mean_rpm" => Line::FanMean,
        "thermal_pressure" => Line::ThermalPressure,
        "thermal_state" => Line::ThermalState,
        "network_rx_bps" => Line::NetworkReceived,
        "network_tx_bps" => Line::NetworkSent,
        "network_rx_tx_bps" => Line::NetworkReceivedSent,
        "network_rx_packets_per_second" => Line::NetworkReceivedPackets,
        "network_tx_packets_per_second" => Line::NetworkSentPackets,
        "network_rx_errors_per_second" => Line::NetworkReceiveErrors,
        "network_tx_errors_per_second" => Line::NetworkSendErrors,
        "recording_cpu_percent" => Line::RecordingCpu,
        "recording_footprint_bytes" => Line::RecordingFootprint,
        _ => return None,
    };
    Some(line)
}

/// The line of a key a chart reads once for each channel, which numbers the performance levels
/// from the fastest, the load averages' windows from the shortest, and the fans.
fn line_of_channel(key: &str, channel: usize) -> Option<Line> {
    match key {
        "cpu_level_percent" => line_of_channel_level(channel).map(Line::CpuLevelBusy),
        "cpu_level_ghz" => line_of_channel_level(channel).map(Line::CpuLevelFrequency),
        "load_average" => match channel {
            0 => Some(Line::LoadAverage(LoadWindow::One)),
            1 => Some(Line::LoadAverage(LoadWindow::Five)),
            2 => Some(Line::LoadAverage(LoadWindow::Fifteen)),
            _ => None,
        },
        "logical_cpu_percent" => {
            Line::of(Line::LogicalCpuBusy(0).code(), u32::try_from(channel).ok()?)
        }
        // A channel past the fans a file holds names no line.
        "fan_rpm" => Line::of(Line::FanSpeed(0).code(), u32::try_from(channel).ok()?),
        _ => None,
    }
}

fn line_of_channel_level(channel: usize) -> Option<CpuLevel> {
    match channel {
        0 => Some(CpuLevel::Fastest),
        1 => Some(CpuLevel::Slower),
        _ => None,
    }
}

fn line_of_storage(key: &str) -> Option<Line> {
    let line = match key {
        "read_bps" => Line::DiskRead,
        "write_bps" => Line::DiskWritten,
        "read_ops_per_second" => Line::DiskReads,
        "write_ops_per_second" => Line::DiskWrites,
        "read_mean_ms" => Line::DiskReadLatency,
        "write_mean_ms" => Line::DiskWriteLatency,
        "read_errors_per_second" => Line::DiskReadErrors,
        "write_errors_per_second" => Line::DiskWriteErrors,
        "read_write_bps" => Line::DiskReadWritten,
        _ => return None,
    };
    Some(line)
}

fn line_of_battery(key: &str) -> Option<Line> {
    match key {
        "charge_percent" => Some(Line::BatteryCharge),
        "power_watts" => Some(Line::BatteryPower),
        "charging" => Some(Line::BatteryCharging),
        "health_percent" => Some(Line::BatteryHealth),
        "cycle_count" => Some(Line::BatteryCycles),
        "adapter_watts" => Some(Line::BatteryAdapter),
        _ => None,
    }
}

/// The points the chart draws: those of `points` from `first` up to `end`.
struct FilesPoints<'points> {
    points: &'points Points,
    first: usize,
    end: usize,
}

impl FilesPoints<'_> {
    fn place(&self, index: usize) -> &Place {
        self.points.place(self.first + index)
    }

    /// The wall second of the point's reading, or its span's first.
    fn wall_second(&self, index: usize) -> u64 {
        self.points.wall_second(self.first + index)
    }
}

impl Observations for FilesPoints<'_> {
    type Source = Line;

    fn source(&self, reading: &Reading) -> Line {
        reading.file_line(&reading.key)
    }

    fn count(&self) -> usize {
        self.end - self.first
    }

    /// When the point's reading was taken, or its span's first second.
    fn wall_ns(&self, index: usize) -> Result<u64, String> {
        if self.points.level() == Level::Second {
            Ok(self.place(index).wall_ns)
        } else {
            Ok(self.points.wall_second(self.first + index) * NANOSECONDS_PER_SECOND)
        }
    }

    fn value(&self, line: Line, index: usize) -> (Option<f32>, Evidence) {
        // A line's value is finite, and no line a page reads comes near an f32's largest, so
        // narrowing it only rounds.
        let value = self.points.value(self.first + index, line);
        let evidence = self.points.evidence(self.first + index, line);
        (value.and_then(|value| value.to_f32()), evidence)
    }

    fn seconds_read(&self, line: Line, index: usize) -> u64 {
        self.points.seconds_read(self.first + index, line)
    }

    /// The highest reading of the span a point stands for, named as the files name it. A point of
    /// the second level stands for its own reading alone, which is then its highest.
    fn reach(&self, line: Line, index: usize) -> Option<LineReach> {
        let high = self.points.high(self.first + index, line)?;
        Some(LineReach {
            high: high.value,
            peak: high.name,
        })
    }
}
