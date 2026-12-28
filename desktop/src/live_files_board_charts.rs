//! The board's graphs of the whole Mac, which its graphs by App stand beside.
use std::borrow::Cow;

use recording_files::lines::Line;

use num_traits::ToPrimitive;

use super::super::{GIBIBYTE, PerformanceLevel, Reading, Specification, level_line_name, reading};
use super::CHART_LINES_MAX;
use crate::charts::board::{BoardForm, BoardPlot, Limit, OwnerLayers};
use crate::charts::condense::Condense;
use crate::charts::cores::CoreLevel;
use crate::live_graph_readings::{MacReading, Units};
use crate::live_graphs::{CORE_READING, Drawing, Graph, Graphs, NamedReading, Stand};

/// The colors of a graph's lines, the first the one to read first. Color on a board names an App,
/// so a graph of the Mac's parts takes none.
const PLAIN: [&str; 3] = ["#eef0f4", "#9aa1af", "#666d7b"];
/// The colors of what comes in and what goes out, steel blues which no App has.
const DIRECTIONS: [&str; 2] = ["#8fc3f5", "#5480ab"];
/// The colors of a stack's layers from its lowest up, as its parts come in a description. The
/// third is warm, so that a thin layer between two blues is still found.
const LAYERS: [&str; 4] = ["#6296cc", "#3f6389", "#e3b341", "#3b4351"];
const PROCESSOR_HEAT: &str = "#ff9d5c";
/// The opacity under a line that stands alone, and under each side of a mirrored graph.
pub(crate) const FILL_ALONE: f32 = 0.13;
const FILL_MIRRORED: f32 = 0.55;

/// What the recording says of the Mac that made it, each none before a file says it.
#[derive(Clone, Copy)]
pub(super) struct Mac<'facts> {
    pub(super) levels: Option<&'facts [PerformanceLevel; 2]>,
    pub(super) memory_bytes: Option<u64>,
    /// How many logical CPUs it has.
    pub(super) cores: Option<u64>,
}

impl Mac<'_> {
    /// Before the first file is read.
    pub(super) const UNKNOWN: Self = Self {
        levels: None,
        memory_bytes: None,
        cores: None,
    };
}

/// Those of `graphs` that draw lines of the whole Mac, and those that draw nothing for
/// what their descriptions say.
pub(super) fn board_specifications(graphs: &Graphs, mac: Mac<'_>) -> Vec<Specification> {
    let graphs = graphs.iter();
    let drawn = graphs.filter_map(|graph| match &graph.drawing {
        Drawing::Lines { lines, stand } => Some(lines_drawn(graph, (lines, *stand), mac)),
        Drawing::States(rows) => Some(states_drawn(graph, rows, mac)),
        Drawing::Cores => Some(cores_drawn(graph, mac)),
        Drawing::Refused(_) => Some(Specification {
            board: plot(Units::NONE),
            ..graph_specification((graph, mac), Vec::new())
        }),
        Drawing::Split(_) => None,
    });
    drawn.collect()
}

fn lines_drawn(
    graph: &Graph,
    (lines, stand): (&[NamedReading], Stand),
    mac: Mac<'_>,
) -> Specification {
    let colors = match stand {
        Stand::Apart => &PLAIN[..],
        Stand::Mirrored => &DIRECTIONS[..],
        Stand::Stacked => &LAYERS[..],
    };
    assert!(lines.len() <= colors.len());
    let mut drawn: Vec<Reading> = lines
        .iter()
        .zip(colors)
        .enumerate()
        .map(|(index, (line, color))| Reading {
            negative: stand == Stand::Mirrored && index > 0,
            ..line_drawn(line, color, mac.levels)
        })
        .collect();
    let mut units = lines[0].reading.units;
    let mut limits = lines_limits((lines, stand), mac);
    if own_cost(lines) {
        // Without a count of the cores there is no reading to draw either.
        let cores = mac.cores.and_then(|cores| cores.to_f32()).unwrap_or(1.0);
        drawn[0].divisor *= cores;
        units.top_min = OWN_COST_TOP_MIN;
        limits.clear();
    }
    let installed = limits.last().filter(|_| memory_used_alone(lines));
    // The line to read first draws last, over the others.
    if stand == Stand::Apart {
        drawn.reverse();
    }
    Specification {
        unit: units.format.unit(),
        stack: stand == Stand::Stacked,
        fill: match (stand, drawn.len()) {
            (Stand::Mirrored, _) => FILL_MIRRORED,
            (Stand::Stacked, _) => 1.0,
            (Stand::Apart, 1) => FILL_ALONE,
            // A fill would hide one line behind another where they cross.
            (Stand::Apart, _) => 0.0,
        },
        board: BoardPlot {
            mirrored: stand == Stand::Mirrored || lines.iter().any(|line| line.reading.signed()),
            installed: installed.map(|installed| installed.top),
            limits,
            ..plot(units)
        },
        ..graph_specification((graph, mac), drawn)
    }
}

fn states_drawn(graph: &Graph, rows: &[NamedReading], mac: Mac<'_>) -> Specification {
    let lines = rows.iter().map(|row| line_drawn(row, PLAIN[0], mac.levels));
    let states = rows.iter().map(|row| {
        let Some(state) = row.reading.state_row() else {
            unreachable!("a graph of states has a reading without any");
        };
        state
    });
    Specification {
        board: BoardPlot {
            form: BoardForm::States(states.collect()),
            ..plot(Units::NONE)
        },
        ..graph_specification((graph, mac), lines.collect())
    }
}

/// The most cores a graph draws, more than any Mac with an Apple chip has.
const CORES_MAX: usize = 32;
const _: () = assert!(CORES_MAX <= CHART_LINES_MAX);

/// A row for each core of the Mac, those of the fastest level first. Before a file says how many
/// it has, the graph reads as many as it can draw.
fn cores_drawn(graph: &Graph, mac: Mac<'_>) -> Specification {
    let cores = mac.cores.and_then(|cores| usize::try_from(cores).ok());
    let cores = cores.unwrap_or(CORES_MAX).min(CORES_MAX);
    // macOS numbers the cores of the slower level first.
    let slower = mac.levels.map_or(0, |[_, slower]| slower.logical_cpus);
    let slower = usize::try_from(slower).map_or(0, |slower| slower.min(cores));
    let mut levels = Vec::with_capacity(2);
    let mut lines = Vec::with_capacity(cores);
    for (level, of_level) in [slower..cores, 0..slower].into_iter().enumerate() {
        if of_level.is_empty() {
            continue;
        }
        let name = mac
            .levels
            .map_or("Cores", |levels| levels[level].name.as_str());
        levels.push(CoreLevel {
            name: name.to_owned(),
            cores: of_level.len(),
        });
        lines.extend(of_level.map(|core| Reading {
            channel: Some(core),
            ..reading(CORE_READING, format!("{name} {core}"), PLAIN[0], 1.0)
        }));
    }
    Specification {
        unit: "%",
        board: BoardPlot {
            form: BoardForm::Cores(levels),
            ..plot(Units::NONE)
        },
        ..graph_specification((graph, mac), lines)
    }
}

/// Where the axis of a graph of `lines` may end. What memory holds adds up to nearly all of it,
/// so that stack ends where the memory installed does, and so does a line of all that is used.
fn lines_limits((lines, stand): (&[NamedReading], Stand), mac: Mac<'_>) -> Vec<Limit> {
    let of_memory = lines.iter().all(|line| {
        matches!(
            line.reading.line,
            Line::MemoryApp | Line::MemoryWired | Line::MemoryCompressed | Line::MemoryFileBacked
        )
    });
    let holds_all = (of_memory && stand == Stand::Stacked) || memory_used_alone(lines);
    match mac.memory_bytes {
        Some(installed) if holds_all => memory_limits(installed),
        _ => lines[0].reading.units.format.limits().to_vec(),
    }
}

/// The least of the processor, in percent, that a graph of what Flightdeck's own recording used
/// ends at. On the scale of the other graphs it would be a line along the bottom.
const OWN_COST_TOP_MIN: f32 = 0.1;

/// Whether a graph of `lines` draws what Flightdeck's own recording used of the processor, which
/// the recording keeps as a part of one core.
fn own_cost(lines: &[NamedReading]) -> bool {
    matches!(lines, [line] if line.reading.line == Line::RecordingCpu)
}

/// Whether a graph of `lines` draws all the memory the Mac uses and nothing else.
fn memory_used_alone(lines: &[NamedReading]) -> bool {
    matches!(lines, [line] if line.reading.line == Line::MemoryUsed)
}

/// Where a graph of all the Mac's memory ends.
pub(super) fn memory_limits(installed_bytes: u64) -> Vec<Limit> {
    let Some(installed) = installed_bytes.to_f32().filter(|bytes| *bytes > 0.0) else {
        return Vec::new();
    };
    let top = installed / GIBIBYTE;
    vec![Limit::of(top, top / 2.0)]
}

fn line_drawn(
    line: &NamedReading,
    color: &'static str,
    levels: Option<&[PerformanceLevel; 2]>,
) -> Reading {
    let heat = line.reading.line == Line::CpuCelsius;
    let color = if heat { PROCESSOR_HEAT } else { color };
    let mut drawn = mac_line(&line.reading, "", color);
    drawn.name = match (&line.name, line.reading.level()) {
        (Some(name), _) => name.clone().into(),
        (None, Some(level)) => level_line_name(levels, level, |level| level.name.as_str()),
        (None, None) => unreachable!("a line the Mac doesn't name has a name"),
    };
    drawn
}

/// The line that draws `source`, named `name`.
pub(super) fn mac_line(
    source: &MacReading,
    name: impl Into<Cow<'static, str>>,
    color: &'static str,
) -> Reading {
    Reading {
        channel: source.channel,
        resource: source.resource,
        ..reading(source.key.clone(), name, color, source.units.divisor)
    }
}

/// `graph` drawing `lines`, without a fill or a place to end.
pub(super) fn graph_specification(
    (graph, mac): (&Graph, Mac<'_>),
    lines: Vec<Reading>,
) -> Specification {
    let names = mac
        .levels
        .map(|levels| levels.each_ref().map(|level| level.name.as_str()));
    Specification {
        id: graph.id.clone().into(),
        title: graph.title_on(names).into(),
        unit: "",
        lines,
        stack: false,
        fill: 0.0,
        help: graph.help_on(names),
        board: plot(Units::NONE),
    }
}

/// Where the axis of a graph of readings in `units` may end.
pub(super) fn plot(units: Units) -> BoardPlot {
    BoardPlot {
        limits: units.format.limits().to_vec(),
        top_min: units.top_min,
        all: None,
        installed: None,
        mirrored: false,
        form: BoardForm::Lines,
        alone: false,
        owners: OwnerLayers::default(),
        condense: Condense::Average,
    }
}

/// `plot` for a graph that draws one App or process alone, whose readings are small beside those of
/// the whole Mac, so it ends at a round limit near its own highest.
pub(super) fn plot_alone(units: Units) -> BoardPlot {
    BoardPlot {
        limits: Vec::new(),
        top_min: units.format.top_min_alone().min(units.top_min),
        alone: true,
        ..plot(units)
    }
}

#[cfg(test)]
#[path = "live_files_board_charts_tests.rs"]
mod tests;
