//! The Apps page's charts of the chosen App by process group: its groups on lines of their own,
//! or the one group the page names, from the groups the read of the page took.
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Range;

use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{OwnerLine, Points};

use super::super::super::{GIBIBYTE, Reading, Specification, reading};
use super::super::{Shown, files_whole_spans};
use super::{OwnersDrawn, app_display_name, measure_index, owner_line_name};

/// The process groups of the chosen App whose charts the Apps page draws, as its executable filter
/// names them.
pub enum ChosenGroups {
    /// Every group, where the page names none.
    Every,
    /// The group of the executable of this name.
    Named(Vec<u8>),
    /// A group the files keep under no name, that of processes whose executable's name is empty or
    /// unavailable, whose charts the files draw none of.
    Unnamed,
}

impl ChosenGroups {
    /// Only the page showing all groups ranks them against one another.
    pub fn include_ranked_charts(&self, charts: &mut BTreeSet<String>) {
        if matches!(self, Self::Every) {
            charts.extend(GROUP_CHARTS.iter().map(|chart| chart.id.to_owned()));
        }
    }
}

/// A chart of the chosen App by process group.
struct GroupChart {
    /// The chart's id where it draws every group.
    id: &'static str,
    /// The chart's id where it draws one group the page names.
    named_id: &'static str,
    title: &'static str,
    unit: &'static str,
    /// The measures the chart draws a line of each group under.
    measures: &'static [GroupMeasure],
    /// The measure of `MEASURES` the chart ranks the groups under where it draws every group, to
    /// draw the highest on lines of their own.
    rank: &'static str,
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

/// The chosen App's charts by process group, in the order the page draws them.
const GROUP_CHARTS: [GroupChart; 8] = [
    GroupChart {
        id: "live-process-groups-cpu",
        named_id: "live-process-group-cpu",
        title: "CPU by process",
        unit: "%",
        // Nanoseconds of CPU time per second, of which one core's 1e9 is 100%.
        measures: &[GroupMeasure::of("cpu_ns", 1e7)],
        rank: "cpu_ns",
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-resident",
        named_id: "live-process-group-resident",
        title: "Resident memory by process",
        unit: "GiB",
        measures: &[GroupMeasure::of("resident_bytes", GIBIBYTE)],
        rank: "resident_bytes",
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-footprint",
        named_id: "live-process-group-footprint",
        title: "Footprint by process",
        unit: "GiB",
        measures: &[GroupMeasure::of("footprint_bytes", GIBIBYTE)],
        rank: "footprint_bytes",
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-disk",
        named_id: "live-process-group-disk",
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
        rank: "disk_bytes",
        stacked: false,
    },
    GroupChart {
        id: "live-process-groups-power",
        named_id: "live-process-group-power",
        title: "Power by process",
        unit: "W",
        // Nanojoules per second.
        measures: &[GroupMeasure::of("energy_nj", 1e9)],
        rank: "energy_nj",
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-wakeups",
        named_id: "live-process-group-wakeups",
        title: "Idle wakeups by process",
        unit: "/s",
        measures: &[GroupMeasure::of("idle_wakeups", 1.0)],
        rank: "idle_wakeups",
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-pageins",
        named_id: "live-process-group-pageins",
        title: "Page-ins by process",
        unit: "pages/s",
        measures: &[GroupMeasure::of("pageins", 1.0)],
        rank: "pageins",
        stacked: true,
    },
    GroupChart {
        id: "live-process-groups-threads",
        named_id: "live-process-group-threads",
        title: "Threads by process",
        unit: "threads",
        measures: &[GroupMeasure::of("threads", 1.0)],
        rank: "threads",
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
    that rank highest under the chart's measure over the range shown, by their mean, or by their \
    highest reading for memory and threads, draw lines of their own, by name, and Other adds up \
    the rest. Each point is the group's mean over the seconds it covers.";
const NAMED_GROUP_HELP: &str = "The chosen App's processes that run the chosen executable, added \
    up. Each point is the group's mean over the seconds it covers.";

/// The measures of `MEASURES` the Apps page ranks the chosen App's process groups under for the
/// `shown` charts of the `chosen` groups, none where it shows none of those charts. Each chart of
/// every group ranks the groups it draws under its own rank measure, so that comes with it.
#[must_use]
pub fn page_group_measures(shown: Shown<'_>, chosen: &ChosenGroups) -> Vec<usize> {
    let mut measures = match chosen {
        ChosenGroups::Every => {
            let mut measures = page_group_measures_shown(shown, |chart| chart.id);
            measures.extend(page_group_measures_ranked(shown));
            measures
        }
        ChosenGroups::Named(_) => page_group_measures_shown(shown, |chart| chart.named_id),
        ChosenGroups::Unnamed => Vec::new(),
    };
    measures.sort_unstable();
    measures.dedup();
    measures
}

/// The measures of the charts by process group `shown` shows, by the chart's id `id` gives.
fn page_group_measures_shown(
    shown: Shown<'_>,
    id: impl Fn(&GroupChart) -> &'static str,
) -> Vec<usize> {
    let charts = GROUP_CHARTS.iter().filter(|chart| shown.shows(id(chart)));
    let measures = charts.flat_map(|chart| chart.measures);
    measures
        .map(|measure| measure_index(measure.measure))
        .collect()
}

/// The rank measures of the charts of every group `shown` shows.
fn page_group_measures_ranked(shown: Shown<'_>) -> Vec<usize> {
    let charts = GROUP_CHARTS.iter().filter(|chart| shown.shows(chart.id));
    charts.map(|chart| measure_index(chart.rank)).collect()
}

/// The Apps page's charts by process group of the `chosen` groups of the App whose groups `points`
/// rank over wall seconds `shown`, the range the charts show, each with no reading where they rank
/// none of its measures.
pub fn page_app_groups(
    points: &Points,
    chosen: &ChosenGroups,
    shown: &Range<u64>,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    let mut charts = Vec::with_capacity(GROUP_CHARTS.len());
    for chart in &GROUP_CHARTS {
        let rank = measure_index(chart.rank);
        let groups = match chosen {
            ChosenGroups::Every if points.group_measures().contains(&rank) => {
                page_app_groups_drawn(points, rank, shown)?
            }
            ChosenGroups::Every => GroupsDrawn::every(Vec::new(), false),
            ChosenGroups::Named(name) => GroupsDrawn::named(name),
            ChosenGroups::Unnamed => return Ok(Vec::new()),
        };
        charts.push(chart.drawn(points, &groups)?);
    }
    Ok(charts)
}

/// The process groups the charts draw.
struct GroupsDrawn {
    /// The groups on lines of their own, by name.
    drawn: Vec<(KeyKind, Vec<u8>)>,
    /// Whether other groups draw together as Other.
    other: bool,
    /// Each chart's id.
    chart_id: fn(&GroupChart) -> &'static str,
    /// What the charts draw of the groups.
    help: &'static str,
}

impl GroupsDrawn {
    /// Every group: those `drawn` on lines of their own, and where `other` holds the rest as
    /// Other.
    fn every(drawn: Vec<(KeyKind, Vec<u8>)>, other: bool) -> Self {
        Self {
            drawn,
            other,
            chart_id: |chart| chart.id,
            help: GROUP_HELP,
        }
    }

    /// The one group of the executable named `name`.
    fn named(name: &[u8]) -> Self {
        Self {
            drawn: vec![(KeyKind::Executable, name.to_vec())],
            other: false,
            chart_id: |chart| chart.named_id,
            help: NAMED_GROUP_HELP,
        }
    }
}

/// The groups the charts draw of those `points` rank under measure `rank` over the whole spans of
/// wall seconds `shown` the charts draw: the highest on lines of their own, and the rest as Other.
fn page_app_groups_drawn(
    points: &Points,
    rank: usize,
    shown: &Range<u64>,
) -> Result<GroupsDrawn, ReadError> {
    let ranked = points.ranked_groups_in(rank, files_whole_spans(points, shown))?;
    let mut drawn: Vec<(KeyKind, Vec<u8>)> = ranked
        .ranked()
        .iter()
        .take(DRAWN_MAX)
        .map(|group| (group.kind, group.key.clone()))
        .collect();
    drawn.sort_by_cached_key(|(kind, key)| app_display_name(*kind, key).to_lowercase());
    Ok(GroupsDrawn::every(drawn, ranked.ranked().len() > DRAWN_MAX))
}

impl GroupChart {
    /// What the chart draws of the groups `groups`, from the points of `points` under each of its
    /// measures, none where `points` rank the groups under none of them.
    fn drawn(&self, points: &Points, groups: &GroupsDrawn) -> Result<OwnersDrawn, ReadError> {
        let mut lines: Vec<Reading> =
            Vec::with_capacity(self.measures.len() * (groups.drawn.len() + 1));
        let mut owners = Vec::with_capacity(self.measures.len());
        for group_measure in self.measures {
            let other = format!("Other{}", group_measure.suffix);
            for (index, (kind, key)) in groups.drawn.iter().enumerate() {
                let name = format!("{}{}", app_display_name(*kind, key), group_measure.suffix);
                let name = owner_line_name(name, lines.len() + 1, |name| {
                    lines.iter().any(|line| line.name == name) || (groups.other && name == other)
                });
                lines.push(group_measure.reading(OwnerLine::Drawn(index), name));
            }
            if groups.other {
                lines.push(group_measure.reading(OwnerLine::Other, other));
            }
            let measure = measure_index(group_measure.measure);
            if points.group_measures().contains(&measure) {
                owners.push((measure, points.group_points(measure, &groups.drawn)?));
            }
        }

        Ok(OwnersDrawn {
            keys: groups.drawn.clone(),
            specification: Specification {
                id: (groups.chart_id)(self).into(),
                title: self.title.into(),
                unit: self.unit,
                lines,
                maximum: None,
                stack: self.stacked,
                fill: if self.stacked { 0.45 } else { 0.1 },
                help: groups.help.into(),
                caption: None,
                board: None,
            },
            points: owners,
            help: groups.help.to_owned(),
            owner: None,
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
