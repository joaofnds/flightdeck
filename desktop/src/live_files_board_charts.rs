//! The board's graphs of the whole Mac, which its graphs by App stand beside.
use recording_files::lines::Line;

use super::super::{
    PerformanceLevel, Reading, Specification, level_line_name, reading, specification,
};
use crate::charts::board::BoardPlot;
use crate::live_graph_readings::{MacReading, Units};
use crate::live_graphs::{Dashboard, Drawing, Graph, NamedReading};

/// The colors of a graph's lines, the first the one to read first. Color on a board names an App,
/// so a graph of the Mac's parts takes none.
const PLAIN: [&str; 3] = ["#eef0f4", "#9aa1af", "#666d7b"];
/// The colors of what comes in and what goes out.
const DIRECTIONS: [&str; 2] = ["#dcc79a", "#94876b"];
const PROCESSOR_HEAT: &str = "#ff9d5c";
/// The opacity under a line that stands alone, and under each side of a mirrored graph.
const FILL_ALONE: f32 = 0.13;
const FILL_MIRRORED: f32 = 0.55;

/// The graphs of `dashboard` that draw lines of the whole Mac, and those that draw nothing for
/// what their descriptions say.
pub(super) fn board_specifications(
    dashboard: &Dashboard,
    levels: Option<&[PerformanceLevel; 2]>,
) -> Vec<Specification> {
    let graphs = dashboard.graphs.iter();
    let drawn = graphs.filter_map(|graph| match &graph.drawing {
        Drawing::Lines { lines, mirrored } => Some(lines_drawn(graph, (lines, *mirrored), levels)),
        Drawing::Refused(_) => Some(Specification {
            board: Some(plot(graph.units(), graph)),
            ..graph_specification(graph, Vec::new())
        }),
        Drawing::Split(_) => None,
    });
    drawn.collect()
}

fn lines_drawn(
    graph: &Graph,
    (lines, mirrored): (&[NamedReading], bool),
    levels: Option<&[PerformanceLevel; 2]>,
) -> Specification {
    let colors = if mirrored {
        &DIRECTIONS[..]
    } else {
        &PLAIN[..]
    };
    assert!(lines.len() <= colors.len());
    let mut drawn: Vec<Reading> = lines
        .iter()
        .zip(colors)
        .enumerate()
        .map(|(index, (line, color))| Reading {
            negative: mirrored && index > 0,
            ..line_drawn(line, color, levels)
        })
        .collect();
    let units = lines[0].reading.units;
    // The line to read first draws last, over the others.
    if !mirrored {
        drawn.reverse();
    }
    Specification {
        unit: units.format.unit(),
        fill: match drawn.len() {
            _ if mirrored => FILL_MIRRORED,
            1 => FILL_ALONE,
            // A fill would hide one line behind another where they cross.
            _ => 0.0,
        },
        board: Some(BoardPlot {
            mirrored: mirrored || lines.iter().any(|line| line.reading.signed()),
            ..plot(units, graph)
        }),
        ..graph_specification(graph, drawn)
    }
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
pub(super) fn mac_line(source: &MacReading, name: &'static str, color: &'static str) -> Reading {
    Reading {
        channel: source.channel,
        resource: source.resource,
        ..reading(source.key.clone(), name, color, source.units.divisor)
    }
}

/// `graph` drawing `lines`, without a fill or a place to end.
pub(super) fn graph_specification(graph: &Graph, lines: Vec<Reading>) -> Specification {
    let mut drawn = specification(graph.id.clone(), graph.title.clone(), "", lines);
    if let Some(help) = &graph.help {
        drawn.help = help.clone().into();
    }
    drawn
}

/// Where the axis of a graph of readings in `units` may end.
pub(super) fn plot(units: Units, graph: &Graph) -> BoardPlot {
    BoardPlot {
        limits: units.format.limits().to_vec(),
        top_min: units.top_min,
        all: None,
        mirrored: false,
        ends_only: !graph.tall,
    }
}
