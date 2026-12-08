//! The Apps page's charts of the chosen App by process group: its groups on lines of their own,
//! from the groups the read of the page took.
use std::borrow::Cow;

use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{OwnerLine, Points};

use super::super::super::{Reading, Specification, reading};
use super::super::Shown;
use super::{OwnersDrawn, app_display_name, measure_index};

/// A chart of the chosen App by process group.
struct GroupChart {
    id: &'static str,
    title: &'static str,
    unit: &'static str,
    /// The measures the chart draws a line of each group under.
    measures: &'static [GroupMeasure],
    /// Whether the groups stack, as they do where they add up to the App's total. Disk draws reads
    /// above the axis and writes below, so it does not.
    stacked: bool,
}

/// A measure a chart by process group draws.
struct GroupMeasure {
    /// The measure's name in `MEASURES`.
    measure: &'static str,
    /// What one of the chart's unit is in the measure's own unit per second, or for a gauge in its
    /// own unit.
    divisor: f32,
    /// What follows the group's name in the name of its line.
    suffix: &'static str,
    /// Whether its lines draw below the axis.
    negative: bool,
}

impl GroupMeasure {
    const fn of(measure: &'static str, divisor: f32) -> Self {
        Self {
            measure,
            divisor,
            suffix: "",
            negative: false,
        }
    }
}

/// The chosen App's charts by process group, in the worker's order.
const GROUP_CHARTS: [GroupChart; 8] = [
    GroupChart {
        id: "live-process-groups-cpu",
        title: "CPU by process",
        unit: "%",
        // Nanoseconds of CPU time per second, of which one core's 1e9 is 100%.
        measures: &[GroupMeasure::of("cpu_ns", 1e7)],
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-resident",
        title: "Resident memory by process",
        unit: "GiB",
        measures: &[GroupMeasure::of("resident_bytes", 1_073_741_824.0)],
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-footprint",
        title: "Footprint by process",
        unit: "GiB",
        measures: &[GroupMeasure::of("footprint_bytes", 1_073_741_824.0)],
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-disk",
        title: "Disk by process",
        unit: "MB/s",
        // Bytes per second.
        measures: &[
            GroupMeasure {
                suffix: " read",
                ..GroupMeasure::of("disk_read_bytes", 1e6)
            },
            GroupMeasure {
                suffix: " written",
                negative: true,
                ..GroupMeasure::of("disk_written_bytes", 1e6)
            },
        ],
        stacked: false,
    },
    GroupChart {
        id: "live-process-groups-power",
        title: "Power by process",
        unit: "W",
        // Nanojoules per second.
        measures: &[GroupMeasure::of("energy_nj", 1e9)],
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-wakeups",
        title: "Idle wakeups by process",
        unit: "/s",
        measures: &[GroupMeasure::of("idle_wakeups", 1.0)],
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-pageins",
        title: "Page-ins by process",
        unit: "pages/s",
        measures: &[GroupMeasure::of("pageins", 1.0)],
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-threads",
        title: "Threads by process",
        unit: "threads",
        measures: &[GroupMeasure::of("threads", 1.0)],
        stacked: true,
    },
];

/// The most process groups a chart by process group draws on lines of their own. The others draw
/// together as Other.
const DRAWN_MAX: usize = 7;

/// The prototype's classic palette, in the groups' order.
const GROUP_COLORS: [&str; 10] = [
    "#73bf69", "#f2cc0c", "#5794f2", "#ff9830", "#f2495c", "#b877d9", "#37872d", "#e0b400",
    "#1f60c4", "#c15c17",
];
const _: () = assert!(DRAWN_MAX <= GROUP_COLORS.len());
/// The color of the Other line.
const OTHER_COLOR: &str = "#898995";

const GROUP_HELP: &str = "The chosen App's processes, grouped by executable. The seven groups \
    with the highest mean CPU over the range shown draw lines of their own, by name, and Other \
    adds up the rest. Each point is the group's mean over the seconds it covers.";

/// The measure every chart by process group ranks the groups it draws by.
const RANK_MEASURE: &str = "cpu_ns";

/// The measures of `MEASURES` the Apps page ranks the chosen App's process groups under for the
/// `shown` charts, none where it shows none of its charts by process group. CPU ranks the groups
/// every chart draws, so it comes with any of them.
#[must_use]
pub fn page_group_measures(shown: Shown<'_>) -> Vec<usize> {
    let mut measures = Vec::new();
    for chart in GROUP_CHARTS.iter().filter(|chart| shown.shows(chart.id)) {
        for measure in chart.measures {
            measures.push(measure_index(measure.measure));
        }
    }
    if !measures.is_empty() {
        measures.push(measure_index(RANK_MEASURE));
    }
    measures.sort_unstable();
    measures.dedup();
    measures
}

/// The Apps page's charts by process group of the App whose groups `points` rank, each with no
/// reading where they rank none of its measures.
pub fn page_app_groups(points: &Points) -> Result<Vec<OwnersDrawn>, ReadError> {
    let rank = measure_index(RANK_MEASURE);
    let drawn = if points.group_measures().contains(&rank) {
        page_app_groups_drawn(points, rank)?
    } else {
        GroupsDrawn::default()
    };

    GROUP_CHARTS
        .iter()
        .map(|chart| chart.drawn(points, &drawn))
        .collect()
}

/// The process groups the charts draw.
#[derive(Default)]
struct GroupsDrawn {
    /// The groups on lines of their own, by name.
    drawn: Vec<(KeyKind, Vec<u8>)>,
    /// Whether other groups draw together as Other.
    other: bool,
}

/// The groups the charts draw of those `points` rank under measure `rank`: the highest on lines
/// of their own, and the rest as Other.
fn page_app_groups_drawn(points: &Points, rank: usize) -> Result<GroupsDrawn, ReadError> {
    let ranked = points.ranked_groups(rank)?;
    let mut drawn: Vec<(KeyKind, Vec<u8>)> = ranked
        .ranked()
        .iter()
        .take(DRAWN_MAX)
        .map(|group| (group.kind, group.key.clone()))
        .collect();
    drawn.sort_by_cached_key(|(kind, key)| app_display_name(*kind, key).to_lowercase());
    Ok(GroupsDrawn {
        drawn,
        other: ranked.ranked().len() > DRAWN_MAX,
    })
}

impl GroupChart {
    /// What the chart draws of the groups `groups`, from the points of `points` under each of its
    /// measures, none where `points` rank the groups under none of them.
    fn drawn(&self, points: &Points, groups: &GroupsDrawn) -> Result<OwnersDrawn, ReadError> {
        let mut lines = Vec::with_capacity(self.measures.len() * (groups.drawn.len() + 1));
        let mut owners = Vec::with_capacity(self.measures.len());
        for group_measure in self.measures {
            for (index, (kind, key)) in groups.drawn.iter().enumerate() {
                let name = format!("{}{}", app_display_name(*kind, key), group_measure.suffix);
                lines.push(group_measure.reading(OwnerLine::Drawn(index), name));
            }
            if groups.other {
                let name = format!("Other{}", group_measure.suffix);
                lines.push(group_measure.reading(OwnerLine::Other, name));
            }
            let measure = measure_index(group_measure.measure);
            if points.group_measures().contains(&measure) {
                owners.push((measure, points.group_points(measure, &groups.drawn)?));
            }
        }

        Ok(OwnersDrawn {
            specification: Specification {
                id: self.id,
                title: self.title,
                unit: self.unit,
                lines,
                maximum: None,
                stack: self.stacked,
                fill: if self.stacked { 0.45 } else { 0.1 },
                help: GROUP_HELP,
                caption: None,
            },
            points: owners,
            help: GROUP_HELP.to_owned(),
        })
    }
}

impl GroupMeasure {
    /// The line of `line`, a group of those drawn or Other, named `name`.
    fn reading(&self, line: OwnerLine, name: String) -> Reading {
        let (color, channel) = match line {
            OwnerLine::Drawn(group) => (GROUP_COLORS[group], Some(group)),
            OwnerLine::Other => (OTHER_COLOR, None),
        };
        Reading {
            name: Cow::Owned(name),
            channel,
            negative: self.negative,
            ..reading(self.measure, "", color, self.divisor)
        }
    }
}
