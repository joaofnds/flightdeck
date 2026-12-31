use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use num_traits::ToPrimitive;
use recording_files::read::Evidence;

use crate::charts::board::BoardForm;
use crate::data::{Line, LineExtremes, LineReach, Panel, Peak, narrow_mark};
use crate::live_inventory::PerformanceLevel;

#[path = "live_files_projection.rs"]
pub(crate) mod files_projection;
pub(crate) use files_projection::files_spans_over;
pub use files_projection::{
    AppKeyed, AppsQuestions, BoardApp, BoardAsked, BoardLeaders, BoardRanks, BoardStarter,
    BoardStarters, BoardTable, CHART_LINES_MAX, LineRanged, MAIN_PROGRAM, Opened, OwnersDrawn,
    PLOT_PIXELS, PROCESSES_MEASURE, PacedRange, REST_OF_MAC, RangePace, RangeRead, Shown,
    StackRoom, TableList, TableListed, WholeRanged, app_display_name, app_known, app_measures,
    app_name, app_program_name, apps_questions, board_asks, board_leader, board_ranked,
    board_rankings, files_point_index, files_point_seconds, measure_index, newest_end, owner_name,
    page_lines, page_panels, ranked_with_table, readout_lines, readout_summary, readout_summary_of,
};

/// The charts of a board, few enough that the lookups of a chart by its id stay short.
pub const BOARD_PANELS_MAX: usize = crate::live_graphs::DASHBOARD_GRAPHS_MAX;
const GIBIBYTE: f32 = 1_073_741_824.0;
/// What a cell of a chart of states that no reading read names as its reading, which no hold of
/// it reaches, since the cell reads nothing.
const PLACE_UNREAD: Peak = Peak {
    wall_second: 0,
    run: [0; 16],
    part: 0,
    tick: 0,
};
const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;

/// The chart of `specification` with its lines and no readings.
fn empty_panel(specification: &Specification) -> Result<Panel, String> {
    let coordinates = Coordinates {
        window: crate::chart_axes::TimeWindow { first: 0, span: 1 },
        thinning: crate::data::Thinning {
            detail_first: 0,
            seconds: 1,
        },
        positions: Vec::new(),
        segments: Vec::new(),
        places: Some(Vec::new().into()),
        recorded: None,
        selected_index: None,
    };
    // One second, which holds no reading, so a state chart draws as its timeline.
    let domain = Domain {
        first: 0,
        end: 1,
        span: 1,
        stride: 1,
    };

    let mut panel = panels_panel(specification, &domain, &Unread, &coordinates)?;
    // No reading names the seconds a chart spans yet.
    panel.window = None;
    panel.thinning = None;
    Ok(panel)
}

/// The observations of a chart before its first reading.
struct Unread;

impl Observations for Unread {
    type Source = ();

    fn source(&self, _: &Reading) {}

    fn count(&self) -> usize {
        0
    }

    fn wall_ns(&self, _: usize) -> Result<u64, String> {
        unreachable!("a chart without a reading has none to ask for")
    }

    fn value(&self, (): (), _: usize) -> (Option<f32>, Evidence) {
        unreachable!("a chart without a reading has none to ask for")
    }

    fn seconds_read(&self, (): (), _: usize) -> u64 {
        unreachable!("a chart without a reading has none to ask for")
    }

    fn reach(&self, (): (), _: usize) -> Option<LineReach> {
        unreachable!("a chart without a reading has none to ask for")
    }
}

/// The panel of `specification` with the cells its timeline kind adds.
fn panels_panel<O: Observations + ?Sized>(
    specification: &Specification,
    domain: &Domain,
    points: &O,
    coordinates: &Coordinates,
) -> Result<Panel, String> {
    let mut panel = panel(specification, points, coordinates);
    match &specification.board.form {
        BoardForm::States(rows) => {
            states_cells(&mut panel, rows, (domain, points, coordinates))?;
        }
        BoardForm::Cores(_) | BoardForm::Lines => {}
    }

    Ok(panel)
}

struct Domain {
    first: u64,
    end: u64,
    span: u64,
    /// The seconds each reading stands for.
    stride: u64,
}

struct Coordinates {
    window: crate::chart_axes::TimeWindow,
    thinning: crate::data::Thinning,
    positions: Vec<f32>,
    segments: Vec<u64>,
    /// The reading at each position, none where a position stands for a span of readings.
    places: Option<Arc<[Peak]>>,
    /// The seconds the recording holds of the span at each position, none where each is a reading.
    recorded: Option<Arc<[u64]>>,
    selected_index: Option<usize>,
}

struct Specification {
    id: Cow<'static, str>,
    title: Cow<'static, str>,
    unit: &'static str,
    lines: Vec<Reading>,
    stack: bool,
    fill: f32,
    help: Option<String>,
    /// How the chart draws on a board.
    board: crate::charts::board::BoardPlot,
}

struct Reading {
    key: Cow<'static, str>,
    name: Cow<'static, str>,
    color: &'static str,
    divisor: f32,
    negative: bool,
    stack: Option<bool>,
    fill: Option<f32>,
    channel: Option<usize>,
    resource: Option<&'static str>,
}

impl Domain {
    /// How the chart thins its readings.
    fn thinning(&self) -> crate::data::Thinning {
        crate::data::Thinning {
            detail_first: self.end,
            seconds: self.stride,
        }
    }

    fn position(&self, wall_ns: u64) -> Result<f32, String> {
        let second = wall_ns / NANOSECONDS_PER_SECOND;
        if !(self.first..self.end).contains(&second) {
            return Err("Live observation is outside the chart window".to_owned());
        }
        let seconds = (second - self.first)
            .to_f32()
            .ok_or("Live chart second exceeds f32")?;
        let span = self.span.to_f32().ok_or("Live chart span exceeds f32")?;
        let remainder =
            u32::try_from(wall_ns % NANOSECONDS_PER_SECOND).map_err(|error| error.to_string())?;
        let fraction = remainder
            .to_f32()
            .ok_or("Live chart fractional second exceeds f32")?
            / 1_000_000_000.0;
        Ok((seconds + fraction) / span)
    }
}

/// The observations a chart draws, oldest first.
trait Observations {
    /// What gives the values of one line. A chart asks for each line at every observation, so what
    /// its reading names is looked up once.
    type Source: Copy;

    fn source(&self, reading: &Reading) -> Self::Source;

    fn count(&self) -> usize;

    /// The wall clock of observation `index`, in nanoseconds.
    fn wall_ns(&self, index: usize) -> Result<u64, String>;

    /// What the line of `source` reads at observation `index`, before its divisor, and the evidence
    /// behind it.
    fn value(&self, source: Self::Source, index: usize) -> (Option<f32>, Evidence);

    /// How many of the seconds observation `index` stands for read the line of `source`.
    fn seconds_read(&self, source: Self::Source, index: usize) -> u64;

    /// How high it reached over what observation `index` stands for, before its divisor, or `None`
    /// where the observation stands only for itself.
    fn reach(&self, source: Self::Source, index: usize) -> Option<LineReach>;
}

/// What the line of `reading` reaches at each point, on the chart's scale. A stacked line has
/// none, since it reaches only as its whole stack does, and neither has a line none of whose
/// points stands for more than itself.
fn panel_extremes<O: Observations + ?Sized>(
    specification: &Specification,
    reading: &Reading,
    points: &O,
) -> Option<LineExtremes> {
    if specification.stack && reading.stack != Some(false) {
        return None;
    }

    let source = points.source(reading);
    let extremes = (0..points.count()).map(|index| {
        let reach = points.reach(source, index)?;
        Some(LineReach {
            high: reach.high / f64::from(reading.divisor),
            ..reach
        })
    });
    let extremes: LineExtremes = extremes.collect();
    extremes.iter().any(Option::is_some).then_some(extremes)
}

fn panel<O: Observations + ?Sized>(
    specification: &Specification,
    points: &O,
    coordinates: &Coordinates,
) -> Panel {
    Panel {
        id: specification.id.clone().into_owned(),
        title: specification.title.clone().into_owned(),
        unit: specification.unit.to_owned(),
        lines: panel_lines(specification, points).into(),
        stack: Some(specification.stack),
        fill: Some(specification.fill),
        help: specification.help.clone(),
        positions: Some(coordinates.positions.clone()),
        segments: Some(coordinates.segments.clone()),
        selected_index: coordinates.selected_index,
        window: Some(coordinates.window),
        places: coordinates.places.clone(),
        recorded: coordinates.recorded.clone(),
        board: specification.board.clone(),
        thinning: Some(coordinates.thinning),
        reading_seconds: crate::charts::TICK_SECONDS,
        reach: None,
    }
}

/// The panel `reached` at its points `places` alone, which stand where `coordinates` say.
fn panel_cut(reached: &Panel, places: &Range<usize>, coordinates: &Coordinates) -> Panel {
    assert_eq!(coordinates.positions.len(), places.len());
    let lines = reached.lines.iter();
    Panel {
        id: reached.id.clone(),
        title: reached.title.clone(),
        unit: reached.unit.clone(),
        lines: lines.map(|line| line.cut(places)).collect(),
        stack: reached.stack,
        fill: reached.fill,
        help: reached.help.clone(),
        positions: Some(coordinates.positions.clone()),
        segments: Some(coordinates.segments.clone()),
        selected_index: coordinates.selected_index,
        window: Some(coordinates.window),
        places: coordinates.places.clone(),
        recorded: coordinates.recorded.clone(),
        board: reached.board.clone(),
        thinning: Some(coordinates.thinning),
        reading_seconds: reached.reading_seconds,
        reach: None,
    }
}

fn panel_lines<O: Observations + ?Sized>(specification: &Specification, points: &O) -> Vec<Line> {
    let mut lines = Vec::with_capacity(specification.lines.len());
    for reading in &specification.lines {
        let mut values = Vec::with_capacity(points.count());
        let mut partial = Vec::new();
        let mut seconds_read = Vec::with_capacity(points.count());
        let source = points.source(reading);
        for index in 0..points.count() {
            let (value, evidence) = points.value(source, index);
            seconds_read.push(points.seconds_read(source, index));
            if evidence.incomplete() {
                // A loss that lasts marks every point after it too.
                if partial.is_empty() {
                    partial.reserve(points.count() - index);
                }
                partial.push(narrow_mark(index));
            }
            values.push(value.map(|value| value / reading.divisor));
        }
        lines.push(Line {
            name: reading.name.clone().into_owned(),
            legend_id: None,
            color: reading.color.to_owned(),
            values: values.into(),
            stack: reading.stack,
            negative: Some(reading.negative),
            fill: reading.fill,
            extremes: panel_extremes(specification, reading, points),
            partial,
            scant: scant(&seconds_read),
            idle: Vec::new(),
            absent: Vec::new(),
            unread: Vec::new(),
            combined: None,
            owner: None,
            machine: None,
            layer: None,
            edge_peak: None,
        });
    }

    lines
}

/// The points under half as many seconds of which read the line as of the fullest, by the seconds
/// `seconds_read` of each. A line read every few seconds is read in few of each, so its points are
/// held against each other and not the clock.
fn scant(seconds_read: &[u64]) -> Vec<usize> {
    let fullest = seconds_read.iter().copied().max().unwrap_or(0);
    let counts = seconds_read.iter().enumerate();
    counts
        .filter(|&(_, &count)| count > 0 && count.saturating_mul(2) < fullest)
        .map(|(index, _)| index)
        .collect()
}

fn reading(
    key: impl Into<Cow<'static, str>>,
    name: impl Into<Cow<'static, str>>,
    color: &'static str,
    divisor: f32,
) -> Reading {
    Reading {
        key: key.into(),
        name: name.into(),
        color,
        divisor,
        negative: false,
        stack: None,
        fill: None,
        channel: None,
        resource: None,
    }
}

/// The name of performance level `index` as `level_name` gives it, or its index where the
/// readings name no levels, so a chart keeps a line for each level before its first reading.
fn level_line_name(
    levels: Option<&[PerformanceLevel; 2]>,
    index: usize,
    level_name: fn(&PerformanceLevel) -> &str,
) -> Cow<'static, str> {
    match levels {
        Some(levels) => Cow::Owned(level_name(&levels[index]).to_owned()),
        None => Cow::Owned(format!("Core level {index}")),
    }
}

/// The cells of a chart of states, each of whose lines `rows` names in turn.
fn states_cells<O: Observations + ?Sized>(
    panel: &mut Panel,
    rows: &[crate::charts::states::StateRow],
    (domain, points, coordinates): (&Domain, &O, &Coordinates),
) -> Result<(), String> {
    assert_eq!(rows.len(), panel.lines.len());
    let cells = timeline_cells_laid_out(domain, points, coordinates)?;
    for (row, line) in rows.iter().zip(&mut panel.lines) {
        let state = |value: Option<f32>| value.and_then(|value| row.state(value));
        timeline_cells_fill(line, &cells, |line, index| {
            if row.ranks() {
                return timeline_cells_state(line, index, state);
            }
            (state(line.values[index]), None)
        });
    }
    timeline_cells_place(panel, &cells, coordinates)
}

/// Which reading each cell of a chart of states shows, the same for every line of it.
struct TimelineCells {
    count: usize,
    /// The index of each reading shown and its cell, a later one over those before it.
    readings: Vec<(usize, usize)>,
    selected: Option<usize>,
}

fn timeline_cells_laid_out<O: Observations + ?Sized>(
    domain: &Domain,
    points: &O,
    coordinates: &Coordinates,
) -> Result<TimelineCells, String> {
    assert!(domain.span.is_multiple_of(domain.stride));
    let count = usize::try_from(domain.span / domain.stride).map_err(|error| error.to_string())?;
    let mut readings = Vec::with_capacity(points.count());
    let mut selected = None;

    for index in 0..points.count() {
        let second = points.wall_ns(index)? / NANOSECONDS_PER_SECOND;
        let offset = second - domain.first;
        assert!(offset.is_multiple_of(domain.stride));
        let cell = usize::try_from(offset / domain.stride).map_err(|error| error.to_string())?;
        assert!(cell < count);
        if Some(cell) != selected {
            readings.push((index, cell));
        }
        if Some(index) == coordinates.selected_index {
            selected = Some(cell);
        }
    }

    Ok(TimelineCells {
        count,
        readings,
        selected,
    })
}

/// Lays the readings of `line` out in `cells`, each as `state` gives it.
fn timeline_cells_fill(
    line: &mut Line,
    cells: &TimelineCells,
    state: impl Fn(&Line, usize) -> (Option<f32>, Option<LineReach>),
) {
    let mut values = vec![None; cells.count];
    let mut reaches = vec![None; cells.count];
    let mut partial = vec![false; cells.count];
    for &(index, cell) in &cells.readings {
        let (value, named) = state(line, index);
        values[cell] = value;
        reaches[cell] = named;
        partial[cell] = line.partial_at(index);
    }

    let cells = partial.iter().enumerate();
    let partial = cells.filter(|(_, partial)| **partial);
    line.partial = partial.map(|(cell, _)| narrow_mark(cell)).collect();
    line.values = values.into();
    line.extremes = Some(reaches);
}

/// Stands the positions of `panel` in the middle of its cells, once its lines are laid out.
fn timeline_cells_place(
    panel: &mut Panel,
    cells: &TimelineCells,
    coordinates: &Coordinates,
) -> Result<(), String> {
    panel.places = coordinates.places.as_ref().map(|read| {
        let mut places = vec![PLACE_UNREAD; cells.count];
        for &(index, cell) in &cells.readings {
            places[cell] = read[index];
        }
        places.into()
    });
    // A cell shows the highest state of its seconds, which stands for all of them however few the
    // recording holds.
    panel.recorded = None;
    panel.positions = Some(timeline_cells_positions(cells.count)?);
    panel.segments = None;
    panel.selected_index = cells.selected;
    Ok(())
}

/// A state has no mean, so show the worst state the stretch reached. Name its reading only
/// where it differs from what the point itself read.
fn timeline_cells_state(
    line: &Line,
    index: usize,
    state: impl Fn(Option<f32>) -> Option<f32>,
) -> (Option<f32>, Option<LineReach>) {
    let own = state(line.values[index]);
    let reach = line.extremes.as_ref().and_then(|extremes| extremes[index]);
    let highest = reach.and_then(|reach| state(reach.high.to_f32()));
    let named = reach.filter(|_| highest.is_some() && highest != own);
    (highest.or(own), named)
}

/// Where each of `cell_count` equal cells across a chart's range stands, at its middle.
fn timeline_cells_positions(cell_count: usize) -> Result<Vec<f32>, String> {
    let cell_count_f32 = cell_count.to_f32().ok_or("Live chart cells exceed f32")?;

    (0..cell_count)
        .map(|cell| {
            let cell = cell.to_f32().ok_or("Live chart cell exceeds f32")?;
            Ok((cell + 0.5) / cell_count_f32)
        })
        .collect()
}
