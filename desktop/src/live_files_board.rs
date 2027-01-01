//! The Apps of a board, in its stacked graphs and its table. The graphs share one color for each
//! App, so a color means the same App in every graph and in the table.
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::level::Level;
use recording_files::lines::Line;
use recording_files::read::{
    By, OwnerProcess, Points, Question, RankedOwners, Stretch, StretchMeans, on_threads,
    on_threads_each,
};

use super::super::{core_counts, files_whole_spans};
use super::{AppKeyed, AppsQuestions, OwnersDrawn, Shown, measure_index};
use crate::charts::states::FANS_FAST_RPM;
use crate::live_graph_readings::Units;
use crate::live_graphs::{Graph, Graphs, Split};

#[path = "live_files_board_asked.rs"]
mod asked;
#[path = "live_files_board_kept.rs"]
mod kept;
#[path = "live_files_board_layers.rs"]
mod layers;
#[path = "live_files_board_leaders.rs"]
mod leaders;
#[path = "live_files_board_pace.rs"]
mod pace;
#[path = "live_files_board_palette.rs"]
mod palette;
#[path = "live_files_board_stack.rs"]
mod stack;
#[path = "live_files_board_table.rs"]
mod table;

pub use asked::{BoardAsked, board_asks, board_rankings};
pub use kept::{COLORS_KEPT_BYTES_MAX, ColorsKept, SizesKept};
use layers::{Layers, Sizes};
use leaders::{Leaders, Sums};
pub use pace::{PacedRange, RangePace};
use palette::{AppsPalette, Colors, Layer, OWNERS_MAX, Palette};
pub(super) use stack::{NO_OWNER_KEY, StackObservations, StackPoint};
pub use stack::{REST_OF_MAC, owner_name};
use table::TABLE_MEASURES;
pub use table::{
    BoardApp, BoardStarter, BoardStarters, BoardTable, Opened, PROCESSES_MEASURE, TableList,
    TableListed,
};
pub(super) use table::{TableRead, table_ranks_at, table_ranks_in};

/// The full colors the Apps of a board share, the first for the App that led its first chart the
/// first time the user saw one: ten soft hues and no full red, which an alarm keeps.
const COLORS: [&str; 10] = [
    "#5fa1f3", "#e6b55d", "#6cc185", "#b786db", "#ee8773", "#71cfd9", "#e78db9", "#777ad8",
    "#b4d181", "#d1c1f2",
];
/// The slate blues of the many small tools between them.
const QUIET_COLORS: [&str; 10] = [
    "#7696ae", "#617994", "#91adb9", "#608998", "#9899b3", "#50717f", "#a2a6c9", "#7d7a9c",
    "#7ea3ac", "#8888a0",
];
const APP_COLORS: Colors = Colors {
    full: &COLORS,
    quiet: &QUIET_COLORS,
};
/// The colors of a graph's programs or processes, paler than the Apps' own, since a full color on
/// a graph by App names an App.
const PART_COLORS: Colors = Colors {
    full: &[
        "#afd0f9", "#f2daae", "#b6e0c2", "#dbc2ed", "#f6c3b9", "#b8e7ec", "#f3c6dc", "#bbbcec",
    ],
    quiet: &[],
};

/// The whole-Mac lines those of `graphs` that split what the Mac read end at.
pub(in super::super) fn board_total_lines(
    graphs: &Graphs,
    shown: Shown<'_>,
) -> impl Iterator<Item = Line> {
    let splits = graphs.splits();
    let drawn = splits.filter(move |(graph, _)| shown.shows(&graph.id));
    drawn.filter_map(|(_, split)| Some(split.whole.as_ref()?.line))
}

/// What a graph of Apps reads beside the measures of the table in the table's own read. One that
/// asked for itself would read who did most and then those it draws, and two such graphs doubled
/// the time a page of a quarter of an hour took.
const BESIDE_TABLE_MEASURES: [&str; 2] = ["fastest_ns", "slower_ns"];

/// Whether the table's read takes the measure `name` for a graph of Apps.
#[must_use]
pub fn ranked_with_table(name: &str) -> bool {
    TABLE_MEASURES.contains(&name) || BESIDE_TABLE_MEASURES.contains(&name)
}

/// The measures a page of `graphs` ranks its Apps under, whichever of them are in view: those its
/// table shows, the one that counts their processes, and those read beside them that one of the
/// graphs draws.
#[must_use]
pub fn app_measures(graphs: &Graphs) -> Vec<usize> {
    let beside = BESIDE_TABLE_MEASURES.map(measure_index).into_iter();
    let drawn = |index: &usize| {
        let mut splits = graphs.splits();
        splits.any(|(_, split)| split.measure == *index && split.question().is_none())
    };
    let table = TABLE_MEASURES.into_iter().chain([PROCESSES_MEASURE]);
    table
        .map(measure_index)
        .chain(beside.filter(drawn))
        .collect()
}

/// The App of `ranked` that read most, none where none read anything.
pub fn board_leader(ranked: &RankedOwners) -> Option<AppKeyed> {
    let apps = ranked.ranked().iter();
    let app = apps
        .filter(|owner| owner.kind != KeyKind::Ungrouped)
        .max_by_key(|owner| ranked.reading(owner).sum)?;
    (ranked.reading(app).sum > 0).then(|| (app.kind, app.key.clone()))
}

/// The most layers a graph draws. An App past them is gray until another leaves, and then changes
/// color where it was drawn already, so they have to be more than any range needs. A Mac that
/// builds software needed 294.
const LAYERS_MAX: usize = 512;
/// The most lines a chart has, which are those of a stack: its layers, the others, the rest of the
/// Mac and the whole.
pub const CHART_LINES_MAX: usize = LAYERS_MAX + 3;

/// Whom a stack has room for where it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StackRoom {
    /// The least share of the stack's height that can be seen, for which an owner has a layer.
    pub layer_share_min: f64,
    /// Whether it ends at all the Mac has of the reading, where that has an end, and not at a scale
    /// that fits what was read.
    pub ends_at_all: bool,
    /// Whether a key names those that read most, who then have a layer however thin.
    pub keyed: bool,
}

impl StackRoom {
    /// That of the window's graphs. On a plot 250 points tall the least layer is a point.
    pub const WINDOW: Self = Self {
        layer_share_min: 1.0 / 250.0,
        ends_at_all: false,
        keyed: true,
    };
}

/// Whom a graph draws on layers of their own, and whom of those its key names.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Order {
    /// From the lowest up.
    layers: Vec<Layer>,
    /// The places in `layers` of those named, in the order the key names them.
    named: Vec<usize>,
}

impl Order {
    /// That of a graph that draws `owner` and nobody else.
    fn alone(owner: &AppKeyed) -> Self {
        Self {
            layers: vec![Layer::alone(owner)],
            named: vec![0],
        }
    }

    fn keys(&self) -> Vec<AppKeyed> {
        let layers = self.layers.iter();
        layers.map(|layer| layer.owner.clone()).collect()
    }
}

/// Whom one graph draws and names while its range slides.
#[derive(Clone, Default)]
struct Followed {
    layers: Layers,
    leaders: Leaders,
    order: Order,
}

/// What ranks the owners of a graph.
struct FollowedRanks<'a> {
    /// Over the wall seconds of the range.
    range: &'a RankedOwners,
    /// Over those before them that the plot still shows, none where it shows none.
    before: Option<&'a RankedOwners>,
    /// The seconds each layer of the graph draws the mean of at a point.
    point_seconds: u64,
    /// The most each owner read over one such point of both on average, none where nothing says.
    highest: Option<&'a StretchMeans>,
    room: StackRoom,
    /// The least height the graph ends at, in the unit of its measure.
    height_min: f64,
}

/// The least height that a graph of readings in `units` ends at, in the reading's own unit, where
/// its scale fits what was read.
fn fitted_height_min(units: Units) -> f64 {
    let limits = units.format.limits();
    let least = limits.first().map_or(units.top_min, |limit| limit.top);
    measured(units, least)
}

/// `value`, which is in the unit of the axis, in the reading's own.
fn measured(units: Units, value: f32) -> f64 {
    f64::from(value) * f64::from(units.divisor)
}

impl Followed {
    /// Follows the range to `range`, with at most `count` layers.
    fn follow(
        &mut self,
        ranks: &FollowedRanks<'_>,
        (split, range): (&Split, &PacedRange),
        count: usize,
    ) {
        let named = if ranks.room.keyed { split.apart } else { 0 };
        let sizes = Sizes::of(ranks);
        self.layers.follow(&sizes, range, (count, named.min(count)));
        if named > 0 {
            self.leaders.follow(&Sums::of(ranks.range), range, named);
        }

        let owners = self.layers.owners();
        let layers = owners.iter().map(|owner| sizes.layer(owner));
        let named = self.leaders.named().iter();
        let place = |named: &AppKeyed| owners.iter().position(|owner| owner == named);
        self.order = Order {
            layers: layers.collect(),
            named: named.filter_map(place).collect(),
        };
    }
}

/// The colors a board's Apps have, those the programs or processes of each graph have, and whom
/// each graph last drew, by the graph's id.
#[derive(Clone)]
pub(super) struct BoardColors {
    apps: AppsPalette,
    parts: BTreeMap<String, Palette>,
    orders: BTreeMap<String, Order>,
    /// Whom each graph the table of Apps ranks draws, with what it split when they were ranked,
    /// since another dashboard may give its id to another graph.
    followed: BTreeMap<String, (Split, Followed)>,
    /// The one App or process the graphs draw apart, with every other among the others, none where
    /// each draws all it can.
    singled: Option<AppKeyed>,
}

impl Default for BoardColors {
    fn default() -> Self {
        Self::with(AppsPalette::of(Palette::of(APP_COLORS)))
    }
}

impl BoardColors {
    /// The colors of a board that drew nothing yet, whose Apps have those of `apps`.
    fn with(apps: AppsPalette) -> Self {
        Self {
            apps,
            parts: BTreeMap::new(),
            orders: BTreeMap::new(),
            followed: BTreeMap::new(),
            singled: None,
        }
    }

    /// The color of `app`, none for an App no graph ever drew. While one is singled out the others
    /// have none, and have theirs again once it is let go.
    pub(super) fn color(&self, app: (KeyKind, &[u8])) -> Option<&'static str> {
        let singled = self.singled.as_ref();
        if singled.is_some_and(|(kind, key)| (*kind, key.as_slice()) != app) {
            return None;
        }
        if app.0 == KeyKind::Process {
            // A process takes no color from an App. It draws in that of the App that ran it, as far
            // as the name of its program tells that one, or in the first, since every App is gray
            // beside it.
            singled?;
            let process = OwnerProcess::of(app.0, app.1)?;
            let ran = self.apps.color_ran(process.executable_name);
            return ran.or(Some(COLORS[0]));
        }
        self.apps.color(app)
    }

    pub(super) fn color_own(&self, app: (KeyKind, &[u8])) -> Option<&'static str> {
        self.apps.color(app)
    }

    pub(super) fn give(&self, stacks: &[Vec<(AppKeyed, f64)>]) {
        let layers = |stack: &Vec<(AppKeyed, f64)>| {
            let layers = stack.iter().map(|(owner, share)| Layer {
                owner: owner.clone(),
                share: *share,
                sum: *share,
            });
            layers.collect::<Vec<_>>()
        };
        let stacks: Vec<_> = stacks.iter().map(layers).collect();
        self.apps.give(&stacks);
    }

    pub(super) fn singled(&self) -> Option<&AppKeyed> {
        self.singled.as_ref()
    }

    pub(super) fn single_out(&mut self, app: Option<AppKeyed>) {
        self.singled = app;
    }

    /// The App the layer `layer` of the graph `graph` last drew, counted from the lowest.
    pub(super) fn app_at(&self, graph: &str, layer: usize) -> Option<&AppKeyed> {
        let layer = self.orders.get(graph)?.layers.get(layer)?;
        Some(&layer.owner)
    }

    /// Whom a graph draws apart, or the App singled out alone where the graph splits Apps.
    fn order(&self, (graph, split): (&Graph, &Split), asked: &BoardAsked) -> Order {
        if split.question().is_some() {
            let asked = asked.of((graph, split));
            return asked.map_or_else(Order::default, |(order, _)| order.clone());
        }
        if let Some(singled) = &self.singled {
            return Order::alone(singled);
        }
        let followed = self.followed.get(&graph.id);
        followed.map_or_else(Order::default, |(_, followed)| followed.order.clone())
    }

    /// The color of `owner` in a graph, one of the board's own where the graph splits Apps and for
    /// the one singled out, which has that color in every graph.
    fn color_in(
        &self,
        (graph, split): (&Graph, &Split),
        owner: (KeyKind, &[u8]),
    ) -> Option<&'static str> {
        let singled = self.singled.as_ref();
        let alone = singled.is_some_and(|(kind, key)| (*kind, key.as_slice()) == owner);
        if split.by == By::App || alone {
            return self.color(owner);
        }
        self.parts.get(&graph.id)?.color(owner)
    }
}

/// The readings of a range that ranks its owners.
#[derive(Clone, Copy)]
pub struct RangeRead<'a> {
    pub points: &'a Points,
    /// The wall seconds of the range.
    pub shown: &'a Range<u64>,
    /// Those of them that no whole span of `points` covers, which only spans longer than a second
    /// leave out.
    pub ends: &'a [Stretch<'a>],
}

impl<'a> RangeRead<'a> {
    fn stretches(&self) -> Vec<Stretch<'a>> {
        let whole = Stretch {
            points: self.points,
            seconds: files_whole_spans(self.points, self.shown),
        };
        let ends = self.ends.iter().cloned();
        [whole].into_iter().chain(ends).collect()
    }

    /// The owners `question` groups processes into over the whole range, ranked under `measure`.
    pub fn ranked(&self, question: &Question, measure: usize) -> Result<RankedOwners, ReadError> {
        RankedOwners::over(question, measure, &self.stretches())
    }

    /// What the recording holds of the whole Mac over the same range. A glance goes without the
    /// ends.
    pub fn whole(&self) -> WholeRanged {
        let stretches = self.stretches();
        let lines = self.points.lines().iter();
        let counted: u64 = stretches
            .iter()
            .map(|Stretch { seconds, .. }| seconds.end.strict_sub(seconds.start))
            .sum();
        let shown = self.shown.end.strict_sub(self.shown.start);
        WholeRanged {
            lines: lines
                .filter_map(|&line| Some((line, LineRanged::over(line, &stretches)?)))
                .collect(),
            seconds_cut: shown.strict_sub(counted),
        }
    }
}

/// What the recording holds of the whole Mac over a range.
#[derive(Default, PartialEq)]
pub struct WholeRanged {
    /// Those of its lines that anybody read.
    pub lines: BTreeMap<Line, LineRanged>,
    /// How many seconds of the range count in none of them, since the recording keeps those only
    /// together with others that the range leaves out.
    pub seconds_cut: u64,
}

/// What the recording holds of a line over a range.
#[derive(Clone, Copy, PartialEq)]
pub struct LineRanged {
    pub mean: f64,
    /// The highest reading of one second, which every state has. A span of the network that the
    /// recording keeps no highest of counts as its mean.
    pub highest: f64,
    /// How many seconds the mean is of, each of which read the line: fewer than the range has where
    /// the Mac slept or the recorder did not run.
    pub seconds: u64,
    /// How many of them the fans ran fast in, where the line is of their speed.
    pub seconds_fast: u64,
}

impl LineRanged {
    /// Of `line` over `stretches`, none where nobody read it in them.
    fn over(line: Line, stretches: &[Stretch<'_>]) -> Option<Self> {
        let readings = stretches.iter().flat_map(|Stretch { points, seconds }| {
            let read = points.count_before(seconds.start)..points.count_before(seconds.end);
            read.filter_map(move |index| {
                let value = points.value(index, line)?;
                let highest = points.high(index, line).map_or(value, |high| high.value);
                Some((value, highest, points.seconds_read(index, line)))
            })
        });
        let mut sum = 0.0;
        let mut highest = f64::NEG_INFINITY;
        let (mut read, mut fast) = (0, 0);
        for (value, reached, seconds) in readings {
            sum += value * seconds.to_f64()?;
            highest = highest.max(reached);
            read += seconds;
            if line == Line::FanMean && value >= f64::from(FANS_FAST_RPM) {
                fast += seconds;
            }
        }
        let mean = sum / read.to_f64().filter(|seconds| *seconds > 0.0)?;
        Some(Self {
            mean,
            highest,
            seconds: read,
            seconds_fast: fast,
        })
    }
}

/// The Apps of a board ranked under each of its measures, over one stretch of seconds.
#[derive(Default)]
pub struct BoardRanks {
    by_measure: BTreeMap<usize, RankedOwners>,
}

/// The Apps of a range as its graphs draw them.
#[derive(Default)]
pub struct BoardShown {
    /// Over the range, as its table lists them.
    pub range: BoardRanks,
    /// Over the seconds before it that its plots still show.
    before: BoardRanks,
    /// The most each App read over one point of the graphs over both on average, by the measure of
    /// a graph that draws it, none where the points are of seconds.
    highest: BTreeMap<usize, StretchMeans>,
}

impl BoardRanks {
    /// The Apps of `read` ranked over its range by each reading taken of them, none where the read
    /// took no Apps, as before its first reading.
    pub fn over(read: RangeRead<'_>) -> Result<Option<Self>, ReadError> {
        let measures = read.points.app_measures();
        let apps = read.points.question(By::App);
        let Some(apps) = apps.filter(|_| !measures.is_empty()) else {
            return Ok(None);
        };
        let ranked = on_threads(measures.len(), |index| read.ranked(apps, measures[index]));
        let ranked = measures.iter().zip(ranked);
        let ranked = ranked.map(|(&measure, ranked)| Ok::<_, ReadError>((measure, ranked?)));
        Ok(Some(Self {
            by_measure: ranked.collect::<Result<_, _>>()?,
        }))
    }

    /// The App that reads most under `measure`, none where none read anything.
    pub fn leader(&self, measure: usize) -> Option<AppKeyed> {
        board_leader(&self.by_measure[&measure])
    }

    /// The App that reads most under each measure where one read anything.
    pub fn leaders(&self) -> BTreeMap<usize, AppKeyed> {
        let measures = self.by_measure.iter();
        measures
            .filter_map(|(&measure, ranked)| Some((measure, board_leader(ranked)?)))
            .collect()
    }

    fn each(
        measures: Vec<usize>,
        ranked: impl Fn(usize) -> Result<RankedOwners, ReadError>,
    ) -> Result<Self, ReadError> {
        let mut by_measure = BTreeMap::new();
        for measure in measures {
            by_measure.insert(measure, ranked(measure)?);
        }
        Ok(Self { by_measure })
    }
}

/// Whom the graphs of a board draw over the range shown: the Apps its table ranks too, none before
/// a read took them, and those the other graphs ask for themselves.
#[derive(Clone, Copy)]
pub struct BoardLeaders<'a> {
    pub ranks: Option<&'a BoardShown>,
    pub range: &'a PacedRange,
    /// How long each point stands for on the widest graph.
    pub point_seconds: u64,
    pub room: StackRoom,
    pub asked: &'a BoardAsked,
}

/// Those of `graphs` that split what processes read, of `points`, whose owners `by` ranks.
pub(super) fn board_apps(
    graphs: &Graphs,
    points: &Points,
    by: BoardLeaders<'_>,
    visible: Shown<'_>,
    colors: &mut BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    // The table names the App singled out in its color even where no graph splits Apps.
    let singled = colors.singled.iter();
    let singled = singled.filter(|(kind, _)| *kind != KeyKind::Process);
    let mut stacks: Vec<Vec<Layer>> = singled.map(|app| vec![Layer::alone(app)]).collect();
    let followed = std::mem::take(&mut colors.followed);
    colors.followed = board_apps_followed(graphs, points, by, followed);
    let mut orders = BTreeMap::new();
    let mut parts = BTreeMap::new();
    for (graph, split) in graphs.splits() {
        let order = colors.order((graph, split), by.asked);
        if split.by == By::App {
            stacks.push(order.layers.clone());
        } else {
            let held = colors.parts.remove(&graph.id);
            let mut held = held.unwrap_or_else(|| Palette::of(PART_COLORS));
            held.give(std::slice::from_ref(&order.layers));
            parts.insert(graph.id.clone(), held);
        }
        orders.insert(graph.id.clone(), order);
    }
    colors.orders = orders;
    colors.parts = parts;
    colors.apps.give(&stacks);
    board_apps_beside(graphs, points, (visible, by.asked), colors)
}

/// Whom each of `graphs` that the ranks of `by` rank draws over `points`, by its id, going on from
/// whom it drew before, which `followed` holds.
fn board_apps_followed(
    graphs: &Graphs,
    points: &Points,
    by: BoardLeaders<'_>,
    mut followed: BTreeMap<String, (Split, Followed)>,
) -> BTreeMap<String, (Split, Followed)> {
    let Some(ranks) = by.ranks else {
        return BTreeMap::new();
    };
    let cores = core_counts(points);
    let mut ranked = Vec::new();
    for (graph, split) in graphs.splits() {
        // A page just turned to draws what the read for the page before it took.
        if split.question().is_none()
            && let Some(range) = ranks.range.by_measure.get(&split.measure)
            && let Some(units) = split.units.on(cores)
        {
            let last = followed.remove(&graph.id);
            let last = last.filter(|(before, _)| before == split);
            let last = last.map_or_else(Followed::default, |(_, last)| last);
            ranked.push((graph, split, range, units, last));
        }
    }

    let followed = on_threads_each(ranked, |(graph, split, range, units, mut drawn)| {
        let plot = stack::stack_plot((split, Some(units)), points);
        let all = plot.all.map(|all| all.top).or(plot.installed);
        let all = all.filter(|_| by.room.ends_at_all);
        let ranks = FollowedRanks {
            range,
            before: ranks.before.by_measure.get(&split.measure),
            point_seconds: by.point_seconds,
            highest: ranks.highest.get(&split.measure),
            room: by.room,
            height_min: all.map_or_else(|| fitted_height_min(units), |all| measured(units, all)),
        };
        drawn.follow(&ranks, (split, by.range), LAYERS_MAX);
        (graph.id.clone(), (split.clone(), drawn))
    });
    followed.into_iter().collect()
}

/// Those of `graphs` that split what processes read, of `points`, seconds apart from those
/// the graphs drew, with the owners and the colors `colors` last gave them. `asked` holds what the
/// graphs asked for themselves.
pub(super) fn board_apps_beside(
    graphs: &Graphs,
    points: &Points,
    shown: (Shown<'_>, &BoardAsked),
    colors: &BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    board_apps_of(graphs, (points, &AppsQuestions::new()), shown, colors)
}

/// How many points every graph is built of on one thread. A page builds its graphs of the newest
/// second each second, which takes less than the threads would take to start.
const POINTS_ALONE_MAX: usize = 10;

/// As `board_apps_beside`, where the graphs that ask nothing for themselves draw the Apps the
/// questions `apps` took by their measure, and every App of `points` where none did.
pub(super) fn board_apps_of(
    graphs: &Graphs,
    (points, apps): (&Points, &AppsQuestions),
    (visible, asked): (Shown<'_>, &BoardAsked),
    colors: &BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    let splits: Vec<_> = graphs.splits().collect();
    let stack = |index: usize| {
        let split = splits[index];
        let visible = visible.shows(&split.0.id);
        stack::board_stack(split, (points, apps, visible), asked, colors)
    };
    if points.count() <= POINTS_ALONE_MAX {
        return (0..splits.len()).map(stack).collect();
    }
    on_threads(splits.len(), stack).into_iter().collect()
}

/// The Apps of `read` ranked over its range by each reading taken of them, whose plots show the
/// seconds from `first` on, none where the read took no Apps, as before its first reading. The
/// charts and the table share one ranking, which costs more than either of them. A layer of
/// `graphs` draws the mean of `point_seconds` at each point.
pub fn board_ranked(
    read: RangeRead<'_>,
    first: u64,
    (graphs, point_seconds): (&Graphs, u64),
) -> Result<Option<BoardShown>, ReadError> {
    let points = read.points;
    let measures = points.app_measures();
    let apps = points.question(By::App);
    let Some(apps) = apps.filter(|_| !measures.is_empty()) else {
        return Ok(None);
    };
    let whole = files_whole_spans(points, read.shown);
    let before = first.min(whole.start)..whole.start;
    // A range of seconds is ranked again every second, and has too many readings to walk each time.
    let mut layered = BTreeSet::new();
    if points.level() > Level::Second {
        let splits = graphs
            .splits()
            .filter(|(_, split)| split.question().is_none());
        layered.extend(splits.map(|(_, split)| split.measure));
    }
    let layered: Vec<usize> = layered
        .into_iter()
        .filter(|measure| measures.contains(measure))
        .collect();

    let ranked = on_threads(measures.len() + layered.len(), |index| {
        if let Some(measure) = measures.get(index) {
            return Ok::<_, ReadError>(Ranked::Over {
                range: read.ranked(apps, *measure)?,
                before: points.ranked_apps_in(*measure, before.clone())?,
            });
        }
        let shown = points_drawn(before.start..read.shown.end, point_seconds);
        let measure = layered[index - measures.len()];
        let highest = points.stretch_means_in(apps, measure, (shown, point_seconds))?;
        Ok(Ranked::Highest(highest))
    });

    let mut shown = BoardShown::default();
    for (&measure, ranked) in measures.iter().chain(&layered).zip(ranked) {
        match ranked? {
            Ranked::Over { range, before } => {
                shown.range.by_measure.insert(measure, range);
                shown.before.by_measure.insert(measure, before);
            }
            Ranked::Highest(highest) => {
                shown.highest.insert(measure, highest);
            }
        }
    }
    Ok(Some(shown))
}

/// What one thread of `board_ranked` gives of a measure.
enum Ranked {
    /// The Apps ranked over the range, and over the seconds before it that its plots still show,
    /// which are too few to be worth a thread of their own.
    Over {
        range: RankedOwners,
        before: RankedOwners,
    },
    /// The most each App read over one point of the graphs.
    Highest(StretchMeans),
}

/// Those of wall seconds `seconds` that the points of a graph stand for, each of `point_seconds`:
/// all of them where no point lies whole among them. A graph draws none that its edge cuts and none
/// that is still filling, whose first second would else count as much as a whole point.
pub(super) fn points_drawn(seconds: Range<u64>, point_seconds: u64) -> Range<u64> {
    let start = seconds.start.next_multiple_of(point_seconds);
    // Floors to the end of the last whole point.
    let end = seconds.end / point_seconds * point_seconds;
    if start < end { start..end } else { seconds }
}

#[cfg(test)]
#[path = "live_files_board_tests.rs"]
mod tests;
