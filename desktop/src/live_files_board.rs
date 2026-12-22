//! The stacked charts by App of a board and its table of Apps. The charts share one color for each
//! App, so a color means the same App in every chart and in the table. Each chart stands on the
//! whole Mac's own reading, and what no App accounts for draws as a layer of its own.
use std::borrow::Cow;
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::lines::Line;
use recording_files::read::{Evidence, OwnerReading, Points, RankedOwners, ReadingName};

use super::super::super::{GIBIBYTE, LineReach, Observations, Reading, Specification, reading};
use super::super::{files_whole_spans, line_of};
use super::{
    AppKeyed, OwnerObservations, OwnersDrawn, Shown, WholeMacTotal, app_name, measure_index,
    owner_line_name,
};
use crate::charts::board::{BoardPlot, Limit};
use crate::live_board_ids as id;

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

struct BoardChart {
    id: &'static str,
    title: &'static str,
    unit: &'static str,
    /// What one of `unit` is in the measure's own unit per second, or for a gauge in its own unit.
    divisor: f32,
    /// The measure's name in `MEASURES`.
    measure: &'static str,
    total: WholeMacTotal,
    top_min: f32,
    ends_only: bool,
    /// The most Apps the chart draws on layers of their own.
    drawn_max: usize,
    help: &'static str,
}

const CHARTS: [BoardChart; 4] = [
    BoardChart {
        id: id::CPU,
        title: "Processor",
        unit: "cores",
        // Nanoseconds of CPU time per second, of which 1e9 keep one core busy.
        divisor: 1e9,
        measure: "cpu_ns",
        total: WholeMacTotal {
            name: WHOLE_MAC,
            resource: None,
            key: "cpu_percent_one_core",
            divisor: 100.0,
        },
        top_min: 1.0,
        ends_only: false,
        drawn_max: 5,
        help: "How many cores' worth of CPU time each App's processes used.",
    },
    BoardChart {
        id: id::MEMORY,
        title: "Memory",
        unit: "GB",
        divisor: GIBIBYTE,
        measure: "footprint_bytes",
        total: WholeMacTotal {
            name: WHOLE_MAC,
            resource: None,
            key: "memory_used_bytes",
            divisor: GIBIBYTE,
        },
        top_min: 1.0,
        ends_only: true,
        drawn_max: 3,
        help: "The memory macOS charges each App for, as Activity Monitor shows it.",
    },
    BoardChart {
        id: id::DISK,
        title: "Disk",
        unit: "MB/s",
        divisor: 1e6,
        measure: "disk_bytes",
        total: WholeMacTotal {
            name: WHOLE_MAC,
            resource: Some("storage"),
            key: "read_write_bps",
            divisor: 1e6,
        },
        top_min: 10.0,
        ends_only: true,
        drawn_max: 2,
        help: "The bytes each App's processes read from and wrote to disk.",
    },
    BoardChart {
        id: id::POWER,
        title: "Power",
        unit: "W",
        // Nanojoules per second.
        divisor: 1e9,
        measure: "energy_nj",
        total: WholeMacTotal {
            name: WHOLE_MAC,
            resource: None,
            key: "power_watts",
            divisor: 1.0,
        },
        top_min: 10.0,
        ends_only: true,
        drawn_max: 2,
        help: "The power each App's processes drew. No app is what the display, the memory and \
            the rest of the Mac drew.",
    },
];

/// The whole-Mac lines the board's charts by App stand on.
pub(super) fn board_total_lines(shown: Shown<'_>) -> impl Iterator<Item = Line> {
    let charts = CHARTS.iter().filter(move |chart| shown.shows(chart.id));
    charts.map(|chart| {
        let total = &chart.total;
        let Some(line) = line_of(total.resource, total.key, None) else {
            unreachable!("the files hold no {} line", total.key);
        };
        line
    })
}

/// The measures the board ranks its Apps under, whichever charts are in view, since its table
/// shows them all.
pub(super) fn board_app_measures() -> Vec<usize> {
    CHARTS.iter().map(BoardChart::measure_index).collect()
}

/// The measure the Apps of the chart `id` rank under, none for a chart not by App.
pub fn board_measure(id: &str) -> Option<usize> {
    let chart = CHARTS.iter().find(|chart| chart.id == id)?;
    Some(chart.measure_index())
}

/// The App of `ranked` that read most, none where none read anything.
pub fn board_leader(ranked: &RankedOwners) -> Option<AppKeyed> {
    let apps = ranked.ranked().iter();
    let app = apps
        .filter(|owner| owner.kind != KeyKind::Ungrouped)
        .max_by_key(|owner| ranked.reading(owner).sum)?;
    (ranked.reading(app).sum > 0).then(|| (app.kind, app.key.clone()))
}

/// The colors a board's Apps hold and the order each chart last drew its Apps in.
#[derive(Clone, Default)]
pub(super) struct BoardColors {
    apps: Vec<AppKeyed>,
    orders: [Vec<AppKeyed>; CHARTS.len()],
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
    by_chart: Vec<RankedOwners>,
}

impl BoardRanks {
    fn over(points: &Points, seconds: &Range<u64>) -> Result<Self, ReadError> {
        let spans = files_whole_spans(points, seconds);
        Self::each(|measure| points.ranked_apps_in(measure, spans.clone()))
    }

    fn at(points: &Points, name: ReadingName) -> Result<Self, ReadError> {
        Self::each(|measure| points.ranked_apps_of(measure, name))
    }

    /// The App that reads most under the measure of the chart `id`, none where none read anything.
    pub fn leader(&self, id: &str) -> Option<AppKeyed> {
        let index = CHARTS.iter().position(|chart| chart.id == id)?;
        board_leader(&self.by_chart[index])
    }

    fn each(ranked: impl Fn(usize) -> Result<RankedOwners, ReadError>) -> Result<Self, ReadError> {
        let by_chart = CHARTS
            .iter()
            .map(|chart| ranked(chart.measure_index()))
            .collect::<Result<_, _>>()?;
        Ok(Self { by_chart })
    }
}

/// The board's charts by App of `points`, whose Apps rank as `ranks` over the range shown.
pub(super) fn board_apps(
    points: &Points,
    ranks: Option<&BoardRanks>,
    visible: Shown<'_>,
    colors: &mut BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    let mut wanted: Vec<AppKeyed> = Vec::with_capacity(COLORS.len());
    for (index, chart) in CHARTS.iter().enumerate() {
        let mut leaders = ranks.map_or_else(Vec::new, |ranks| {
            leaders(
                &ranks.by_chart[index],
                &colors.orders[index],
                chart.drawn_max,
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
        colors.orders[index] = leaders;
    }
    colors.assign(&wanted);
    board_apps_beside(points, visible, colors)
}

/// The board's charts by App of `points`, seconds apart from those the charts drew, with the Apps
/// and the colors `colors` last gave the charts.
pub(super) fn board_apps_beside(
    points: &Points,
    visible: Shown<'_>,
    colors: &BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    CHARTS
        .iter()
        .zip(&colors.orders)
        .map(|(chart, apps)| board_apps_chart(chart, apps, points, visible, colors))
        .collect()
}

/// The Apps of `points` ranked over wall seconds `shown`, none where the read took no Apps, as
/// before its first reading. The charts and the table share one ranking, which costs more than
/// either of them.
pub fn board_ranked(points: &Points, shown: &Range<u64>) -> Result<Option<BoardRanks>, ReadError> {
    let measures = points.app_measures();
    if !board_app_measures()
        .iter()
        .all(|measure| measures.contains(measure))
    {
        return Ok(None);
    }
    BoardRanks::over(points, shown).map(Some)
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
    chart: &'static BoardChart,
    apps: &[AppKeyed],
    points: &Points,
    visible: Shown<'_>,
    colors: &BoardColors,
) -> Result<OwnersDrawn, ReadError> {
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
            name: Cow::Owned(name),
            channel: Some(index),
            ..reading(chart.measure, "", color, chart.divisor)
        });
    }
    lines.push(reading(
        chart.measure,
        OTHER_APPS,
        OTHER_APPS_COLOR,
        chart.divisor,
    ));
    lines.push(reading(NO_APP_KEY, NO_APP, NO_APP_COLOR, 1.0));
    lines.push(Reading {
        resource: chart.total.resource,
        stack: Some(false),
        ..reading(
            chart.total.key,
            chart.total.name,
            WHOLE_MAC_COLOR,
            chart.total.divisor,
        )
    });

    let measure = chart.measure_index();
    let series = if visible.shows(chart.id) && points.app_measures().contains(&measure) {
        vec![(measure, points.app_points(measure, apps)?)]
    } else {
        Vec::new()
    };
    Ok(OwnersDrawn {
        specification: Specification {
            stack: true,
            fill: 1.0,
            help: chart.help,
            board: Some(chart.plot(points)),
            ..super::super::super::specification(chart.id, chart.title, chart.unit, lines)
        },
        keys: apps.to_vec(),
        points: series,
        help: chart.help.to_owned(),
        owner: None,
    })
}

impl BoardChart {
    fn measure_index(&self) -> usize {
        measure_index(self.measure)
    }

    /// The Mac that recorded `points` sets where its processor and memory charts end.
    fn plot(&self, points: &Points) -> BoardPlot {
        let limits = match self.id {
            id::CPU => {
                let newest = points.count().checked_sub(1);
                let cores = newest.and_then(|newest| super::super::cpu_count(points, newest));
                cores.map_or_else(Vec::new, core_limits)
            }
            id::MEMORY => {
                let installed = points.facts().and_then(|facts| facts.memory_bytes);
                installed.map_or_else(Vec::new, memory_limits)
            }
            _ => Vec::new(),
        };
        BoardPlot {
            all: limits.last().map(|limit| limit.top),
            limits,
            top_min: self.top_min,
            mirrored: false,
            ends_only: self.ends_only,
        }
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
            Some(name) => table_apps(&BoardRanks::at(points, name)?, colors),
            None => Vec::new(),
        };
        Ok(Self {
            second: Some(second),
            apps,
        })
    }
}

fn table_apps(ranks: &BoardRanks, colors: &BoardColors) -> Vec<BoardApp> {
    let mut apps = std::collections::BTreeMap::<AppKeyed, BoardApp>::new();
    for (chart, ranked) in CHARTS.iter().zip(&ranks.by_chart) {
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
            match chart.id {
                id::CPU => app.cores = reading.value.map(|value| value / 1e9),
                id::MEMORY => {
                    app.memory_bytes = seconds.and_then(|seconds| mean(&reading, seconds));
                    app.processes = seconds.and_then(|seconds| processes(&reading, seconds));
                }
                id::DISK => app.disk_bytes = reading.value,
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
