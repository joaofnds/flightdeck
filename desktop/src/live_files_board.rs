//! The stacked charts by App of a board and its table of Apps. The charts share one color for each
//! App, so a color means the same App in every chart and in the table. Each chart stands on the
//! whole Mac's own reading, and what no App accounts for draws as a layer of its own.
use std::collections::BTreeMap;
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::lines::Line;
use recording_files::read::{Evidence, OwnerReading, Points, RankedOwners, ReadingName};
use recording_files::summary::MEASURES;

use super::super::super::{GIBIBYTE, LineReach, Observations, Reading, Specification, reading};
use super::super::board_charts::{graph_specification, mac_line, plot};
use super::super::files_whole_spans;
use super::{
    AppKeyed, OwnerObservations, OwnersDrawn, Shown, app_name, measure_index, owner_line_name,
};
use crate::charts::board::{BoardPlot, Limit};
use crate::live_graphs::{Dashboard, Graph, Split};

/// The page that draws every module of the Mac on one board.
pub const EVERYTHING_ROUTE: &str = "everything";

pub(crate) const OTHER_APPS: &str = "Other apps";
pub(crate) const NO_APP: &str = "No app";
pub(crate) const WHOLE_MAC: &str = "Whole Mac";
/// The key of the layer the whole Mac's reading leaves once every App is taken from it.
const NO_APP_KEY: &str = "no_app";
const OTHER_APPS_COLOR: &str = "#6d7380";
const NO_APP_COLOR: &str = "#454a55";
const WHOLE_MAC_COLOR: &str = "#e9edf3";
/// The colors the Apps of a board share, the first for the App that leads its first chart.
const COLORS: [&str; 10] = [
    "#5b9bff", "#ffb552", "#4fd0e0", "#e79be8", "#a9cc62", "#ff8b61", "#b58cff", "#e6d56a",
    "#79dcae", "#c9a27a",
];
/// The least share of a chart an App draws a layer for. A thinner one could not be seen.
const SHARE_MIN: f64 = 0.008;
/// How far past an App's reading another has to be to take its place, so two Apps that spend
/// alike don't trade places every second.
const LEAD_MIN: f64 = 1.25;

/// The measures the table of Apps lists, in the order of its columns.
const TABLE_MEASURES: [&str; 4] = ["cpu_ns", "footprint_bytes", "disk_bytes", "energy_nj"];

/// The whole-Mac lines the graphs by App of `dashboard` stand on.
pub(super) fn board_total_lines(
    dashboard: &Dashboard,
    shown: Shown<'_>,
) -> impl Iterator<Item = Line> {
    let splits = dashboard.splits();
    let drawn = splits.filter(move |(graph, _)| shown.shows(&graph.id));
    drawn.map(|(_, split)| split.whole.line)
}

/// The measures the board ranks its Apps under, whichever graphs are in view, since its table
/// shows them all.
pub(super) fn board_app_measures(dashboard: &Dashboard) -> Vec<usize> {
    let mut measures: Vec<usize> = TABLE_MEASURES.map(measure_index).into();
    for (_, split) in dashboard.splits() {
        if !measures.contains(&split.measure) {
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

/// The colors a board's Apps hold and the order each graph last drew its Apps in, by its id.
#[derive(Clone, Default)]
pub(super) struct BoardColors {
    apps: Vec<AppKeyed>,
    orders: BTreeMap<String, Vec<AppKeyed>>,
}

impl BoardColors {
    fn color(&self, app: (KeyKind, &[u8])) -> Option<&'static str> {
        let holds = |owner: &AppKeyed| (owner.0, owner.1.as_slice()) == app;
        let slot = self.apps.iter().position(holds)?;
        Some(COLORS[slot])
    }

    /// Gives each of `wanted` a color, keeping those that hold one. An App without a chart to
    /// draw on keeps its color until another App needs it.
    fn assign(&mut self, wanted: &[AppKeyed]) {
        assert!(wanted.len() <= COLORS.len());
        for app in wanted {
            if self.apps.contains(app) {
                continue;
            }
            if self.apps.len() < COLORS.len() {
                self.apps.push(app.clone());
                continue;
            }
            let Some(free) = self.apps.iter().position(|owner| !wanted.contains(owner)) else {
                unreachable!("the Apps wanted are no more than the colors");
            };
            self.apps[free] = app.clone();
        }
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

/// The graphs by App of `dashboard`, of `points`, whose Apps rank as `ranks` over the range shown.
pub(super) fn board_apps(
    dashboard: &Dashboard,
    points: &Points,
    ranks: Option<&BoardRanks>,
    visible: Shown<'_>,
    colors: &mut BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    let mut wanted: Vec<AppKeyed> = Vec::with_capacity(COLORS.len());
    let mut orders = BTreeMap::new();
    for (graph, split) in dashboard.splits() {
        let before = colors.orders.get(&graph.id);
        let mut leaders = ranks.map_or_else(Vec::new, |ranks| {
            leaders(
                &ranks.by_measure[&split.measure],
                before.map_or(&[], Vec::as_slice),
                split.apart,
            )
        });
        // An App past the last color draws among the others, since two Apps of one color would
        // look like one.
        leaders.retain(|app| {
            if wanted.contains(app) {
                return true;
            }
            let room = wanted.len() < COLORS.len();
            if room {
                wanted.push(app.clone());
            }
            room
        });
        orders.insert(graph.id.clone(), leaders);
    }
    colors.orders = orders;
    colors.assign(&wanted);
    board_apps_beside(dashboard, points, visible, colors)
}

/// The graphs by App of `dashboard`, of `points`, seconds apart from those the graphs drew, with
/// the Apps and the colors `colors` last gave them.
pub(super) fn board_apps_beside(
    dashboard: &Dashboard,
    points: &Points,
    visible: Shown<'_>,
    colors: &BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    dashboard
        .splits()
        .map(|split| board_apps_chart(split, points, visible, colors))
        .collect()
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

/// The at most `count` Apps that draw layers of their own, the biggest first. An App of `before`,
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

fn board_apps_chart(
    (graph, split): (&Graph, &Split),
    points: &Points,
    visible: Shown<'_>,
    colors: &BoardColors,
) -> Result<OwnersDrawn, ReadError> {
    let apps = colors.orders.get(&graph.id).map_or(&[][..], Vec::as_slice);
    let measure = MEASURES[split.measure].name;
    let divisor = split.units.divisor;
    let mut names = vec![
        OTHER_APPS.to_owned(),
        NO_APP.to_owned(),
        WHOLE_MAC.to_owned(),
    ];
    let mut lines = Vec::with_capacity(apps.len() + names.len());
    for (index, (kind, key)) in apps.iter().enumerate() {
        let name = owner_line_name(app_name(*kind, key), names.len(), |name| {
            names.iter().any(|taken| taken == name)
        });
        let Some(color) = colors.color((*kind, key)) else {
            unreachable!("every App drawn holds a color");
        };
        names.push(name.clone());
        lines.push(Reading {
            channel: Some(index),
            ..reading(measure, name, color, divisor)
        });
    }
    lines.push(reading(measure, OTHER_APPS, OTHER_APPS_COLOR, divisor));
    lines.push(reading(NO_APP_KEY, NO_APP, NO_APP_COLOR, 1.0));
    lines.push(Reading {
        stack: Some(false),
        ..mac_line(&split.whole, WHOLE_MAC, WHOLE_MAC_COLOR)
    });

    let read = visible.shows(&graph.id) && points.app_measures().contains(&split.measure);
    let series = if read {
        vec![(split.measure, points.app_points(split.measure, apps)?)]
    } else {
        Vec::new()
    };
    let specification = Specification {
        unit: split.units.format.unit(),
        stack: true,
        fill: 1.0,
        board: Some(split_plot((graph, split), points)),
        ..graph_specification(graph, lines)
    };
    Ok(OwnersDrawn {
        keys: apps.to_vec(),
        points: series,
        help: specification.help.clone().into_owned(),
        specification,
        owner: None,
    })
}

/// The Mac that recorded `points` sets where a graph of all its processor work or its memory
/// ends.
fn split_plot((graph, split): (&Graph, &Split), points: &Points) -> BoardPlot {
    let limits = match split.whole.line {
        Line::CpuBusySum => {
            let newest = points.count().checked_sub(1);
            let cores = newest.and_then(|newest| super::super::cpu_count(points, newest));
            cores.map_or_else(Vec::new, core_limits)
        }
        Line::MemoryUsed => {
            let installed = points.facts().and_then(|facts| facts.memory_bytes);
            installed.map_or_else(Vec::new, memory_limits)
        }
        _ => return plot(split.units, graph),
    };
    BoardPlot {
        all: limits.last().map(|limit| limit.top),
        limits,
        ..plot(split.units, graph)
    }
}

/// Where a processor chart may end: a few cores, or every one of the Mac's.
fn core_limits(cores: u64) -> Vec<Limit> {
    let Some(all) = cores.to_f32().filter(|cores| *cores > 0.0) else {
        return Vec::new();
    };
    let parts = [3_u8, 4, 2]
        .into_iter()
        .find(|parts| cores.is_multiple_of(u64::from(*parts)))
        .unwrap_or(1);
    let mut limits: Vec<Limit> = [(3.0, 1.0), (6.0, 2.0), (12.0, 4.0), (24.0, 8.0)]
        .into_iter()
        .map(|(top, step)| Limit::of(top, step))
        .filter(|limit| limit.top < all)
        .collect();
    limits.push(Limit::of(all, all / f32::from(parts)));
    limits
}

fn memory_limits(installed_bytes: u64) -> Vec<Limit> {
    let Some(installed) = installed_bytes.to_f32().filter(|bytes| *bytes > 0.0) else {
        return Vec::new();
    };
    let top = installed / GIBIBYTE;
    vec![Limit::of(top, top / 2.0)]
}

/// The points of a stack that stands on the whole Mac's own reading.
pub(super) struct StackObservations<'drawn> {
    owners: OwnerObservations<'drawn>,
    points: Vec<StackPoint>,
}

/// The sum of the Apps at one point and the whole Mac's reading, in the chart's unit.
#[derive(Clone, Copy)]
struct StackPoint {
    owners: Option<f32>,
    total: Option<f32>,
}

impl StackPoint {
    /// The two come from different counters read a moment apart, so the Apps can pass the Mac.
    fn whole(self) -> Option<f32> {
        Some(self.total?.max(self.owners?))
    }

    fn no_app(self) -> Option<f32> {
        Some((self.total? - self.owners?).max(0.0))
    }
}

impl<'drawn> StackObservations<'drawn> {
    pub(super) fn of(owners: OwnerObservations<'drawn>, lines: &[Reading]) -> Result<Self, String> {
        let Some((total, layers)) = lines.split_last() else {
            unreachable!("a stack draws the whole Mac's line");
        };
        let mut points = Vec::with_capacity(owners.count());
        for index in 0..owners.count() {
            let mut sum = owners.holds(index).then_some(0.0);
            for layer in layers.iter().filter(|layer| layer.key != NO_APP_KEY) {
                let value = owners.value(layer, index)?.0.unwrap_or(0.0) / layer.divisor;
                sum = sum.map(|sum| sum + value);
            }
            let total = owners
                .value(total, index)?
                .0
                .map(|value| value / total.divisor);
            points.push(StackPoint { owners: sum, total });
        }
        Ok(Self { owners, points })
    }

    pub(super) fn owners(&self) -> &OwnerObservations<'drawn> {
        &self.owners
    }
}

impl Observations for StackObservations<'_> {
    fn count(&self) -> usize {
        self.owners.count()
    }

    fn wall_ns(&self, index: usize) -> Result<u64, String> {
        self.owners.wall_ns(index)
    }

    fn value(&self, reading: &Reading, index: usize) -> Result<(Option<f32>, Evidence), String> {
        let point = self.points[index];
        if reading.key == NO_APP_KEY {
            return Ok((point.no_app(), Evidence::default()));
        }

        let (value, evidence) = self.owners.value(reading, index)?;
        if reading.stack == Some(false) {
            let whole = point.whole().or(point.total);
            return Ok((whole.map(|whole| whole * reading.divisor), evidence));
        }
        // An App that was not running used nothing, which the second's own reading shows.
        Ok((value.or_else(|| point.owners.map(|_| 0.0)), evidence))
    }

    fn reach(&self, reading: &Reading, index: usize) -> Result<Option<LineReach>, String> {
        if reading.stack == Some(false) {
            self.owners.drawn.reach(reading, index)
        } else {
            Ok(None)
        }
    }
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
