//! The line of the recording's files each whole-Mac chart key draws, and the charts of a page
//! drawn from those lines, which a window given `--files` shows in place of the charts its
//! other readings draw.
use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;

use num_traits::ToPrimitive;
use recording_files::level::Level;
use recording_files::lines::{CpuLevel, GpuStatistic, Line, LoadWindow};
use recording_files::machine::{DisksScan, FANS_MAX};
use recording_files::read::{Evidence, FileFacts, High, Place, Points, ReadingName};
use serde_json::{Value, json};

use super::{
    Coordinates, Domain, LineReach, NANOSECONDS_PER_SECOND, Observations, Panel, Peak,
    PerformanceLevel, Reading,
};
use crate::data::NamedReading;
use crate::live_graphs::Graphs;

#[path = "live_files_apps.rs"]
mod apps;
#[path = "live_files_board_charts.rs"]
pub(crate) mod board_charts;
#[cfg(test)]
#[path = "live_files_projection_tests.rs"]
pub(crate) mod tests;

pub use apps::{
    APP_LIST_MEASURES, APP_LIST_ROUTE, AppColors, AppKeyed, AppsPower, BoardApp, BoardAsked,
    BoardLeaders, BoardRanks, BoardTable, ChosenGroups, EVERYTHING_ROUTE, Opened, OwnersDrawn,
    TABLE_MEASURES, TableListed, app_display_name, app_measures_join, app_name, board_leader,
    board_ranked, board_rankings, measure_index, page_app_groups, page_app_measures,
    page_app_totals, page_apps, page_group_measures, page_total_lines, readout_app_measures,
};

/// The Overview's plots' width at the default window, in a Retina display's device pixels
/// (docs/recording-format.md, Which level a chart reads), at which the minutes its charts draw
/// read each second. The files' charts read for it until a frame measured the page's plots.
pub const OVERVIEW_PLOT_PIXELS: u32 = 568;

/// The most fans the files hold, each of which the Energy page's fan chart has a channel for.
const FILES_FANS_MAX: usize = 10;
const _: () = assert!(FANS_MAX == 10);
const _: () = assert!(FILES_FANS_MAX == 10);
const _: () = assert!(FILES_FANS_MAX <= super::FAN_CHANNELS_MAX);

/// The second after the newest point of `points`, its reading's second or its span's last, where
/// a chart that follows the newest second ends, none where they hold no point.
#[must_use]
pub fn newest_end(points: &Points) -> Option<u64> {
    let newest = points.count().checked_sub(1)?;
    Some(points.wall_second(newest) + points.level().span_seconds())
}

/// The pages the files draw.
pub const FILES_ROUTES: [&str; 12] = [
    EVERYTHING_ROUTE,
    "overview",
    "cpu",
    "memory",
    "gpu",
    "storage",
    "energy",
    "network",
    "battery",
    APP_LIST_ROUTE,
    COMPUTER_ROUTE,
    SELF_ROUTE,
];

/// The page of the facts of the Mac that recorded the readings, which draws no chart and reads no
/// line.
pub const COMPUTER_ROUTE: &str = "computer";

/// The page of what the recording process spent, the cost of recording.
pub const SELF_ROUTE: &str = "self";

/// A page by its route, and the graphs its board draws where it has one.
pub type PageOf<'a> = (&'a str, &'a Graphs);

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

/// The lines the `shown` charts of page `route`, one of `FILES_ROUTES`, read of the files: each
/// line such a chart draws and each its peaks stand for, and the whole Mac's total each of its
/// charts by App draws, once.
#[must_use]
pub fn page_lines((route, graphs): PageOf<'_>, shown: Shown<'_>) -> Vec<Line> {
    assert!(FILES_ROUTES.contains(&route));
    let mut lines = Vec::new();
    if route == EVERYTHING_ROUTE {
        // The processor chart ends at the Mac's own count of cores.
        lines.push(Line::LogicalCpus);
    }
    // The Energy page reads every fan the files can hold, since its fan chart draws those they
    // read.
    let page = (route, graphs);
    let specifications = page_specifications(page, board_charts::Mac::UNKNOWN, FILES_FANS_MAX);
    for specification in specifications.iter().filter(|chart| shown.shows(&chart.id)) {
        for reading in &specification.lines {
            for key in [Some(reading.key.as_ref()), reading.reach]
                .into_iter()
                .flatten()
            {
                let line = reading.file_line(key);
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
        }
    }
    for line in page_total_lines(page, shown) {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines
}

/// A reading the readouts of a second read, such as the summary cards, where the summary of a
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

/// What the readouts of the pages the files draw read of a second: the summary cards, the
/// Overview's cooling card, hardware figure and utilization panel, the CPU temperature, the
/// Memory page's quantities, the Energy page's fan readings, the Battery page's details and what
/// the Self page's cards say the recording process spent. A key's channels come in order.
const READOUTS: [Readout; 52] = [
    Readout::machine("cpu_celsius"),
    Readout::machine("cpu_percent"),
    Readout::channel("cpu_level_percent", 0),
    Readout::channel("cpu_level_percent", 1),
    Readout::channel("load_average", 0),
    Readout::channel("load_average", 1),
    Readout::channel("load_average", 2),
    Readout::machine("open_files").kept_as(Form::Whole),
    Readout::machine("open_files_percent"),
    Readout::machine("gpu_celsius"),
    Readout::machine("gpu_active_percent"),
    Readout::machine("gpu_watts"),
    Readout::machine("gpu_memory_in_use_bytes").kept_as(Form::Whole),
    Readout::machine("memory_app_bytes").kept_as(Form::Whole),
    Readout::machine("memory_wired_bytes").kept_as(Form::Whole),
    Readout::machine("memory_compressed_bytes").kept_as(Form::Whole),
    Readout::machine("memory_total_bytes").kept_as(Form::Whole),
    Readout::machine("memory_free_bytes").kept_as(Form::Whole),
    Readout::machine("memory_file_backed_bytes").kept_as(Form::Whole),
    Readout::machine("memory_purgeable_bytes").kept_as(Form::Whole),
    Readout::machine("swap_used_bytes").kept_as(Form::Whole),
    Readout::machine("swap_total_bytes").kept_as(Form::Whole),
    Readout::machine("pressure").kept_as(Form::Whole),
    Readout::machine("power_watts"),
    Readout::within("storage", "read_bps"),
    Readout::within("storage", "write_bps"),
    Readout::within("storage", "read_ops_per_second"),
    Readout::within("storage", "write_ops_per_second"),
    Readout::machine("network_rx_bps"),
    Readout::machine("network_tx_bps"),
    Readout::machine("network_rx_packets_per_second"),
    Readout::machine("network_tx_packets_per_second"),
    Readout::machine("soc_celsius"),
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
    Readout::machine("thermal_pressure").kept_as(Form::Whole),
    Readout::within("battery", "charge_percent"),
    Readout::within("battery", "power_watts"),
    Readout::within("battery", "charging").kept_as(Form::Flag),
    Readout::within("battery", "health_percent"),
    Readout::within("battery", "cycle_count").kept_as(Form::Whole),
    Readout::within("battery", "adapter_watts").kept_as(Form::Whole),
    Readout::machine("recording_cpu_percent"),
    Readout::machine("recording_footprint_bytes").kept_as(Form::Whole),
];

/// The GPU page alone reads these gauges. Keep the driver's raw readings at the
/// selected second, since a span's average has no meaning for a recovery time.
pub(crate) const GPU_DRIVER_DETAILS: [(&str, &str, Line); 6] = [
    (
        "gpu_driver_in_use_bytes",
        "Driver memory in use",
        Line::GpuDriver(GpuStatistic::DriverInUseBytes),
    ),
    (
        "gpu_tiled_scene_bytes",
        "Tiled scene memory",
        Line::GpuDriver(GpuStatistic::TiledSceneBytes),
    ),
    (
        "gpu_allocated_pb_size",
        "Allocated PB size (raw)",
        Line::GpuDriver(GpuStatistic::AllocatedPBSize),
    ),
    (
        "gpu_split_scene_count",
        "Split scenes",
        Line::GpuDriver(GpuStatistic::SplitSceneCount),
    ),
    (
        "gpu_recovery_count",
        "Recoveries",
        Line::GpuDriver(GpuStatistic::RecoveryCount),
    ),
    (
        "gpu_last_recovery_time",
        "Last recovery time (raw)",
        Line::GpuDriver(GpuStatistic::LastRecoveryTime),
    ),
];

/// The lines the readouts of a second read of the files.
#[must_use]
pub fn readout_lines() -> Vec<Line> {
    READOUTS.iter().map(Readout::line).collect()
}

/// What the readouts read of point `index` of `points`, which hold `readout_lines`, keyed as the
/// summary of a second keys them, with the power every App spent at that point and the
/// Mac's uptime there.
#[must_use]
pub fn readout_summary(points: &Points, index: usize, power: Option<&AppsPower>) -> Value {
    let beside = BesideLines {
        facts: points.facts(),
        states: points.states(index),
        apps_watts: power.and_then(|power| power.watts),
    };
    let mut summary = readout_summary_of(&beside, |line| points.value(index, line));
    summary["logical_cpu_count"] = Value::from(cpu_count(points, index));
    let reason = match points.disk_scan(index) {
        Some((DisksScan::Complete, true)) => None,
        Some((DisksScan::Complete, false)) => Some("No physical disks reported"),
        Some((DisksScan::Failed, _)) => Some("Disk scan failed"),
        Some((DisksScan::Exhausted, _)) => Some("Disk scan limit reached"),
        Some((DisksScan::Partial, _)) => Some("Disk or counters unreadable"),
        None => Some("Disk scan unavailable"),
    };
    summary["storage"]["scan_note"] = Value::from(reason);
    let counts = &mut summary["evidence"];
    if let Some(states) = beside.states {
        counts["thermal_state"] = evidence_counts(&states.thermal_state_evidence);
    }
    for readout in &READOUTS {
        let evidence = points.evidence(index, readout.line());
        readout_summary_put(counts, readout, evidence_counts(&evidence));
    }
    if let Some(power) = power {
        summary["apps_power_evidence"] = evidence_counts(&power.evidence);
    }
    // Whole seconds since boot, both clocks floored to the second, none where the boot is unknown
    // or later.
    let boot_second = points
        .boot_wall_ns()
        .map(|boot_wall_ns| boot_wall_ns / NANOSECONDS_PER_SECOND);
    let uptime_seconds = boot_second.and_then(|boot| points.wall_second(index).checked_sub(boot));
    summary["uptime_seconds"] = Value::from(uptime_seconds);
    summary
}

pub(crate) fn evidence_counts(evidence: &Evidence) -> Value {
    json!({
        "measured": evidence.measured,
        "missing": evidence.missing,
        "refused": evidence.refused,
        "dropped": evidence.dropped,
    })
}

/// What the readouts read beside the files' lines: the facts of the Mac that recorded them and
/// the power every App spent, plus the state and changes at this tick.
pub struct BesideLines<'a> {
    pub facts: Option<&'a FileFacts>,
    pub apps_watts: Option<f64>,
    pub states: Option<recording_files::read::States>,
}

/// The readings the readouts read, keyed as the summary of a second keys them: what they read
/// `beside` the lines, and each line's `value`.
#[must_use]
pub fn readout_summary_of(beside: &BesideLines<'_>, value: impl Fn(Line) -> Option<f64>) -> Value {
    let facts = beside.facts;
    let levels = facts.and_then(|facts| facts.levels.as_ref()).map(|levels| {
        levels
            .each_ref()
            .map(|level| json!({"name": level.name.as_str(), "logical_cpus": level.logical_cpus}))
    });
    let mut summary = json!({
        "performance_levels": levels,
        "machine_model": facts.and_then(|facts| facts.model.as_deref()),
        "machine_chip": facts.and_then(|facts| facts.chip.as_deref()),
        "machine_architecture": facts.and_then(|facts| facts.architecture.as_deref()),
        "machine_cpu_cores": facts.and_then(|facts| facts.cpu_cores),
        "machine_gpu_cores": facts.and_then(|facts| facts.gpu_cores),
        "machine_memory_bytes": facts.and_then(|facts| facts.memory_bytes),
    });
    if let Some(states) = beside.states {
        summary["thermal_state"] = Value::from(states.thermal_state);
        summary["thermal_state_changed"] = Value::from(states.thermal_state_changed);
        summary["thermal_pressure_changed"] = Value::from(states.thermal_pressure_changed);
        summary["memory_pressure_changed"] = Value::from(states.memory_pressure_changed);
    }
    summary[super::APPS_POWER_KEY] = Value::from(beside.apps_watts);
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

/// The charts of page `route`, one of `FILES_ROUTES`, over wall seconds `seconds`, the charts'
/// range: the `shown` charts of `points`, which hold their lines as a read that ends with the
/// range gave them, then its charts by owner `owners`, and the others with no reading, since they
/// read none. Include the ticks in cut spans when finding the inspected chart's peaks.
pub fn page_panels(
    (route, graphs): PageOf<'_>,
    points: &Points,
    owners: &[OwnersDrawn],
    seconds: Range<u64>,
    shown: Shown<'_>,
    selected: Option<&Points>,
    inspected: Option<(&str, &[Points])>,
) -> Result<Vec<Rc<Panel>>, String> {
    assert!(FILES_ROUTES.contains(&route));
    let levels = files_levels(points);
    let mut fan_count = files_fan_count(points);
    // A fan measured only in a cut span still needs its row when its peak is held.
    if let Some(selected) = selected {
        fan_count = fan_count.max(files_fan_count(selected));
    }
    if let Some((super::FANS_ID, edges)) = inspected {
        for edge in edges {
            fan_count = fan_count.max(files_fan_count(edge));
        }
    }
    let mac = board_charts::Mac {
        levels: levels.as_ref(),
        memory_bytes: points.facts().and_then(|facts| facts.memory_bytes),
        cores: points
            .count()
            .checked_sub(1)
            .and_then(|newest| cpu_count(points, newest)),
    };
    let specifications = page_specifications((route, graphs), mac, fan_count);

    let mut panels = files_panels(&specifications, owners, points, &seconds, shown)?;
    if let Some((id, edges)) = inspected
        && !edges.is_empty()
        && let Some(panel) = panels.iter_mut().find(|panel| panel.id == id)
    {
        let panel = Rc::make_mut(panel);
        if let Some(chart) = specifications.iter().find(|chart| chart.id == id) {
            for (line, reading) in panel.lines.iter_mut().zip(&chart.lines) {
                line.machine
                    .get_or_insert_with(|| (reading.file_line(&reading.key), reading.divisor));
                if let Some(key) = reading.reach {
                    let total = reading.file_line(key);
                    panel.edge_total = page_panels_edge_peak(edges, total, reading.divisor);
                }
            }
        }
        for line in &mut panel.lines {
            if let Some((source, divisor)) = line.machine {
                line.edge_peak = page_panels_edge_peak(edges, source, divisor);
            }
        }
    }

    Ok(panels)
}

fn page_panels_edge_peak(
    edges: &[Points],
    source: Line,
    divisor: f32,
) -> Option<NamedReading<f64>> {
    let mut highest: Option<(High, bool)> = None;
    for edge in edges {
        assert_eq!(edge.level(), Level::Second);
        for index in 0..edge.count() {
            if let Some(reading) = edge.high(index, source)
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

/// The charts of page `route`, the Energy page's fan chart drawing `fan_count` fans.
fn page_specifications(
    (route, graphs): PageOf<'_>,
    mac: board_charts::Mac<'_>,
    fan_count: usize,
) -> Vec<super::Specification> {
    match route {
        // The Apps page draws no chart of the whole Mac.
        APP_LIST_ROUTE => Vec::new(),
        SELF_ROUTE => self_specifications(),
        EVERYTHING_ROUTE => board_charts::board_specifications(graphs, mac),
        "energy" => match super::energy_specifications(fan_count) {
            Ok(specifications) => specifications,
            Err(error) => {
                unreachable!("the fan chart draws the {FILES_FANS_MAX} fans files hold: {error}")
            }
        },
        _ => super::route_specifications(route, mac.levels),
    }
}

/// The Self page's charts: what the recording process spent of the CPU and of memory, read from
/// its own row in each second. Only the files hold these readings.
fn self_specifications() -> Vec<super::Specification> {
    let mut cpu = super::specification(
        "live-recording-cpu",
        "Recording CPU",
        "%",
        vec![super::reading(
            "recording_cpu_percent",
            "Recording process",
            "#5794f2",
            1.0,
        )],
    );
    cpu.help = "The CPU time the recording process spent each second, user and system together. \
        100% is one CPU core. The builders it starts are processes of their own and are not \
        counted. A second without its reading leaves a gap."
        .into();
    let mut footprint = super::specification(
        "live-recording-footprint",
        "Recording memory footprint",
        "MiB",
        vec![super::reading(
            "recording_footprint_bytes",
            "Recording process",
            "#ff9830",
            MEBIBYTE,
        )],
    );
    footprint.help = "The memory macOS charges the recording process for, as Activity Monitor \
        shows it. A second without its reading leaves a gap."
        .into();
    vec![cpu, footprint]
}

const MEBIBYTE: f32 = 1_048_576.0;

/// The fans `points` read: one past the last fan with a reading, since the files keep no count of
/// fans.
pub(crate) fn files_fan_count(points: &Points) -> usize {
    (0..FILES_FANS_MAX)
        .rev()
        .find(|&fan| line_of(None, "fan_rpm", Some(fan)).is_some_and(|line| points.has_value(line)))
        .map_or(0, |fan| fan + 1)
}

/// The performance levels as the facts of the file that holds the newest of `points` name them.
fn files_levels(points: &Points) -> Option<[PerformanceLevel; 2]> {
    let levels = points
        .levels()?
        .each_ref()
        .map(|level| PerformanceLevel::named(&level.name, level.logical_cpus));
    let newest = points.count().checked_sub(1)?;
    crate::live_inventory::checked_levels(levels, cpu_count(points, newest))
}

fn cpu_count(points: &Points, index: usize) -> Option<u64> {
    if !points.lines().contains(&Line::LogicalCpus) {
        return None;
    }
    points.value(index, Line::LogicalCpus)?.to_u64()
}

/// The charts of `specifications`, then the charts by owner `owners`, over the
/// whole spans of `points`' level inside wall seconds `seconds`, leaving out the points outside
/// them. A span the range's edge cuts draws nothing, since a range is any length the user picks
/// or drags.
fn files_panels(
    specifications: &[super::Specification],
    owners: &[OwnersDrawn],
    points: &Points,
    seconds: &Range<u64>,
    shown: Shown<'_>,
) -> Result<Vec<Rc<Panel>>, String> {
    let mut panels = Vec::with_capacity(specifications.len() + 1);
    let Some((drawn, domain)) = files_drawn(points, seconds) else {
        for specification in specifications {
            panels.push(Rc::new(super::empty_panel(specification)?));
        }
        for owners in owners {
            panels.push(Rc::new(owners.empty_panel()?));
        }
        return Ok(panels);
    };

    let coordinates = files_panels_coordinates(&drawn, &domain)?;
    for specification in specifications {
        let panel = if shown.shows(&specification.id) {
            let mut panel = super::panels_panel(specification, &domain, &drawn, &coordinates)?;
            for (line, reading) in panel.lines.iter_mut().zip(&specification.lines) {
                let source = reading.file_line(&reading.key);
                if points.level() == Level::Second {
                    if matches!(
                        source,
                        Line::CpuLevelFrequency(_) | Line::DiskReadLatency | Line::DiskWriteLatency
                    ) {
                        files_panels_idle(line, source, &drawn);
                    }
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
    for owners in owners {
        panels.push(Rc::new(owners.panel(
            &domain,
            &drawn,
            &coordinates,
            shown,
        )?));
    }
    Ok(panels)
}

/// Only ticks without a measured mean can be idle. Keep their chart-local
/// indices so that cropping a recording leaves the marks beside their ticks.
fn files_panels_idle(line: &mut crate::data::Line, source: Line, drawn: &FilesPoints<'_>) {
    const _: () = assert!(crate::data::LIVE_SAMPLE_LIMIT <= 1 << u16::BITS);
    for &(index, _) in &line.losses {
        if drawn.points.idle_at(drawn.first + index, source) {
            let Ok(index) = u16::try_from(index) else {
                unreachable!("an idle point lies within the chart");
            };
            line.idle.push(index);
        }
    }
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
    match name {
        Some(name) if points.level() == Level::Second => {
            assert_eq!(name.wall_second, second);
            (0..drawn.count()).find(|&index| drawn.place(index).name() == name)
        }
        _ => (0..drawn.count()).rev().find(|&index| {
            let first = drawn.wall_second(index);
            (first..first + domain.stride).contains(&second)
        }),
    }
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
    // The points run oldest first, so those before the charts' first second come first and
    // those from their end on come last.
    let first = (0..points.count())
        .take_while(|&index| points.wall_second(index) < domain.first)
        .count();
    let end = first
        + (first..points.count())
            .take_while(|&index| points.wall_second(index) < domain.end)
            .count();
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
            recent_first: seconds.end,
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
    let (segments, places) = if points.points.level() == Level::Second {
        let (segments, places) = files_panels_coordinates_readings(points);
        (segments, Some(places.into()))
    } else {
        // A span can hold the readings of several runs, and the chart breaks its line where no
        // reading covers a span.
        (vec![0; count], None)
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
        "cpu_percent_one_core" => Line::CpuBusySum,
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
        "network_rx_bps" => Line::NetworkReceived,
        "network_tx_bps" => Line::NetworkSent,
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

    fn value(&self, reading: &Reading, index: usize) -> Result<(Option<f32>, Evidence), String> {
        let line = reading.file_line(&reading.key);

        // A line's value is finite, and no line a page reads comes near an f32's largest, so
        // narrowing it only rounds.
        let value = self.points.value(self.first + index, line);
        let evidence = self.points.evidence(self.first + index, line);
        Ok((value.and_then(|value| value.to_f32()), evidence))
    }

    /// The highest reading of the span a point stands for, named as the files name it. A point of
    /// the second level stands for its own reading alone, which is then its highest.
    fn reach(&self, reading: &Reading, index: usize) -> Result<Option<LineReach>, String> {
        let key = reading.reach.unwrap_or(&reading.key);
        let line = reading.file_line(key);
        let high = self.points.high(self.first + index, line);

        Ok(high.map(|high| LineReach {
            high: high.value,
            peak: high.name,
        }))
    }
}
