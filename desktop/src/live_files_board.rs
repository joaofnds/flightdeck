//! The Apps of a board, in its stacked graphs and its table. The graphs share one color for each
//! App, so a color means the same App in every graph and in the table.
use std::collections::BTreeMap;
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::lines::Line;
use recording_files::read::{By, OwnerReading, Points, RankedOwners, ReadingName};

use super::super::files_whole_spans;
use super::{AppKeyed, OwnersDrawn, Shown, app_name, measure_index};
use crate::live_graphs::{Dashboard, Graph, Split};

#[path = "live_files_board_asked.rs"]
mod asked;
#[path = "live_files_board_stack.rs"]
mod stack;

pub use asked::{BoardAsked, board_rankings};
pub(super) use stack::StackObservations;

/// The page that draws every module of the Mac on one board.
pub const EVERYTHING_ROUTE: &str = "everything";

/// The colors the Apps of a board share, the first for the App that leads its first chart.
const COLORS: [&str; 10] = [
    "#5b9bff", "#ffb552", "#4fd0e0", "#e79be8", "#a9cc62", "#ff8b61", "#b58cff", "#e6d56a",
    "#79dcae", "#c9a27a",
];
/// The colors of a graph's programs or processes, paler than the Apps' own, since a full color on
/// a board names an App.
const PART_COLORS: [&str; 8] = [
    "#adcdff", "#ffdaa8", "#a7e8f0", "#f3cdf4", "#d4e6b0", "#ffc5b0", "#dac6ff", "#f2eab4",
];
/// The least share of a chart an App draws a layer for. A thinner one could not be seen.
const SHARE_MIN: f64 = 0.008;
/// How far past an App's reading another has to be to take its place, so two Apps that spend
/// alike don't trade places every second.
const LEAD_MIN: f64 = 1.25;

/// The measures the table of Apps lists, in the order of its columns.
const TABLE_MEASURES: [&str; 4] = ["cpu_ns", "footprint_bytes", "disk_bytes", "energy_nj"];

/// The whole-Mac lines the graphs of `dashboard` that split what the Mac read end at.
pub(super) fn board_total_lines(
    dashboard: &Dashboard,
    shown: Shown<'_>,
) -> impl Iterator<Item = Line> {
    let splits = dashboard.splits();
    let drawn = splits.filter(move |(graph, _)| shown.shows(&graph.id));
    drawn.filter_map(|(_, split)| Some(split.whole.as_ref()?.line))
}

/// The measures the board ranks its Apps under, whichever graphs are in view, since its table
/// shows them all.
pub(super) fn board_app_measures(dashboard: &Dashboard) -> Vec<usize> {
    let mut measures: Vec<usize> = TABLE_MEASURES.map(measure_index).into();
    for (_, split) in dashboard.splits() {
        if split.question().is_none() && !measures.contains(&split.measure) {
            measures.push(split.measure);
        }
    }
    measures
}

/// The App of `ranked` that read most, none where none read anything.
pub fn board_leader(ranked: &RankedOwners) -> Option<AppKeyed> {
    let apps = ranked.ranked().iter();
    let app = apps
        .filter(|owner| owner.kind != KeyKind::Ungrouped)
        .max_by_key(|owner| ranked.reading(owner).sum)?;
    (ranked.reading(app).sum > 0).then(|| (app.kind, app.key.clone()))
}

/// The colors a board's Apps hold, those the programs or processes of each graph hold, and the
/// order each graph last drew its owners in, both by the graph's id.
#[derive(Clone, Default)]
pub(super) struct BoardColors {
    apps: Vec<AppKeyed>,
    parts: BTreeMap<String, Vec<AppKeyed>>,
    orders: BTreeMap<String, Vec<AppKeyed>>,
}

impl BoardColors {
    fn color(&self, app: (KeyKind, &[u8])) -> Option<&'static str> {
        color_held(&self.apps, &COLORS, app)
    }

    /// The color of `owner` in a graph, one of the board's own where the graph splits Apps.
    fn color_in(
        &self,
        (graph, split): (&Graph, &Split),
        owner: (KeyKind, &[u8]),
    ) -> Option<&'static str> {
        if split.by == By::App {
            return self.color(owner);
        }
        color_held(self.parts.get(&graph.id)?, &PART_COLORS, owner)
    }
}

fn color_held(
    owners: &[AppKeyed],
    colors: &[&'static str],
    owner: (KeyKind, &[u8]),
) -> Option<&'static str> {
    let holds = |held: &AppKeyed| (held.0, held.1.as_slice()) == owner;
    let slot = owners.iter().position(holds)?;
    Some(colors[slot])
}

/// Gives each of `wanted` a place among the `count` colors `owners` hold, keeping those that have
/// one. An owner no chart draws keeps its color until another needs it.
fn colors_assign(owners: &mut Vec<AppKeyed>, wanted: &[AppKeyed], count: usize) {
    assert!(wanted.len() <= count);
    for owner in wanted {
        if owners.contains(owner) {
            continue;
        }
        if owners.len() < count {
            owners.push(owner.clone());
            continue;
        }
        let Some(free) = owners.iter().position(|held| !wanted.contains(held)) else {
            unreachable!("the owners wanted are no more than the colors");
        };
        owners[free] = owner.clone();
    }
}

/// The Apps of a board ranked under each of its measures, over one stretch of seconds.
pub struct BoardRanks {
    by_measure: BTreeMap<usize, RankedOwners>,
}

impl BoardRanks {
    /// The App that reads most under `measure`, none where none read anything.
    pub fn leader(&self, measure: usize) -> Option<AppKeyed> {
        board_leader(&self.by_measure[&measure])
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

/// Who leads the graphs of a board over the range shown: the Apps its table ranks too, none before
/// a read took them, and those the other graphs ask for themselves.
#[derive(Clone, Copy)]
pub struct BoardLeaders<'a> {
    pub ranks: Option<&'a BoardRanks>,
    pub asked: &'a BoardAsked,
}

/// The graphs of `dashboard` that split what processes read, of `points`, whose biggest are
/// `leaders`.
pub(super) fn board_apps(
    dashboard: &Dashboard,
    points: &Points,
    by: BoardLeaders<'_>,
    visible: Shown<'_>,
    colors: &mut BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    let mut wanted: Vec<AppKeyed> = Vec::with_capacity(COLORS.len());
    let mut orders = BTreeMap::new();
    let mut parts = BTreeMap::new();
    for (graph, split) in dashboard.splits() {
        let before = colors.orders.get(&graph.id);
        let before = before.map_or(&[][..], Vec::as_slice);
        let mut order = by.order((graph, split), before);
        if split.by == By::App {
            order.retain(|app| board_apps_room(&mut wanted, app));
        } else {
            let mut held = colors.parts.remove(&graph.id).unwrap_or_default();
            colors_assign(&mut held, &order, PART_COLORS.len());
            parts.insert(graph.id.clone(), held);
        }
        orders.insert(graph.id.clone(), order);
    }
    colors.orders = orders;
    colors.parts = parts;
    colors_assign(&mut colors.apps, &wanted, COLORS.len());
    board_apps_beside(dashboard, points, (visible, by.asked), colors)
}

/// Whether `app` may draw a layer of its own beside the Apps `wanted` hold, which then holds it.
/// One past the last color draws among the others, since two Apps of one color would look like one.
fn board_apps_room(wanted: &mut Vec<AppKeyed>, app: &AppKeyed) -> bool {
    if wanted.contains(app) {
        return true;
    }
    let room = wanted.len() < COLORS.len();
    if room {
        wanted.push(app.clone());
    }
    room
}

impl BoardLeaders<'_> {
    /// Those a graph draws apart, the biggest first, which drew those of `before` last.
    fn order(&self, (graph, split): (&Graph, &Split), before: &[AppKeyed]) -> Vec<AppKeyed> {
        if split.question().is_some() {
            let asked = self.asked.of((graph, split));
            return asked.map_or_else(Vec::new, |(leaders, _)| leaders.to_vec());
        }
        self.ranks.map_or_else(Vec::new, |ranks| {
            leaders(&ranks.by_measure[&split.measure], before, split.apart)
        })
    }
}

/// The graphs of `dashboard` that split what processes read, of `points`, seconds apart from those
/// the graphs drew, with the owners and the colors `colors` last gave them. `asked` holds what the
/// graphs asked for themselves.
pub(super) fn board_apps_beside(
    dashboard: &Dashboard,
    points: &Points,
    (visible, asked): (Shown<'_>, &BoardAsked),
    colors: &BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    let charts = dashboard.splits().map(|split| {
        let visible = visible.shows(&split.0.id);
        stack::board_stack(split, (points, visible), asked, colors)
    });
    charts.collect()
}

/// The Apps of `points` ranked over wall seconds `shown`, none where the read took no Apps, as
/// before its first reading. The charts and the table share one ranking, which costs more than
/// either of them.
pub fn board_ranked(
    dashboard: &Dashboard,
    points: &Points,
    shown: &Range<u64>,
) -> Result<Option<BoardRanks>, ReadError> {
    let measures = board_app_measures(dashboard);
    let read = points.app_measures();
    if !measures.iter().all(|measure| read.contains(measure)) {
        return Ok(None);
    }
    let spans = files_whole_spans(points, shown);
    let ranked = |measure| points.ranked_apps_in(measure, spans.clone());
    BoardRanks::each(measures, ranked).map(Some)
}

/// The at most `count` owners that draw layers of their own, the biggest first. One of `before`,
/// the last order, keeps its place until another passes it by `LEAD_MIN`.
fn leaders(ranked: &RankedOwners, before: &[AppKeyed], count: usize) -> Vec<AppKeyed> {
    let mut all = 0.0;
    let mut apps: Vec<(AppKeyed, f64)> = Vec::new();
    for owner in ranked.ranked() {
        let Some(sum) = ranked.reading(owner).sum.to_f64() else {
            unreachable!("every sum fits in a float");
        };
        all += sum;
        if owner.kind != KeyKind::Ungrouped {
            apps.push(((owner.kind, owner.key.clone()), sum));
        }
    }
    apps.retain(|(_, sum)| *sum > all * SHARE_MIN);

    let boosted = |(app, sum): &(AppKeyed, f64)| {
        if before.contains(app) {
            sum * LEAD_MIN
        } else {
            *sum
        }
    };
    apps.sort_by(|left, right| boosted(right).total_cmp(&boosted(left)));
    apps.truncate(count);
    // A stable sort keeps the newcomers in the order of their readings, after those that stay.
    apps.sort_by_key(|(app, _)| {
        before
            .iter()
            .position(|kept| kept == app)
            .unwrap_or(before.len())
    });
    for index in 1..apps.len() {
        let passed = (0..index)
            .rev()
            .take_while(|&below| apps[index].1 > apps[below].1 * LEAD_MIN)
            .last();
        if let Some(place) = passed {
            let app = apps.remove(index);
            apps.insert(place, app);
        }
    }
    apps.into_iter().map(|(app, _)| app).collect()
}

/// The Apps of a board's table: their means over the range shown, or their readings at the
/// second the page shows.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardTable {
    /// The second the readings are of, none for means over the range.
    pub second: Option<u64>,
    pub apps: Vec<BoardApp>,
}

/// One App of a board's table, each reading none where the recording holds none of it.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardApp {
    pub key: AppKeyed,
    pub name: String,
    /// The color the App has in the board's charts, none where no chart draws it apart.
    pub color: Option<&'static str>,
    pub cores: Option<f64>,
    pub memory_bytes: Option<f64>,
    pub disk_bytes: Option<f64>,
    pub watts: Option<f64>,
    pub processes: Option<f64>,
}

impl BoardTable {
    /// The Apps' means over the seconds `ranks` ranks them over.
    pub(super) fn over(ranks: &BoardRanks, colors: &BoardColors) -> Self {
        Self {
            second: None,
            apps: table_apps(ranks, colors),
        }
    }

    /// The Apps' readings at the reading `name`, or no App at `second` where the recording holds
    /// no reading of it.
    pub(super) fn at(
        points: &Points,
        (second, name): (u64, Option<ReadingName>),
        colors: &BoardColors,
    ) -> Result<Self, ReadError> {
        let apps = match name {
            Some(name) => {
                let measures = TABLE_MEASURES.map(measure_index).into();
                let ranked = |measure| points.ranked_apps_of(measure, name);
                table_apps(&BoardRanks::each(measures, ranked)?, colors)
            }
            None => Vec::new(),
        };
        Ok(Self {
            second: Some(second),
            apps,
        })
    }
}

fn table_apps(ranks: &BoardRanks, colors: &BoardColors) -> Vec<BoardApp> {
    let mut apps = BTreeMap::<AppKeyed, BoardApp>::new();
    for measure in TABLE_MEASURES {
        let ranked = &ranks.by_measure[&measure_index(measure)];
        let seconds = ranked.seconds().to_f64().filter(|seconds| *seconds > 0.0);
        let owners = ranked.ranked().iter();
        for owner in owners.filter(|owner| owner.kind != KeyKind::Ungrouped) {
            let key = (owner.kind, owner.key.clone());
            let app = apps.entry(key.clone()).or_insert_with(|| BoardApp {
                name: app_name(owner.kind, &owner.key),
                color: colors.color((owner.kind, &owner.key)),
                key,
                cores: None,
                memory_bytes: None,
                disk_bytes: None,
                watts: None,
                processes: None,
            });
            let reading = ranked.reading(owner);
            match measure {
                "cpu_ns" => app.cores = reading.value.map(|value| value / 1e9),
                "footprint_bytes" => {
                    app.memory_bytes = seconds.and_then(|seconds| mean(&reading, seconds));
                    app.processes = seconds.and_then(|seconds| processes(&reading, seconds));
                }
                "disk_bytes" => app.disk_bytes = reading.value,
                _ => app.watts = reading.value.map(|value| value / 1e9),
            }
        }
    }
    apps.into_values().collect()
}

fn mean(reading: &OwnerReading, seconds: f64) -> Option<f64> {
    reading.value?;
    Some(reading.sum.to_f64()? / seconds)
}

/// Each second counts every process of the App once, whether its memory could be read or not.
fn processes(reading: &OwnerReading, seconds: f64) -> Option<f64> {
    let counted = reading.known?.checked_add(reading.unknown)?;
    Some(counted.to_f64()? / seconds)
}

#[cfg(test)]
#[path = "live_files_board_tests.rs"]
mod tests;
