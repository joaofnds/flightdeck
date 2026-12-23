use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use num_traits::ToPrimitive;
use recording_files::read::Evidence;
use serde_json::Value;

use crate::charts::board::BoardForm;
use crate::data::{Line, LineExtremes, LineReach, Panel, Peak};
use crate::live_inventory::PerformanceLevel;

#[path = "live_files_projection.rs"]
pub(crate) mod files_projection;
pub use files_projection::{
    APP_LIST_MEASURES, APP_LIST_ROUTE, AppKeyed, AppsPower, BesideLines, BoardApp, BoardAsked,
    BoardLeaders, BoardRanks, BoardTable, COMPUTER_ROUTE, ChosenGroups, EVERYTHING_ROUTE,
    FILES_ROUTES, OVERVIEW_PLOT_PIXELS, Opened, OwnersDrawn, Shown, TABLE_MEASURES, TableListed,
    app_display_name, app_measures_join, app_name, board_leader, board_ranked, board_rankings,
    files_point_index, files_point_seconds, measure_index, newest_end, page_app_groups,
    page_app_measures, page_app_totals, page_apps, page_group_measures, page_lines, page_panels,
    readout_app_measures, readout_lines, readout_summary, readout_summary_of,
};
#[path = "live_resource_projection.rs"]
mod resource_projection;

pub const OVERVIEW_PRIMARY_PANELS: usize = 6;
/// The Overview chart that sets load, power and heat side by side.
pub const CORRELATION_ID: &str = "live-correlation";
pub const OVERVIEW_PANELS_MAX: usize = 9;
pub const ROUTE_PANELS_MAX: usize = 7;
/// The charts of a board, few enough that the lookups of a chart by its id stay short.
pub const BOARD_PANELS_MAX: usize = crate::live_graphs::DASHBOARD_GRAPHS_MAX;
const _: () = assert!(OVERVIEW_PRIMARY_PANELS < OVERVIEW_PANELS_MAX);
const GIBIBYTE: f32 = 1_073_741_824.0;
/// The most fans a chart of fan speeds draws, every fan a Mac's files may hold.
pub(crate) const FAN_CHANNELS_MAX: usize = 10;
const _: () = assert!(recording_files::machine::FANS_MAX == 10);
/// What a cell of a chart of states that no reading read names as its reading, which no hold of
/// it reaches, since the cell reads nothing.
const PLACE_UNREAD: Peak = Peak {
    wall_second: 0,
    run: [0; 16],
    part: 0,
    tick: 0,
};
const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;

/// What `line` of the chart `panel` of `route` reads at `point`, a reading the chart draws no
/// point of, or `None` where the chart has no such line or the reading no such number.
pub fn reading_value(
    route: &str,
    panel: &str,
    line: usize,
    point: &Value,
) -> Result<Option<f32>, String> {
    // A chart by App names numbers the Mac's reading holds too, and they are not the App's.
    if route == "apps" {
        return Ok(None);
    }
    let points = &SummaryPoints {
        readings: std::slice::from_ref(point),
    };
    let specifications = specifications(route, points)?;
    let reading = specifications
        .iter()
        .find(|specification| specification.id == panel)
        .and_then(|specification| specification.lines.get(line));
    let Some(reading) = reading else {
        return Ok(None);
    };

    Ok(points
        .value(reading, 0)?
        .0
        .map(|value| value / reading.divisor))
}

/// Readings that stay JSON, keyed as the summary of a second keys them, as the one summary
/// `reading_value` reads, oldest first.
#[derive(Clone, Copy)]
pub(crate) struct SummaryPoints<'a> {
    pub(crate) readings: &'a [Value],
}

impl<'a> SummaryPoints<'a> {
    /// Points that hold no reading.
    const EMPTY: Self = Self { readings: &[] };

    fn last(&self) -> Option<&'a Value> {
        self.readings.last()
    }

    fn iter(&self) -> impl Iterator<Item = &'a Value> + use<'a> {
        self.readings.iter()
    }
}

/// The charts `route` shows, each with its lines and no readings, which the page lays out
/// before its first reading arrives so that reading moves nothing. The Apps page charts the
/// selected App, which only its readings name, so it has none.
pub fn empty_panels(route: &str) -> Result<Vec<Rc<Panel>>, String> {
    if route == "apps" {
        return Ok(Vec::new());
    }

    let specifications = specifications(route, &SummaryPoints::EMPTY)?;
    let mut result = Vec::with_capacity(specifications.len());
    for specification in &specifications {
        result.push(Rc::new(empty_panel(specification)?));
    }
    assert!(result.len() <= panels_limit(route, false));
    Ok(result)
}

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
        selected_index: None,
    };
    // One second, which holds no reading, so a state chart draws as its timeline.
    let domain = Domain {
        first: 0,
        end: 1,
        span: 1,
        recent_first: 0,
        stride: 1,
    };

    let mut panel = panels_panel(specification, &domain, &SummaryPoints::EMPTY, &coordinates)?;
    // No reading names the seconds a chart spans yet.
    panel.window = None;
    panel.thinning = None;
    Ok(panel)
}

/// The most panels a route shows, or the most a process scope shows.
fn panels_limit(route: &str, process: bool) -> usize {
    if process {
        return 8;
    }
    match route {
        "overview" => OVERVIEW_PANELS_MAX,
        EVERYTHING_ROUTE => BOARD_PANELS_MAX,
        _ => ROUTE_PANELS_MAX,
    }
}

/// The panel of `specification` with the cells its timeline kind adds.
fn panels_panel<O: Observations + ?Sized>(
    specification: &Specification,
    domain: &Domain,
    points: &O,
    coordinates: &Coordinates,
) -> Result<Panel, String> {
    let mut panel = panel(specification, points, coordinates)?;
    if specification.id == "live-memory-pressure" {
        pressure_cells(&mut panel, domain, points, coordinates)?;
    }
    if specification.id == THERMAL_PRESSURE_ID {
        thermal_cells(&mut panel, domain, points, coordinates)?;
    }
    if specification.id == "live-battery-charging" {
        resource_projection::charging_cells(&mut panel, domain, points, coordinates)?;
    }
    match specification.board.as_ref().map(|board| &board.form) {
        Some(BoardForm::States(rows)) => {
            states_cells(&mut panel, rows, (domain, points, coordinates))?;
        }
        Some(BoardForm::Cores(_)) => "cores".clone_into(&mut panel.kind),
        Some(BoardForm::Lines) | None => {}
    }

    Ok(panel)
}

#[must_use]
pub fn quantity(summary: &Value, key: &str, unit: &str, divisor: f32) -> String {
    if !divisor.is_finite() {
        return "Unavailable".to_owned();
    }
    if divisor <= 0.0 {
        return "Unavailable".to_owned();
    }
    match number(&summary[key]) {
        Ok(Some(value)) => quantity_text(value / divisor, unit),
        Ok(None) => "Unavailable".to_owned(),
        Err(error) => {
            eprintln!("flightdeck live quantity {key}: {error}");
            "Unavailable".to_owned()
        }
    }
}

/// A reading with fixed fraction digits, as the prototype's `hardwareReading` writes the
/// readings of its quantity lists, such as "58.1 °C" and "51.0%".
#[must_use]
pub fn hardware_reading(summary: &Value, key: &str, suffix: &str, digits: usize) -> String {
    match number(&summary[key]) {
        Ok(Some(value)) if value.is_finite() => format!("{}{suffix}", fixed_text(value, digits)),
        Ok(_) => "Unavailable".to_owned(),
        Err(error) => {
            eprintln!("flightdeck live hardware reading {key}: {error}");
            "Unavailable".to_owned()
        }
    }
}

struct Domain {
    first: u64,
    end: u64,
    span: u64,
    /// The first second of the full-detail readings. Seconds before it hold older readings that
    /// each stand for `stride` seconds.
    recent_first: u64,
    stride: u64,
}

struct Coordinates {
    window: crate::chart_axes::TimeWindow,
    thinning: crate::data::Thinning,
    positions: Vec<f32>,
    segments: Vec<u64>,
    /// The reading at each position, none where a position stands for a span of readings.
    places: Option<Arc<[Peak]>>,
    selected_index: Option<usize>,
}

struct Specification {
    id: Cow<'static, str>,
    title: Cow<'static, str>,
    unit: &'static str,
    lines: Vec<Reading>,
    maximum: Option<f32>,
    stack: bool,
    fill: f32,
    help: Cow<'static, str>,
    /// The line of text under the legend, as the prototype gives the battery's power flow.
    caption: Option<&'static str>,
    /// How the chart draws on a board, none on a page of its own.
    board: Option<crate::charts::board::BoardPlot>,
}

struct Reading {
    key: Cow<'static, str>,
    name: Cow<'static, str>,
    color: &'static str,
    divisor: f32,
    negative: bool,
    dashed: bool,
    stack: Option<bool>,
    fill: Option<f32>,
    unit: Option<&'static str>,
    channel: Option<usize>,
    resource: Option<&'static str>,
    axis: Option<&'static str>,
    follows: Option<&'static str>,
    /// The reading whose peaks stand for this line's, on a line whose own peaks are not the chart's
    /// to show: a stack's total, which holds the readings of one instant, on the stack's top line.
    reach: Option<&'static str>,
}

impl Domain {
    /// The seconds one cell of a chart of states covers: each reading's `stride` where every
    /// reading stands for that many, and each second otherwise.
    fn cell_seconds(&self) -> u64 {
        if self.recent_first == self.end {
            self.stride
        } else {
            1
        }
    }

    /// How the chart thins the readings before the full-detail ones.
    fn thinning(&self) -> crate::data::Thinning {
        crate::data::Thinning {
            detail_first: self.recent_first,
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

pub(crate) fn integer(value: &Value) -> Result<u64, String> {
    match value {
        Value::String(text) => {
            if text.len() > 20 {
                return Err("Live chart integer exceeds its bound".to_owned());
            }
            text.parse::<u64>().map_err(|error| error.to_string())
        }
        value => value
            .as_u64()
            .ok_or_else(|| "Missing live chart integer".to_owned()),
    }
}

fn number(value: &Value) -> Result<Option<f32>, String> {
    if value.is_null() {
        return Ok(None);
    }
    if value.is_object() {
        if value["overflowed"] == true {
            return Ok(None);
        }
        if value["measured_members"] == 0 {
            return Ok(None);
        }
        return scalar(&value["known"]);
    }
    scalar(value)
}

fn scalar(value: &Value) -> Result<Option<f32>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Number(_) => finite_number(value)
            .map(Some)
            .ok_or_else(|| "Nonfinite live chart quantity".to_owned()),
        _ => Err("Invalid live chart quantity".to_owned()),
    }
}

/// The number `value` holds, none where it holds no number or one past what an `f32` can hold.
pub(crate) fn finite_number(value: &Value) -> Option<f32> {
    value
        .as_f64()
        .and_then(|number| number.to_f32())
        .filter(|number| number.is_finite())
}

/// Keep small percentage changes distinct from a measured zero on the chart.
pub(crate) fn comparison_text(value: f32, unit: &str, signed: bool) -> String {
    if value != 0.0 && value.abs() < 0.000_001 && (unit.starts_with('%') || unit == "pp") {
        return if signed {
            format!("{value:+.2e} {unit}")
        } else {
            format!("{value:.2e} {unit}")
        };
    }
    let mut text = quantity_text(value, unit);
    if signed && value > 0.0 {
        text.insert(0, '+');
    }

    text
}

/// A reading as the prototype's `axisValue` writes it: a unit below 1 takes its smaller
/// prefix, a count from 1000 takes k or M, and the number has no decimals at zero or from 100,
/// one from 1, and two significant digits below 1, with thousands grouped.
pub(crate) fn quantity_text(value: f32, unit: &str) -> String {
    if !value.is_finite() {
        return "Unavailable".to_owned();
    }
    let (value, unit) = quantity_text_scaled(value, unit);
    let number = quantity_text_number(value);
    if unit.is_empty() {
        return number;
    }
    if unit.starts_with('%') {
        return format!("{number}{unit}");
    }
    if number == "1"
        && matches!(
            unit.as_str(),
            "work items" | "files" | "threads" | "sockets"
        )
    {
        return format!("{number} {}", unit.trim_end_matches('s'));
    }
    format!("{number} {unit}")
}

fn quantity_text_scaled(value: f32, unit: &str) -> (f32, String) {
    let magnitude = value.abs();
    // The prototype's `plotUnit` writes every percent unit, such as "% of one core", as "%".
    let unit = if unit.starts_with('%') { "%" } else { unit };
    match unit {
        "W" if magnitude == 0.0 => (value, "W".into()),
        "W" if magnitude < 1.0 => (value * 1000.0, "mW".into()),
        "GiB" if magnitude == 0.0 => (value, "B".into()),
        "GiB" if magnitude < 1.0 => (value * 1024.0, "MiB".into()),
        "MB/s" if magnitude < 0.001 => (value * 1_000_000.0, "B/s".into()),
        "MB/s" if magnitude < 1.0 => (value * 1000.0, "kB/s".into()),
        "GHz" if magnitude < 1.0 => (value * 1000.0, "MHz".into()),
        "" | "rpm" | "ops/s" | "work items" | "pps" | "/s" | "files" | "threads" | "sockets"
            if magnitude >= 1000.0 =>
        {
            let (scale, prefix) = if magnitude >= 1_000_000.0 {
                (1_000_000.0, "M")
            } else {
                (1000.0, "k")
            };
            let unit = if unit.is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix} {unit}")
            };
            (value / scale, unit)
        }
        _ => (value, unit.into()),
    }
}

/// The number with the prototype's fraction digits and trailing zeros dropped.
fn quantity_text_number(value: f32) -> String {
    assert!(value.is_finite());
    let magnitude = value.abs();
    let digits = match magnitude {
        0.0 | 100.0.. => 0,
        1.0.. => 1,
        _ => quantity_text_small_digits(magnitude),
    };
    let fixed = fixed_text(value, digits);
    if !fixed.contains('.') {
        return fixed;
    }

    fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The number with exactly `digits` fraction digits and its whole part grouped in thousands
/// with commas, as the prototype's `toLocaleString("en-GB")` writes it.
pub(crate) fn fixed_text(value: f32, digits: usize) -> String {
    assert!(value.is_finite());
    assert!(digits <= 6);
    let magnitude = value.abs();
    let fixed = format!("{magnitude:.digits$}");
    let (whole, fraction) = fixed.split_once('.').unwrap_or((fixed.as_str(), ""));
    let mut number = String::with_capacity(fixed.len() + fixed.len() / 3 + 2);
    if value < 0.0 {
        if fixed
            .bytes()
            .any(|byte| byte.is_ascii_digit() && byte != b'0')
        {
            number.push('-');
        }
    }
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 {
            if (whole.len() - index) % 3 == 0 {
                number.push(',');
            }
        }
        number.push(digit);
    }
    if !fraction.is_empty() {
        number.push('.');
        number.push_str(fraction);
    }
    number
}

/// Two significant digits for a magnitude below 1, and at most six fraction digits, as the
/// prototype's `1 - floor(log10(magnitude))` gives them.
fn quantity_text_small_digits(magnitude: f32) -> usize {
    assert!(magnitude > 0.0);
    assert!(magnitude < 1.0);
    let mut scaled = magnitude;
    let mut zeros = 0;
    while scaled < 1.0 {
        if zeros == 6 {
            break;
        }
        scaled *= 10.0;
        zeros += 1;
    }
    (zeros + 1).clamp(2, 6)
}

/// The observations a chart draws, oldest first: the readings of summaries of a second, or the
/// points of the files.
trait Observations {
    fn count(&self) -> usize;

    /// The wall clock of observation `index`, in nanoseconds.
    fn wall_ns(&self, index: usize) -> Result<u64, String>;

    /// What `reading` reads at observation `index`, before its divisor, and the evidence behind it.
    fn value(&self, reading: &Reading, index: usize) -> Result<(Option<f32>, Evidence), String>;

    /// How high `reading` reached over what observation `index` stands for, before its divisor, or
    /// `None` where it stands only for itself.
    fn reach(&self, reading: &Reading, index: usize) -> Result<Option<LineReach>, String>;
}

impl Observations for SummaryPoints<'_> {
    fn count(&self) -> usize {
        self.readings.len()
    }

    fn wall_ns(&self, index: usize) -> Result<u64, String> {
        integer(&self.readings[index]["wall_ns"])
    }

    fn value(&self, reading: &Reading, index: usize) -> Result<(Option<f32>, Evidence), String> {
        Ok((
            panel_reading_value(reading, &self.readings[index])?,
            Evidence::default(),
        ))
    }

    /// A summary stands for its own second alone, so it reaches no higher than it reads.
    fn reach(&self, _: &Reading, _: usize) -> Result<Option<LineReach>, String> {
        Ok(None)
    }
}

/// What the line of `reading` reaches at each point, on the chart's scale, for a line that names
/// that reach. A stacked line reaches only as its whole stack, which only the line that names the
/// stack's total can say. A line none of whose points stands for more than itself names no reach.
fn panel_extremes<O: Observations + ?Sized>(
    specification: &Specification,
    reading: &Reading,
    points: &O,
) -> Result<Option<LineExtremes>, String> {
    let stacked = specification.stack && reading.stack != Some(false);
    if stacked && reading.reach.is_none() {
        return Ok(None);
    }

    let mut extremes = Vec::with_capacity(points.count());
    for index in 0..points.count() {
        let reach = points.reach(reading, index)?;
        extremes.push(reach.map(|reach| LineReach {
            high: reach.high / f64::from(reading.divisor),
            ..reach
        }));
    }
    if !stacked && extremes.iter().all(Option::is_none) {
        return Ok(None);
    }

    Ok(Some(extremes))
}

/// What a line chart's points stand for, which its help says beside what it measures.
pub(crate) const LINE_POINT_HELP: &str = "Each point is one reading, drawn where the time it \
    covers ends, while the plot has room to keep the readings four pixels apart. On a narrower \
    plot or a longer range, the readings of each span of seconds draw as one point at their mean \
    once the span's last second arrives, so the line ends up to one span before the newest \
    reading, and a burst shorter than a span draws lower than it reached.";

/// Where a chart with a Data table finds a line's peak, which its help says after what its points
/// stand for.
pub(crate) const LINE_DATA_HELP: &str =
    "The Data table gives the highest reading it keeps of each line and holds it.";

/// What a point of a chart of states stands for, which its help says beside what it measures.
pub(crate) const STATE_STATISTICS_HELP: &str = "A cell that covers several seconds shows the \
    highest state among them.";

fn panel<O: Observations + ?Sized>(
    specification: &Specification,
    points: &O,
    coordinates: &Coordinates,
) -> Result<Panel, String> {
    let lines = panel_lines(specification, points)?;
    let maximum = panel_maximum(specification, &lines);

    Ok(Panel {
        id: specification.id.clone().into_owned(),
        title: specification.title.clone().into_owned(),
        unit: specification.unit.to_owned(),
        kind: "line".to_owned(),
        lines,
        minimum: Some(0.0),
        maximum,
        stack: Some(specification.stack),
        fill: Some(specification.fill),
        caption: specification.caption.map(str::to_owned),
        help: Some(format!(
            "{} {LINE_POINT_HELP} {LINE_DATA_HELP}",
            specification.help
        )),
        source: Some("Live recording".into()),
        quantities: None,
        states: None,
        table_headings: None,
        table_rows: None,
        positions: Some(coordinates.positions.clone()),
        segments: Some(coordinates.segments.clone()),
        selected_index: coordinates.selected_index,
        window: Some(coordinates.window),
        places: coordinates.places.clone(),
        edge_total: None,
        board: specification.board.clone(),
        thinning: Some(coordinates.thinning),
        reading_seconds: crate::charts::TICK_SECONDS,
    })
}

fn panel_lines<O: Observations + ?Sized>(
    specification: &Specification,
    points: &O,
) -> Result<Vec<Line>, String> {
    let mut lines = Vec::with_capacity(specification.lines.len());
    for reading in &specification.lines {
        let mut values = Vec::with_capacity(points.count());
        let mut losses = Vec::new();
        for index in 0..points.count() {
            let (value, evidence) = points.value(reading, index)?;
            if evidence.incomplete() {
                losses.push((index, evidence));
            }
            values.push(value.map(|value| value / reading.divisor));
        }
        lines.push(Line {
            name: reading.name.clone().into_owned(),
            legend_id: None,
            color: reading.color.to_owned(),
            values,
            stack: reading.stack,
            negative: Some(reading.negative),
            dashed: Some(reading.dashed),
            axis: reading.axis.map(str::to_owned),
            follows: reading.follows.map(str::to_owned),
            unit: Some(
                reading
                    .unit
                    .map_or(specification.unit, |unit| unit)
                    .to_owned(),
            ),
            fill: reading.fill,
            extremes: panel_extremes(specification, reading, points)?,
            losses,
            idle: Vec::new(),
            combined: None,
            owner: None,
            machine: None,
            layer: None,
            edge_peak: None,
        });
    }

    Ok(lines)
}

fn panel_maximum(specification: &Specification, lines: &[Line]) -> Option<f32> {
    if specification.id != "live-gpu-activity" {
        return specification.maximum;
    }

    Some(
        lines[0]
            .values
            .iter()
            .flatten()
            .copied()
            .fold(100.0_f32, f32::max),
    )
}

/// The power of the system past the GPU's, the system's power `system` less the GPU's `gpu`: `None`
/// unless both are read, and an error where the difference is no finite number.
fn power_remainder_watts(system: Option<f32>, gpu: Option<f32>) -> Result<Option<f32>, String> {
    let Some((system, gpu)) = system.zip(gpu) else {
        return Ok(None);
    };

    let remainder = system - gpu;
    if !remainder.is_finite() {
        return Err("Nonfinite derived power remainder".into());
    }

    Ok(Some(remainder))
}

fn panel_reading_value(reading: &Reading, point: &Value) -> Result<Option<f32>, String> {
    if reading.key == "power_remainder_watts" {
        return power_remainder_watts(number(&point["power_watts"])?, number(&point["gpu_watts"])?);
    }

    if reading.key == FAN_MEAN_KEY {
        return fan_mean(&point["fan_rpm"]);
    }

    let source = reading.resource.map_or(point, |resource| &point[resource]);
    let value = match reading.channel {
        Some(channel) => &source[reading.key.as_ref()][channel],
        None => &source[reading.key.as_ref()],
    };

    resource_projection::value(reading, value)
}

fn specification(
    id: impl Into<Cow<'static, str>>,
    title: impl Into<Cow<'static, str>>,
    unit: &'static str,
    lines: Vec<Reading>,
) -> Specification {
    Specification {
        id: id.into(),
        title: title.into(),
        unit,
        lines,
        maximum: None,
        stack: false,
        fill: 0.18,
        help: "Recorded readings over the range shown. Unavailable intervals remain gaps.".into(),
        caption: None,
        board: None,
    }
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
        dashed: false,
        stack: None,
        fill: None,
        unit: None,
        channel: None,
        resource: None,
        axis: None,
        follows: None,
        reach: None,
    }
}

/// CPU activity across all cores and within each performance level, the slower level first
/// as the prototype lists it. The level's name comes from `level_name`, since the Overview
/// names a level alone and the CPU page names its cores.
fn cpu(
    levels: Option<&[PerformanceLevel; 2]>,
    level_name: fn(&PerformanceLevel) -> &str,
) -> Specification {
    let mut lines = vec![reading("cpu_percent", "All cores", "#5794f2", 1.0)];
    for (index, color) in [(1, "#73bf69"), (0, "#b877d9")] {
        let mut line = reading("cpu_level_percent", "", color, 1.0);
        line.name = level_line_name(levels, index, level_name);
        line.channel = Some(index);
        lines.push(line);
    }
    let mut specification = specification("live-cpu", "CPU activity", "%", lines);
    specification.maximum = Some(100.0);
    specification.help = "Busy scheduler ticks divided by total ticks across logical CPUs. \
        Each level averages its own CPUs, as macOS groups them."
        .into();
    specification
}

pub const LOAD_AVERAGE_ID: &str = "live-load-average";
pub const OPEN_FILES_ID: &str = "live-open-files";

pub const FREQUENCY_ID: &str = "live-cpu-frequency";
pub const CPU_TEMPERATURE_ID: &str = "live-cpu-temperature";
/// The summary key of the CPU core sensor the collector records.
pub const CPU_TEMPERATURE_KEY: &str = "cpu_celsius";

/// The hottest CPU core sensor reading at each tick.
fn cpu_temperature() -> Specification {
    let mut specification = specification(
        CPU_TEMPERATURE_ID,
        "CPU core sensor",
        "°C",
        vec![reading(CPU_TEMPERATURE_KEY, "CPU", "#5794f2", 1.0)],
    );
    specification.maximum = Some(125.0);
    specification.help = "The highest temperature the CPU core sensors report at each tick. \
        A second without a reading leaves a gap."
        .into();
    specification
}

/// The mean clock of each performance level while its cores were active, from the time they
/// spent in each clock state.
fn frequency(levels: Option<&[PerformanceLevel; 2]>) -> Specification {
    let mut lines = Vec::with_capacity(2);
    for (index, color) in [(1, "#73bf69"), (0, "#b877d9")] {
        let mut line = reading("cpu_level_ghz", "", color, 1.0);
        line.name = level_line_name(levels, index, cpu_level_cluster_cores);
        line.channel = Some(index);
        lines.push(line);
    }
    let mut specification = specification(FREQUENCY_ID, "CPU active frequency", "GHz", lines);
    specification.help = "The mean clock of each core level while its cores were active, \
        weighting each clock state macOS reports by the time the cores spent in it. The clock \
        of each state comes from the power manager's own tables. macOS changes clock states as \
        the work changes. Each point averages active readings only. A whole interval with \
        no active reading leaves a gap. A missed tick breaks the line."
        .into();
    specification
}

/// The load averages the collector read each second, with the logical CPU count dashed, since
/// work above it waits for a core.
fn load_average() -> Specification {
    let mut lines = Vec::with_capacity(4);
    for (channel, name, color) in [
        (0, "1 minute", "#5794f2"),
        (1, "5 minutes", "#73bf69"),
        (2, "15 minutes", "#b877d9"),
    ] {
        let mut line = reading("load_average", name, color, 1.0);
        line.channel = Some(channel);
        lines.push(line);
    }
    let mut cores = reading("logical_cpu_count", "Cores", "#ccccdc", 1.0);
    cores.dashed = true;
    lines.push(cores);
    let mut specification = specification(LOAD_AVERAGE_ID, "Load average", "work items", lines);
    specification.fill = 0.0;
    specification.help = "Work running or waiting for a CPU, averaged by macOS over 1, 5 and \
        15 minutes. Above the dashed core count, work waits for a core. The collector reads it \
        each tick, so a second it did not collect has no reading."
        .into();
    specification
}

/// The file entries open across the system, with their share of the most macOS allows on
/// its own axis.
fn open_files() -> Specification {
    let mut share = reading("open_files_percent", "Share of limit", "#ccccdc", 1.0);
    share.unit = Some("%");
    share.axis = Some("right1");
    share.follows = Some("Open");
    share.dashed = true;
    share.fill = Some(0.0);
    let mut specification = specification(
        OPEN_FILES_ID,
        "Open files",
        "files",
        vec![reading("open_files", "Open", "#00ffff", 1.0), share],
    );
    specification.help = "File entries open across the system and their share of the \
        kernel's limit. The collector reads them each tick, so a second it did not collect \
        has no reading."
        .into();
    specification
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

fn cpu_level_cores(level: &PerformanceLevel) -> &str {
    level.cores.as_str()
}

fn cpu_level_cluster_cores(level: &PerformanceLevel) -> &str {
    level.cluster_cores.as_str()
}

fn cpu_level_name(level: &PerformanceLevel) -> &str {
    level.name.as_str()
}

fn memory() -> Specification {
    let mut compressed = reading("memory_compressed_bytes", "Compressed", "#b877d9", GIBIBYTE);
    compressed.reach = Some("memory_used_bytes");
    let mut installed = reading("memory_total_bytes", "Installed", "#ccccdc", GIBIBYTE);
    installed.dashed = true;
    installed.stack = Some(false);
    installed.fill = Some(0.0);
    let mut specification = specification(
        "live-memory",
        "Memory in use",
        "GiB",
        vec![
            reading("memory_app_bytes", "App memory", "#73bf69", GIBIBYTE),
            reading("memory_wired_bytes", "Wired", "#5794f2", GIBIBYTE),
            compressed,
            installed,
        ],
    );
    specification.stack = true;
    specification.fill = 0.45;

    specification
}

fn system_power(id: &'static str) -> Specification {
    specification(
        id,
        "System power",
        "W",
        vec![reading("power_watts", "Whole machine", "#ff9830", 1.0)],
    )
}

fn gpu_power() -> Specification {
    specification(
        "live-gpu-power",
        "GPU power",
        "W",
        vec![reading("gpu_watts", "GPU", "#b877d9", 1.0)],
    )
}

/// What a chart by App leaves out, and where to find it.
pub const APP_STATISTICS_HELP: &str = "Each point is the App's mean over the seconds it \
    covers. An App that ran only for a short peak may have no line here: hold the highest reading \
    from the Data table of the Mac's chart and read the top Apps of that reading.";

/// The key of a summary of a second under which it keeps the power every App spent, in watts.
pub const APPS_POWER_KEY: &str = "apps_power_watts";

/// The colors of an App chart's lines, Other first and then each of its eight leaders.
pub const APP_COLORS: [&str; 9] = [
    "#808080", "#f2cc0c", "#5794f2", "#ff9830", "#f2495c", "#aa87ff", "#73bf69", "#32d5cd",
    "#ff91d2",
];

/// The unified memory the GPU driver reported in use and allocated.
pub const GPU_MEMORY_ID: &str = "live-gpu-memory";

fn gpu_memory() -> Specification {
    let mut allocated = reading(
        "gpu_memory_allocated_bytes",
        "Allocated",
        "#ccccdc",
        GIBIBYTE,
    );
    allocated.dashed = true;
    allocated.fill = Some(0.0);

    let mut specification = specification(
        GPU_MEMORY_ID,
        "GPU memory",
        "GiB",
        vec![
            reading("gpu_memory_in_use_bytes", "In use", "#b877d9", GIBIBYTE),
            allocated,
        ],
    );
    specification.help = "The unified memory the GPU driver reports. In use is the memory \
        GPU work holds now, and allocated is what the driver has set aside for it. The GPU \
        shares RAM with the CPU, so this memory also counts in the Mac's memory in use."
        .into();
    specification
}

/// The CPU page's machine charts, whose CPU activity names each level by its cores.
fn cpu_specifications(levels: Option<&[PerformanceLevel; 2]>) -> Vec<Specification> {
    vec![
        cpu(levels, cpu_level_cores),
        frequency(levels),
        load_average(),
        open_files(),
        cpu_temperature(),
    ]
}

/// The GPU page's machine charts.
fn gpu_specifications() -> Vec<Specification> {
    vec![
        gpu_activity(),
        gpu_driver(),
        gpu_power(),
        gpu_memory(),
        gpu_temperature(),
    ]
}

fn gpu_activity() -> Specification {
    specification(
        "live-gpu-activity",
        "GPU activity",
        "%",
        vec![reading("gpu_active_percent", "Busy", "#b877d9", 1.0)],
    )
}

pub const GPU_DRIVER_ID: &str = "live-gpu-driver";

fn gpu_driver() -> Specification {
    let mut specification = specification(
        GPU_DRIVER_ID,
        "GPU driver utilization",
        "%",
        vec![
            reading("gpu_device_percent", "Device", "#5794f2", 1.0),
            reading("gpu_renderer_percent", "Renderer", "#73bf69", 1.0),
            reading("gpu_tiler_percent", "Tiler", "#ff9830", 1.0),
        ],
    );
    specification.maximum = Some(100.0);
    specification.help = "The GPU driver reports utilization for the device, renderer and \
        tiler. These percentages can overlap. Busy on the GPU activity chart measures \
        active time independently through IOReport."
        .into();
    specification
}

pub const GPU_TEMPERATURE_ID: &str = "live-gpu-temperature";
/// The summary key of the GPU sensor the collector records.
pub const GPU_TEMPERATURE_KEY: &str = "gpu_celsius";

/// The hottest GPU sensor reading at each tick.
fn gpu_temperature() -> Specification {
    let mut specification = specification(
        GPU_TEMPERATURE_ID,
        "GPU sensor",
        "°C",
        vec![reading(GPU_TEMPERATURE_KEY, "GPU", "#b877d9", 1.0)],
    );
    specification.maximum = Some(125.0);
    specification.help = "The highest temperature the GPU sensors report at each tick. \
        A second without a reading leaves a gap."
        .into();
    specification
}

fn specifications(route: &str, points: &SummaryPoints<'_>) -> Result<Vec<Specification>, String> {
    if route == "energy" {
        return energy(points);
    }

    let levels = points
        .last()
        .and_then(crate::live_inventory::performance_levels);
    Ok(route_specifications(route, levels.as_ref()))
}

/// The charts of `route` on a Mac whose performance levels `levels` name. The Energy page's fan
/// chart draws as many fans as its readings hold, so `energy` gives its charts.
fn route_specifications(route: &str, levels: Option<&[PerformanceLevel; 2]>) -> Vec<Specification> {
    assert_ne!(route, "energy");
    match route {
        "overview" => overview(levels),
        "cpu" => cpu_specifications(levels),
        "memory" => memory_specifications(),
        "gpu" => gpu_specifications(),
        "network" => network(),
        "storage" => storage_specifications(),
        "battery" => resource_projection::battery(),
        "apps" => app_specifications(),
        _ => Vec::new(),
    }
}

fn energy(points: &SummaryPoints<'_>) -> Result<Vec<Specification>, String> {
    energy_specifications(fan_channel_count(points)?)
}

/// The Energy page's charts, its fan chart drawing `fan_channel_count` channels.
fn energy_specifications(fan_channel_count: usize) -> Result<Vec<Specification>, String> {
    Ok(vec![
        system_power("live-energy"),
        gpu_power(),
        power_breakdown(),
        soc_temperature(),
        fan_specification(fan_channel_count)?,
        thermal_pressure(),
    ])
}

/// The hottest system-on-chip sensor reading at each tick.
fn soc_temperature() -> Specification {
    let mut specification = specification(
        "live-soc-temperature",
        "SoC temperature",
        "°C",
        vec![reading("soc_celsius", "SoC sensor", "#f2495c", 1.0)],
    );
    specification.help = "The highest temperature the SoC sensors report at each tick. \
        A second without a reading leaves a gap."
        .into();
    specification
}

pub const THERMAL_PRESSURE_ID: &str = "live-thermal";
pub const FANS_ID: &str = "live-fans";

fn thermal_pressure() -> Specification {
    specification(
        THERMAL_PRESSURE_ID,
        "Thermal pressure",
        "",
        vec![reading(
            "thermal_pressure",
            "Thermal pressure",
            "#73bf69",
            1.0,
        )],
    )
}

fn power_breakdown() -> Specification {
    let mut gpu = reading("gpu_watts", "GPU", "#b877d9", 1.0);
    gpu.reach = Some("power_watts");
    let mut specification = specification(
        "live-power-breakdown",
        "Power",
        "W",
        vec![
            reading(
                "power_remainder_watts",
                "SoC and rest of system",
                "#ff9830",
                1.0,
            ),
            gpu,
        ],
    );
    specification.stack = true;
    specification.fill = 0.45;
    specification.help = "SoC and rest of system is system power minus GPU power, \
        not independently measured CPU power. The remainder requires both readings; \
        GPU retains its own availability. The sources have different measurement scopes, \
        so a negative remainder is preserved. The headline sums both available components."
        .into();

    specification
}

/// How many fan channels the fan chart of `points` draws: as many as the longest fan reading
/// among them holds.
fn fan_channel_count(points: &SummaryPoints<'_>) -> Result<usize, String> {
    let mut count = 0;
    for point in points.iter() {
        if !point["fan_rpm"].is_null() {
            let values = point["fan_rpm"]
                .as_array()
                .ok_or("Invalid fan channel array")?;
            count = count.max(values.len());
        }
    }

    Ok(count)
}

fn fan_specification(channel_count: usize) -> Result<Specification, String> {
    const CHANNELS: [(&str, &str); FAN_CHANNELS_MAX] = [
        ("Fan 0", "#73bf69"),
        ("Fan 1", "#f2cc0c"),
        ("Fan 2", "#5794f2"),
        ("Fan 3", "#ff9830"),
        ("Fan 4", "#f2495c"),
        ("Fan 5", "#b877d9"),
        ("Fan 6", "#37872d"),
        ("Fan 7", "#e0b400"),
        ("Fan 8", "#1f60c4"),
        ("Fan 9", "#c15c17"),
    ];
    if channel_count > CHANNELS.len() {
        return Err("Fan history exceeds ten channels".into());
    }

    let mut lines = Vec::with_capacity(channel_count);
    for (channel, (name, color)) in CHANNELS.into_iter().take(channel_count).enumerate() {
        let mut line = reading("fan_rpm", name, color, 1.0);
        line.channel = Some(channel);
        lines.push(line);
    }

    let mut specification = specification(FANS_ID, "Fan speed", "rpm", lines);
    specification.help = "SMC channels retain their numeric indices, without physical-side \
        attribution. Zero means measured stopped; unavailable channels remain gaps. \
        Channel count can change between observations."
        .into();

    Ok(specification)
}

fn pressure_cells<O: Observations + ?Sized>(
    panel: &mut Panel,
    domain: &Domain,
    points: &O,
    coordinates: &Coordinates,
) -> Result<(), String> {
    timeline_cells(panel, domain, points, coordinates, pressure_state)?;
    panel.states = Some(vec!["Normal".into(), "Warning".into(), "Critical".into()]);
    panel.help = Some(format!(
        "macOS memory pressure by observed second. The chosen reading of a second takes \
        priority; otherwise the latest reading is shown. Blank means \
        unavailable or unrecognized, including gaps. {STATE_STATISTICS_HELP}"
    ));

    Ok(())
}

fn thermal_cells<O: Observations + ?Sized>(
    panel: &mut Panel,
    domain: &Domain,
    points: &O,
    coordinates: &Coordinates,
) -> Result<(), String> {
    timeline_cells(panel, domain, points, coordinates, |value| {
        value.filter(|level| matches!(level, 0.0 | 1.0 | 2.0 | 3.0 | 4.0))
    })?;
    panel.states = Some(
        (0..=4)
            .filter_map(crate::live_thermal_pressure::thermal_pressure_name)
            .map(String::from)
            .collect(),
    );
    panel.help = Some(format!(
        "macOS thermal pressure is separate from the thermal state reported to apps. \
        Blank means unavailable, including gaps. {STATE_STATISTICS_HELP}"
    ));

    Ok(())
}

fn timeline_cells<O: Observations + ?Sized>(
    panel: &mut Panel,
    domain: &Domain,
    points: &O,
    coordinates: &Coordinates,
    state: impl Fn(Option<f32>) -> Option<f32>,
) -> Result<(), String> {
    let cells = timeline_cells_laid_out(domain, points, coordinates)?;
    timeline_cells_fill(&mut panel.lines[0], &cells, |line, index| {
        timeline_cells_state(line, index, &state)
    });
    timeline_cells_place(panel, &cells, coordinates)
}

/// The cells of a board's chart of states, each of whose lines `rows` names in turn.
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
    /// The index of each reading shown and the cells it covers, a later one over those before it.
    readings: Vec<(usize, std::ops::Range<usize>)>,
    selected: Option<usize>,
}

fn timeline_cells_laid_out<O: Observations + ?Sized>(
    domain: &Domain,
    points: &O,
    coordinates: &Coordinates,
) -> Result<TimelineCells, String> {
    let cell_seconds = domain.cell_seconds();
    assert!(domain.span.is_multiple_of(cell_seconds));
    let count = usize::try_from(domain.span / cell_seconds).map_err(|error| error.to_string())?;
    let mut readings = Vec::with_capacity(points.count());
    let mut selected = None;

    for index in 0..points.count() {
        let second = points.wall_ns(index)? / NANOSECONDS_PER_SECOND;
        let offset = second - domain.first;
        assert!(offset.is_multiple_of(cell_seconds));
        let cell = usize::try_from(offset / cell_seconds).map_err(|error| error.to_string())?;
        assert!(cell < count);
        if Some(cell) != selected {
            let stretch = if second < domain.recent_first {
                domain.stride.min(domain.recent_first - second)
            } else {
                1
            };
            assert!(stretch.is_multiple_of(cell_seconds));
            let stretch =
                usize::try_from(stretch / cell_seconds).map_err(|error| error.to_string())?;
            readings.push((index, cell..cell + stretch));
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
    let mut losses = (!line.losses.is_empty()).then(|| vec![None; cells.count]);
    for (index, covered) in &cells.readings {
        let (value, named) = state(line, *index);
        values[covered.clone()].fill(value);
        reaches[covered.clone()].fill(named);
        if let Some(losses) = &mut losses {
            losses[covered.clone()].fill(line.loss(*index).copied());
        }
    }

    if let Some(losses) = losses {
        let losses = losses.into_iter().enumerate();
        line.losses = losses
            .filter_map(|(cell, loss)| Some((cell, loss?)))
            .collect();
    }
    line.values = values;
    line.extremes = Some(reaches);
}

/// Stands the positions of `panel` in the middle of its cells, once its lines are laid out.
fn timeline_cells_place(
    panel: &mut Panel,
    cells: &TimelineCells,
    coordinates: &Coordinates,
) -> Result<(), String> {
    "timeline".clone_into(&mut panel.kind);
    panel.places = coordinates.places.as_ref().map(|read| {
        let mut places = vec![PLACE_UNREAD; cells.count];
        for (index, covered) in &cells.readings {
            places[covered.clone()].fill(read[*index]);
        }
        places.into()
    });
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

fn pressure_state(value: Option<f32>) -> Option<f32> {
    match value {
        Some(0.0 | 1.0 | 2.0) => value,
        _ => None,
    }
}

fn overview(levels: Option<&[PerformanceLevel; 2]>) -> Vec<Specification> {
    let mut network = network_throughput();
    network.title = "Network throughput".into();
    let mut result = vec![
        cpu(levels, cpu_level_name),
        gpu_activity(),
        memory(),
        system_power("live-power"),
        resource_projection::throughput(),
        network,
        memory_pressure(),
        correlation(),
        thermal_pressure(),
    ];
    for specification in &mut result {
        if !specification.stack {
            specification.fill = 0.0;
        }
    }
    result
}

/// The prototype's overlay of load, power and heat. Power and temperature read on their own
/// right-hand axes, and the fans share a hidden axis, so each keeps its own shape.
fn correlation() -> Specification {
    let mut fans = reading(FAN_MEAN_KEY, "Fans", "#ccccdc", 1.0);
    fans.unit = Some("rpm");
    fans.axis = Some("hidden");
    fans.dashed = true;
    fans.fill = Some(0.0);
    let mut power = reading("power_watts", "Power", "#ff9830", 1.0);
    power.unit = Some("W");
    power.axis = Some("right1");
    let mut temperature = reading("soc_celsius", "SoC temperature", "#f2495c", 1.0);
    temperature.unit = Some("°C");
    temperature.axis = Some("right2");
    temperature.fill = Some(0.0);
    let mut specification = specification(
        CORRELATION_ID,
        "Load, power and heat together",
        "%",
        vec![
            reading("cpu_percent", "CPU", "#5794f2", 1.0),
            reading("gpu_active_percent", "GPU", "#b877d9", 1.0),
            fans,
            power,
            temperature,
        ],
    );
    specification.help = "CPU and GPU activity, whole-machine power, SoC temperature and the \
        mean speed of the measured fans at the same recorded times. Power and temperature \
        have their own axes. Reading them together helps investigate a workload, and does not \
        show that one reading caused another."
        .into();

    specification
}

const FAN_MEAN_KEY: &str = "fan_mean_rpm";

/// The mean speed of the fan channels measured at one reading, or none when no channel was.
fn fan_mean(channels: &Value) -> Result<Option<f32>, String> {
    if channels.is_null() {
        return Ok(None);
    }
    let channels = channels.as_array().ok_or("Invalid fan channel array")?;
    if channels.len() > FAN_CHANNELS_MAX {
        return Err("Fan history exceeds ten channels".into());
    }
    let mut sum = 0.0_f32;
    let mut count = 0_u8;
    for channel in channels.iter().take(FAN_CHANNELS_MAX) {
        let Some(speed) = number(channel)? else {
            continue;
        };
        if speed < 0.0 {
            return Err("Negative fan speed".into());
        }
        sum += speed;
        count += 1;
    }
    if count == 0 {
        return Ok(None);
    }

    Ok(Some(sum / f32::from(count)))
}

fn memory_specifications() -> Vec<Specification> {
    vec![
        memory(),
        memory_pressure(),
        memory_swap(),
        memory_swap_flow(),
        memory_paging(),
    ]
}

/// The Storage page's machine charts.
fn storage_specifications() -> Vec<Specification> {
    resource_projection::storage()
}

fn memory_pressure() -> Specification {
    specification(
        "live-memory-pressure",
        "Memory pressure",
        "",
        vec![reading("pressure", "Memory pressure", "#73bf69", 1.0)],
    )
}

fn memory_swap() -> Specification {
    let mut allocated = reading("swap_total_bytes", "Allocated", "#ccccdc", GIBIBYTE);
    allocated.dashed = true;
    allocated.fill = Some(0.0);

    specification(
        "live-swap",
        "Swap",
        "GiB",
        vec![
            reading("swap_used_bytes", "Used", "#b877d9", GIBIBYTE),
            allocated,
        ],
    )
}

fn memory_paging() -> Specification {
    let pageins = reading("memory_pageins_per_second", "Page-ins", "#5794f2", 1.0);
    let compressions = reading(
        "memory_compressions_per_second",
        "Compressed",
        "#ff9830",
        1.0,
    );
    let decompressions = reading(
        "memory_decompressions_per_second",
        "Decompressed",
        "#b877d9",
        1.0,
    );

    let mut specification = specification(
        "live-paging",
        "Page-ins and compression",
        "/s",
        vec![pageins, compressions, decompressions],
    );
    specification.help = "Page-ins count memory pages brought in from disk, including app \
        code, and are not limited to swap. Compression and decompression count pages per \
        second too. Pages are not converted to bytes. \
        Unavailable counter intervals remain gaps."
        .into();

    specification
}

/// Swap traffic, as the prototype's Paging chart draws it, without the prototype's line of pages
/// written out, which the collector counts only in pages and the Memory page names as not
/// recorded.
fn memory_swap_flow() -> Specification {
    let mut swap_out = reading(
        "swap_out_bytes_per_second",
        "Write to swap",
        "#f2495c",
        1_000_000.0,
    );
    swap_out.negative = true;

    let mut specification = specification(
        "live-swap-flow",
        "Paging",
        "MB/s",
        vec![
            reading(
                "swap_in_bytes_per_second",
                "Read from swap",
                "#b877d9",
                1_000_000.0,
            ),
            swap_out,
        ],
    );
    specification.help = "Bytes read from and written to swap on disk each second.".into();

    specification
}

fn network() -> Vec<Specification> {
    let mut sent_packets = reading("network_tx_packets_per_second", "Upload", "#73bf69", 1.0);
    sent_packets.negative = true;
    vec![
        network_throughput(),
        specification(
            "live-packets",
            "Packets",
            "pps",
            vec![
                reading("network_rx_packets_per_second", "Download", "#5794f2", 1.0),
                sent_packets,
            ],
        ),
        specification(
            "live-network-errors",
            "Network errors",
            "/s",
            vec![
                reading(
                    "network_rx_errors_per_second",
                    "Network receive",
                    "#73bf69",
                    1.0,
                ),
                reading(
                    "network_tx_errors_per_second",
                    "Network send",
                    "#f2cc0c",
                    1.0,
                ),
            ],
        ),
    ]
}

fn network_throughput() -> Specification {
    let mut sent = reading("network_tx_bps", "Send", "#73bf69", 1_000_000.0);
    sent.negative = true;

    specification(
        "live-network",
        "Network",
        "MB/s",
        vec![
            reading("network_rx_bps", "Receive", "#5794f2", 1_000_000.0),
            sent,
        ],
    )
}

const APP_DISK_HELP: &str = "Process-attributed read and write rates for each selected \
    observation interval. Unavailable intervals remain gaps. These are separate from \
    device-driver throughput.";

/// The selected App's totals in the prototype's order and colors. The prototype's Network and
/// GPU time charts are left out, since Flightdeck records neither per process.
fn app_specifications() -> Vec<Specification> {
    let mut disk = specification(
        "live-app-disk",
        "Disk I/O",
        "MB/s",
        vec![reading("disk_io_bps", "Disk I/O", "#fade2a", 1_000_000.0)],
    );
    disk.help = APP_DISK_HELP.into();
    vec![
        specification(
            "live-app-cpu",
            "CPU",
            "%",
            vec![reading("cpu_percent_one_core", "CPU", "#5794f2", 1.0)],
        ),
        specification(
            "live-app-resident",
            "Resident memory",
            "GiB",
            vec![reading(
                "resident_bytes",
                "Resident memory",
                "#73bf69",
                GIBIBYTE,
            )],
        ),
        disk,
        specification(
            "live-app-power",
            "Process power",
            "W",
            vec![reading("energy_watts", "Process power", "#ff9830", 1.0)],
        ),
    ]
}

#[cfg(test)]
#[path = "live_projection_tests.rs"]
mod tests;
