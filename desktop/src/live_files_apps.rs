//! The charts by App of the pages the files draw: each App that led the chart's range on a line of
//! its own, and the others together as Other, from the Apps the read of the page's lines took.
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::lines::Line;
use recording_files::machine::Kind;
use recording_files::read::{
    Evidence, OwnerLine, OwnerPoints, Points, Question, RankedOwners, ReadingName,
};
use recording_files::summary::{MEASURES, measure};

use super::super::{
    APP_COLORS, APP_STATISTICS_HELP, Coordinates, Domain, GIBIBYTE, LineReach, Observations, Panel,
    Reading, Specification, empty_panel, panels_panel, reading,
};
use super::{FilesPoints, PageOf, Shown, files_whole_spans, line_of};
use crate::live_app_charts::{RESIDENT_PANEL_ID, RESIDENT_TITLE};
use crate::live_graphs::Graphs;

#[path = "live_files_board.rs"]
mod board;
#[path = "live_files_groups.rs"]
mod groups;
#[path = "live_files_peaks.rs"]
mod peaks;

pub use board::{
    BoardApp, BoardAsked, BoardLeaders, BoardRanks, BoardTable, EVERYTHING_ROUTE, Opened,
    TABLE_MEASURES, TableListed, board_leader, board_ranked, board_rankings,
};
use board::{TableRead, table_ranks_at};
pub use groups::{ChosenGroups, page_app_groups, page_group_measures};

/// The most Apps a chart by App draws on lines of their own. The others draw together as Other.
const DRAWN_MAX: usize = 8;
const _: () = assert!(APP_COLORS.len() == DRAWN_MAX + 1);

/// An App as the files key it.
pub type AppKeyed = (KeyKind, Vec<u8>);

/// The chart by App of a page.
struct AppChart {
    route: &'static str,
    id: &'static str,
    title: &'static str,
    /// The title the Overview gives the chart, as the prototype names it.
    overview_title: &'static str,
    unit: &'static str,
    /// What one of `unit` is in the measure's own unit per second, or for a gauge in its own unit.
    divisor: f32,
    /// The measure's name in `MEASURES`.
    measure: &'static str,
    help: &'static str,
    /// The whole Mac's total the chart draws dashed beside the Apps, none where it draws none.
    total: Option<WholeMacTotal>,
}

/// A whole-Mac line a chart by App draws dashed on the Apps' scale: its name, and the key and
/// device of the line it reads, as a chart's reading names them.
struct WholeMacTotal {
    name: &'static str,
    resource: Option<&'static str>,
    key: &'static str,
    /// What one of the chart's unit is in the line's own unit.
    divisor: f32,
}

const CHARTS: [AppChart; 4] = [
    AppChart {
        route: "cpu",
        id: "live-cpu-apps",
        title: "CPU by app",
        overview_title: "CPU by app",
        unit: "%",
        // Nanoseconds of CPU time per second, of which one core's 1e9 is 100%.
        divisor: 1e7,
        measure: "cpu_ns",
        help: "CPU time of each App's processes per second, where 100% is one core, so an App \
            can pass 100%. The dashed All CPU line adds up every CPU's busy share on the same \
            scale, the whole Mac's CPU, which also counts work that belongs to no App.",
        total: Some(WholeMacTotal {
            name: "All CPU",
            resource: None,
            key: "cpu_percent_one_core",
            // The line is in percent already.
            divisor: 1.0,
        }),
    },
    AppChart {
        route: "energy",
        id: "live-power-apps",
        title: "Process power by app",
        overview_title: "Energy by app",
        unit: "W",
        // Nanojoules per second.
        divisor: 1e9,
        measure: "energy_nj",
        help: "Energy each App's processes spent per second, in watts, which macOS measures \
            apart from the Mac's system power and GPU power.",
        total: None,
    },
    AppChart {
        route: "memory",
        id: RESIDENT_PANEL_ID,
        title: RESIDENT_TITLE,
        overview_title: RESIDENT_TITLE,
        unit: "GiB",
        divisor: GIBIBYTE,
        measure: "resident_bytes",
        help: "Each line shows resident memory counted across an App's processes. Shared pages \
            count once per process, so adding the lines can overstate physical memory use.",
        total: None,
    },
    AppChart {
        route: "storage",
        id: "live-disk-apps",
        title: "Disk I/O by app",
        overview_title: "Disk by app",
        unit: "MB/s",
        // Bytes per second.
        divisor: 1e6,
        measure: "disk_bytes",
        help: "Bytes each App's processes read from and wrote to disk per second. The dashed \
            All disk I/O line is the bytes every disk read and wrote per second, which the Mac \
            counts at the disks, apart from the Apps' processes.",
        total: Some(WholeMacTotal {
            name: "All disk I/O",
            resource: Some("storage"),
            key: "read_write_bps",
            // Bytes per second.
            divisor: 1e6,
        }),
    },
];

/// The page that draws every chart by App, beside the page each belongs to.
const EVERY_CHART_ROUTE: &str = "overview";

/// A chart of the Apps page of the chosen App's total under one measure, the App alone on one line
/// named as the chart is.
struct AppTotal {
    id: &'static str,
    title: &'static str,
    unit: &'static str,
    /// What one of `unit` is in the measure's own unit per second, or for a gauge in its own unit.
    divisor: f32,
    /// The measure's name in `MEASURES`.
    measure: &'static str,
    color: &'static str,
    help: &'static str,
}

/// The Apps page's totals charts, in the order the page draws them.
const APP_TOTALS: [AppTotal; 4] = [
    AppTotal {
        id: "live-app-cpu",
        title: "CPU",
        unit: "%",
        // Nanoseconds of CPU time per second, of which one core's 1e9 is 100%.
        divisor: 1e7,
        measure: "cpu_ns",
        color: "#5794f2",
        help: "CPU time of the chosen App's processes per second, where 100% is one core, so an \
            App can pass 100%.",
    },
    AppTotal {
        id: "live-app-resident",
        title: "Resident memory",
        unit: "GiB",
        divisor: GIBIBYTE,
        measure: "resident_bytes",
        color: "#73bf69",
        help: "Resident memory of the chosen App's processes. Pages the processes share count \
            once for each of them.",
    },
    AppTotal {
        id: "live-app-disk",
        title: "Disk I/O",
        unit: "MB/s",
        // Bytes per second.
        divisor: 1e6,
        measure: "disk_bytes",
        color: "#fade2a",
        help: "Bytes the chosen App's processes read from and wrote to disk per second, which \
            the Mac counts apart from the bytes its disks read and wrote.",
    },
    AppTotal {
        id: "live-app-power",
        title: "Process power",
        unit: "W",
        // Nanojoules per second.
        divisor: 1e9,
        measure: "energy_nj",
        color: "#ff9830",
        help: "Energy the chosen App's processes spent per second, in watts, which macOS \
            measures apart from the Mac's system power and GPU power.",
    },
];

impl AppTotal {
    /// The chart with the App's one line.
    fn specification(&self) -> Specification {
        Specification {
            id: self.id.into(),
            title: self.title.into(),
            unit: self.unit,
            lines: vec![Reading {
                channel: Some(0),
                ..reading(self.measure, self.title, self.color, self.divisor)
            }],
            maximum: None,
            stack: false,
            fill: 0.1,
            help: self.help.into(),
            caption: None,
            board: None,
        }
    }
}

/// The Apps page's totals charts of App `app`, of kind and key as the files keep them, from the
/// points of the Apps `points` hold, each with no reading where they hold none of its measure or
/// the page chose no App.
pub fn page_app_totals(
    points: &Points,
    app: Option<&(KeyKind, Vec<u8>)>,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    let mut totals = Vec::with_capacity(APP_TOTALS.len());
    for total in &APP_TOTALS {
        let measure = measure_index(total.measure);
        let points = match app {
            Some(app) if points.app_measures().contains(&measure) => {
                vec![(
                    measure,
                    points.app_points(measure, std::slice::from_ref(app))?,
                )]
            }
            _ => Vec::new(),
        };
        totals.push(OwnersDrawn {
            specification: total.specification(),
            owners: Owners::Apps,
            keys: app.cloned().into_iter().collect(),
            points,
            help: format!(
                "{} Each point is the App's mean over the seconds it covers.",
                total.help
            ),
            owner: app.map(|(kind, key)| app_name(*kind, key)),
        });
    }
    Ok(totals)
}

impl AppChart {
    /// The charts by App of page `route`, none where it draws none: every one on the Overview, in
    /// the order of `MEASURES`, which is the Overview's, and on another page its own.
    fn of(route: &str) -> impl Iterator<Item = &'static Self> {
        let mut charts: Vec<&'static Self> = CHARTS
            .iter()
            .filter(|chart| route == EVERY_CHART_ROUTE || chart.route == route)
            .collect();
        charts.sort_by_key(|chart| chart.measure_index());
        charts.into_iter()
    }

    /// The chart's title on page `route`.
    fn title_on(&self, route: &str) -> &'static str {
        if route == EVERY_CHART_ROUTE {
            self.overview_title
        } else {
            self.title
        }
    }

    /// The place in `MEASURES` of the measure the chart draws.
    fn measure_index(&self) -> usize {
        measure_index(self.measure)
    }

    /// An App's channel is its rank among those drawn, or none for Other.
    fn reading(
        &self,
        channel: Option<usize>,
        color: &'static str,
        name: Cow<'static, str>,
    ) -> Reading {
        Reading {
            name,
            channel,
            ..reading(self.measure, "", color, self.divisor)
        }
    }

    /// The chart's help: what it draws, which Apps draw lines of their own, and what its points
    /// are.
    fn help_text(&self) -> String {
        // The files rank a rate's Apps by their mean and a gauge's by their highest reading.
        let ranked_by = match MEASURES[self.measure_index()].kind {
            Kind::Counter => "highest mean",
            Kind::Gauge => "highest reading",
            Kind::Float => unreachable!("an App's measure is a counter or a gauge"),
        };
        format!(
            "{} The eight Apps with the {ranked_by} over the range shown draw lines of their own, \
            and Other adds up the rest. {APP_STATISTICS_HELP}",
            self.help
        )
    }

    /// Whether the chart's dashed line of the whole Mac's total is named `name`.
    fn total_named(&self, name: &str) -> bool {
        self.total.as_ref().is_some_and(|total| total.name == name)
    }

    /// The chart's dashed line of the whole Mac's total, none where it draws none.
    fn total_reading(&self) -> Option<Reading> {
        let total = self.total.as_ref()?;
        Some(Reading {
            name: Cow::Borrowed(total.name),
            resource: total.resource,
            dashed: true,
            stack: Some(false),
            fill: Some(0.0),
            ..reading(total.key, "", "#ccccdc", total.divisor)
        })
    }
}

/// The whole-Mac lines the charts by App of page `route` draw dashed where the `shown` charts
/// hold them, which the page's read of the files reads.
pub fn page_total_lines(
    (route, graphs): PageOf<'_>,
    shown: Shown<'_>,
) -> impl Iterator<Item = Line> {
    let board = (route == EVERYTHING_ROUTE).then(|| board::board_total_lines(graphs, shown));
    let charts = AppChart::of(route).filter(move |chart| shown.shows(chart.id));
    let totals = charts.filter_map(|chart| {
        let total = chart.total.as_ref()?;
        let Some(line) = line_of(total.resource, total.key, None) else {
            unreachable!("the files hold no {} line", total.key);
        };
        Some(line)
    });
    totals.chain(board.into_iter().flatten())
}

/// The measures of `MEASURES` whose Apps the page `route` ranks for the `shown` charts, none
/// where it shows no chart by App. On the Apps page they are those of its totals charts.
#[must_use]
pub fn page_app_measures((route, _): PageOf<'_>, shown: Shown<'_>) -> Vec<usize> {
    if route == APP_LIST_ROUTE {
        let totals = APP_TOTALS.iter().filter(|total| shown.shows(total.id));
        return totals.map(|total| measure_index(total.measure)).collect();
    }
    if route == EVERYTHING_ROUTE {
        return board::board_app_measures();
    }
    AppChart::of(route)
        .filter(|chart| shown.shows(chart.id))
        .map(AppChart::measure_index)
        .collect()
}

/// The page that lists the Apps of the newest second, with the readings of each.
pub const APP_LIST_ROUTE: &str = "apps";

/// The measures of `MEASURES` whose readings the Apps page lists for each App: its CPU time,
/// resident memory, memory footprint, energy and disk bytes.
pub const APP_LIST_MEASURES: [&str; 5] = [
    "cpu_ns",
    "resident_bytes",
    "footprint_bytes",
    "energy_nj",
    "disk_bytes",
];

/// The measures of `MEASURES` whose Apps the readouts of page `route` read at its newest second,
/// whether or not its charts are in view: those of its charts by App, which its Top apps cards
/// rank, and on the Energy page the energy its Process power card adds up, which is its chart's.
/// On the Apps page they are those its App list lists.
#[must_use]
pub fn readout_app_measures((route, _): PageOf<'_>) -> Vec<usize> {
    if route == APP_LIST_ROUTE {
        return APP_LIST_MEASURES.map(measure_index).into();
    }
    if route == EVERYTHING_ROUTE {
        return board::board_app_measures();
    }
    AppChart::of(route).map(AppChart::measure_index).collect()
}

/// Adds to the measures `charts` a read ranks its Apps under for its charts each measure its
/// readouts ask for, `readouts`, that the charts do not.
pub fn app_measures_join(charts: &mut Vec<usize>, readouts: &[usize]) {
    for measure in readouts {
        if !charts.contains(measure) {
            charts.push(*measure);
        }
    }
}

/// Process power at a single tick, taken from every entry of the exact ranking
/// before the Top apps card limits its list.
#[derive(Debug, PartialEq)]
pub struct AppsPower {
    pub watts: Option<f64>,
    pub evidence: Evidence,
}

impl AppsPower {
    pub fn of(apps: &RankedOwners) -> Result<Self, ReadError> {
        let evidence = apps.evidence();
        let watts = if evidence.measured == 0 || apps.elapsed_ns() == 0 {
            None
        } else {
            let energy = apps.ranked().iter().try_fold(0_u64, |total, owner| {
                let added =
                    u64::try_from(apps.reading(owner).sum).map_err(|_| ReadError::Refused)?;
                total.checked_add(added).ok_or(ReadError::Refused)
            })?;
            // Nanojoules over nanoseconds give watts.
            let elapsed = apps.elapsed_ns().to_f64().ok_or(ReadError::Refused)?;
            Some(energy.to_f64().ok_or(ReadError::Refused)? / elapsed)
        };
        Ok(Self { watts, evidence })
    }
}

/// The place in `MEASURES` of the measure named `name`.
#[must_use]
pub fn measure_index(name: &str) -> usize {
    let Some(index) = MEASURES.iter().position(|measure| measure.name == name) else {
        unreachable!("the files keep no {name} measure");
    };
    index
}

/// Which of the owners a page's points rank a chart draws.
enum Owners {
    /// The Apps, or the one App they read alone.
    Apps,
    /// The process groups of the App whose groups they rank.
    Groups,
    /// Those the chart asks for itself.
    Asked(Question),
}

impl Owners {
    /// What `drawn` and the others of `points` read under `measure`.
    fn points(
        &self,
        points: &Points,
        measure: usize,
        drawn: &[AppKeyed],
    ) -> Result<OwnerPoints, ReadError> {
        match self {
            Self::Apps => points.app_points(measure, drawn),
            Self::Groups => points.group_points(measure, drawn),
            Self::Asked(question) => points.owner_points(question, measure, drawn),
        }
    }

    /// The owners of the reading `name` of `points` under `measure`.
    fn ranked_of(
        &self,
        points: &Points,
        measure: usize,
        name: ReadingName,
    ) -> Result<RankedOwners, ReadError> {
        match self {
            Self::Apps => points.ranked_apps_of(measure, name),
            Self::Groups => points.ranked_groups_of(measure, name),
            Self::Asked(question) => points.ranked_of(question, measure, name),
        }
    }
}

/// What a page's chart by owner, by App or by process group, draws: its lines, the points of the
/// owners under each measure it draws, and its help. An owner's line is keyed by its measure's
/// name, on the channel of its place among the owners drawn, or on none for Other and for everyone
/// together, which stands on no line below it.
pub struct OwnersDrawn {
    specification: Specification,
    owners: Owners,
    /// Owner keys in channel order, shared by the trend and exact lookup.
    keys: Vec<(KeyKind, Vec<u8>)>,
    /// Each measure's number in `recording_files::summary::measure` and its owners' points, none
    /// where the read took no owner, as for a chart out of view.
    points: Vec<(usize, OwnerPoints)>,
    help: String,
    /// The name of the one owner the chart draws, which titles the chart and names its line, as
    /// the App's totals are, none where it draws several.
    owner: Option<String>,
}

/// Each measure has its own leaders. A change to one chart cannot evict another's colors.
#[derive(Clone, Default)]
pub struct AppColors {
    by_measure: [Vec<AppColor>; MEASURES.len()],
    /// A board's charts share theirs.
    board: board::BoardColors,
}

impl AppColors {
    /// The board's stacked charts of `points`, whose biggest are `leaders`.
    pub fn board_apps(
        &mut self,
        graphs: &Graphs,
        points: &Points,
        leaders: BoardLeaders<'_>,
        visible: Shown<'_>,
    ) -> Result<Vec<OwnersDrawn>, ReadError> {
        board::board_apps(graphs, points, leaders, visible, &mut self.board)
    }

    /// The App the board's charts draw apart from every other, none where they draw several.
    pub fn board_singled(&self) -> Option<&AppKeyed> {
        self.board.singled()
    }

    pub fn board_single_out(&mut self, app: Option<AppKeyed>) {
        self.board.single_out(app);
    }

    /// The color the board's charts draw `app` in, none where they draw it among the others.
    pub fn board_color(&self, (kind, key): &AppKeyed) -> Option<&'static str> {
        self.board.color((*kind, key))
    }

    /// The App of the layer `layer` of the board's stacked chart `chart`, counted from the lowest,
    /// none for a layer that is of no single one.
    pub fn board_app_at(&self, chart: &str, layer: usize) -> Option<&AppKeyed> {
        self.board.app_at(chart, layer)
    }

    /// Those the board's stacked charts drew last, at the seconds of `points`.
    pub fn board_apps_beside(
        &self,
        graphs: &Graphs,
        points: &Points,
        shown: (Shown<'_>, &BoardAsked),
    ) -> Result<Vec<OwnersDrawn>, ReadError> {
        board::board_apps_beside(graphs, points, shown, &self.board)
    }

    /// The means over wall seconds `shown` of what a board's table lists, its Apps as `ranks` holds
    /// them, in the colors the board's charts give them.
    pub fn board_table(
        &self,
        ranks: &BoardRanks,
        (points, shown): (&Points, &Range<u64>),
        listed: &TableListed,
    ) -> Result<BoardTable, ReadError> {
        let read = (points, TableRead::Range(shown));
        BoardTable::of(read, Some(ranks), listed, &self.board)
    }

    /// The readings at one second of what a board's table lists, as `board_table` colors them. The
    /// Apps' are of `points`, and the programs' of `asked`.
    pub fn board_table_at(
        &self,
        (points, asked): (&Points, &Points),
        (second, name): (u64, Option<ReadingName>),
        listed: &TableListed,
    ) -> Result<BoardTable, ReadError> {
        let ranks = name.map(|name| table_ranks_at(points, name)).transpose()?;
        let read = (asked, TableRead::Second(second, name));
        BoardTable::of(read, ranks.as_ref(), listed, &self.board)
    }
}

/// The App using a color and the name its legend controls recognize.
#[derive(Clone)]
struct AppColor {
    app: (KeyKind, Vec<u8>),
    name: String,
}

/// The charts by App of page `route`, of the Apps `points` rank over wall seconds `shown`, the
/// range the charts show, none where the page draws none.
pub fn page_apps(
    route: &str,
    points: &Points,
    shown: &Range<u64>,
    visible: Shown<'_>,
    colors: &mut AppColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    assert_ne!(
        route, EVERYTHING_ROUTE,
        "a board draws from its own ranking"
    );
    AppChart::of(route)
        .map(|chart| page_apps_chart(chart, route, points, shown, visible, colors))
        .collect()
}

/// The chart by App `chart` of page `route`, of the Apps `points` rank over the whole spans of
/// wall seconds `shown` the chart draws. The Apps that led them draw on lines of their own,
/// highest first, after Other, though the read may take in more, such as the heatmap's 15
/// minutes.
fn page_apps_chart(
    chart: &'static AppChart,
    route: &str,
    points: &Points,
    shown: &Range<u64>,
    visible: Shown<'_>,
    colors: &mut AppColors,
) -> Result<OwnersDrawn, ReadError> {
    let title = chart.title_on(route);
    let mut lines = vec![chart.reading(None, APP_COLORS[0], Cow::Borrowed("Other"))];
    let measure = chart.measure_index();
    if !points.app_measures().contains(&measure) {
        return Ok(OwnersDrawn::of(chart, title, lines, Vec::new()));
    }

    let ranked = points.ranked_apps_in(measure, files_whole_spans(points, shown))?;
    let drawn: Vec<(KeyKind, Vec<u8>)> = ranked
        .ranked()
        .iter()
        .filter(|app| app.kind != KeyKind::Ungrouped)
        .take(DRAWN_MAX)
        .map(|app| (app.kind, app.key.clone()))
        .collect();
    // Keep the names and colors for the legend even when only a readout needs this measure.
    let series = if visible.shows(chart.id) {
        vec![(measure, points.app_points(measure, &drawn)?)]
    } else {
        Vec::new()
    };

    let palette = &mut colors.by_measure[measure];
    for index in 0..drawn.len() {
        let color = page_apps_chart_color(chart, palette, &drawn, index);
        let name = palette[color].name.clone();
        lines.push(chart.reading(Some(index), APP_COLORS[color + 1], Cow::Owned(name)));
    }

    let mut owners = OwnersDrawn::of(chart, title, lines, series);
    owners.keys = drawn;
    Ok(owners)
}

/// Keep an absent App's color until all eight are taken and a new leader needs one.
fn page_apps_chart_color(
    chart: &AppChart,
    colors: &mut Vec<AppColor>,
    drawn: &[(KeyKind, Vec<u8>)],
    index: usize,
) -> usize {
    assert!(drawn.len() <= DRAWN_MAX);
    let app = &drawn[index];
    if let Some(color) = colors.iter().position(|owner| owner.app == *app) {
        return color;
    }

    let color = if colors.len() < DRAWN_MAX {
        colors.len()
    } else {
        let Some(free) = colors.iter().position(|owner| !drawn.contains(&owner.app)) else {
            unreachable!("at most eight Apps need a color");
        };
        free
    };
    let name = owner_line_name(app_name(app.0, &app.1), colors.len() + 2, |name| {
        name == "Other"
            || chart.total_named(name)
            || colors
                .iter()
                .enumerate()
                .any(|(slot, owner)| slot != color && owner.name == name)
    });
    let owner = AppColor {
        app: app.clone(),
        name,
    };

    if color == colors.len() {
        colors.push(owner);
    } else {
        colors[color] = owner;
    }

    color
}

/// The name of an owner's line named `name`, numbered from 2 where `taken`, which takes at most
/// `taken_count` names, says another line of the chart takes it. Two owners, or an owner and Other
/// or a line of the whole Mac, can share a name, and a chart tells its lines apart by name when it
/// hides one, reads one out or draws one.
pub(super) fn owner_line_name(
    name: String,
    taken_count: usize,
    taken: impl Fn(&str) -> bool,
) -> String {
    if !taken(&name) {
        return name;
    }

    // `name` is one of the names taken, so one of these `taken_count` numbers is free.
    for number in 2..=taken_count + 1 {
        let numbered = format!("{name} ({number})");
        if !taken(&numbered) {
            return numbered;
        }
    }
    unreachable!("{taken_count} names cannot take {name} and its next {taken_count} numbers")
}

/// Asserts that no two of `lines` share a name, since a chart tells its lines apart by name.
fn line_names_assert_apart(lines: &[Reading]) {
    for (index, line) in lines.iter().enumerate() {
        let earlier = &lines[..index];
        assert!(
            earlier.iter().all(|other| other.name != line.name),
            "two lines are named {}",
            line.name
        );
    }
}

impl OwnersDrawn {
    /// The chart by App `chart`, titled `title`, drawing `lines` from `points`.
    fn of(
        chart: &'static AppChart,
        title: &'static str,
        mut lines: Vec<Reading>,
        points: Vec<(usize, OwnerPoints)>,
    ) -> Self {
        lines.extend(chart.total_reading());
        // Shared pages can appear in several Apps at the same time.
        let stack = chart.id != RESIDENT_PANEL_ID;
        Self {
            owners: Owners::Apps,
            keys: Vec::new(),
            specification: Specification {
                id: chart.id.into(),
                title: title.into(),
                unit: chart.unit,
                lines,
                maximum: None,
                stack,
                fill: if stack { 1.0 } else { 0.0 },
                help: chart.help.into(),
                caption: None,
                board: None,
            },
            points,
            help: chart.help_text(),
            owner: None,
        }
    }

    /// The chart with its lines and no readings.
    pub(super) fn empty_panel(&self) -> Result<Panel, String> {
        line_names_assert_apart(&self.specification.lines);
        let mut panel = empty_panel(&self.specification)?;
        self.own_put(&mut panel);
        Ok(panel)
    }

    /// The chart over `domain`, at the places `coordinates` give `drawn`, the points the page's
    /// charts of the whole Mac draw, where the `shown` charts hold it.
    pub(super) fn panel(
        &self,
        domain: &Domain,
        drawn: &FilesPoints<'_>,
        coordinates: &Coordinates,
        shown: Shown<'_>,
    ) -> Result<Panel, String> {
        if self.points.is_empty() || !shown.shows(&self.specification.id) {
            return self.empty_panel();
        }

        line_names_assert_apart(&self.specification.lines);
        let observations = OwnerObservations {
            drawn,
            points: &self.points,
            places: self
                .points
                .iter()
                .map(|(_, points)| owner_places(drawn, points))
                .collect(),
        };
        let lines = &self.specification.lines;
        let mut panel = if self.specification.board.is_some() {
            let stack = board::StackObservations::of(observations, lines)?;
            let mut panel = panels_panel(&self.specification, domain, &stack, coordinates)?;
            stack.owners().mark_combined(&mut panel, lines);
            panel
        } else {
            let mut panel = panels_panel(&self.specification, domain, &observations, coordinates)?;
            observations.mark_combined(&mut panel, lines);
            panel
        };
        for (line, reading) in panel.lines.iter_mut().zip(lines) {
            if self
                .points
                .iter()
                .any(|(index, _)| measure(*index).name == reading.key)
            {
                line.owner = Some(crate::data::OwnerData::default());
            } else {
                let key = line_of(reading.resource, &reading.key, reading.channel);
                line.machine = key.map(|key| (key, reading.divisor));
            }
        }
        self.own_put(&mut panel);
        Ok(panel)
    }

    /// Puts the chart's help and legend keys in the panel, and names the chosen App.
    fn own_put(&self, panel: &mut Panel) {
        panel.help = Some(self.help.clone());
        // A numbered name can pass to another App or executable as ranks change.
        for (line, reading) in panel.lines.iter_mut().zip(&self.specification.lines) {
            if let Some((kind, key)) = reading.channel.and_then(|index| self.keys.get(index)) {
                let bytes = crate::live_request::app_key_bytes_hex(key);
                line.legend_id = Some(format!("{}:{kind:?}:{bytes}", reading.key));
            }
        }
        if let Some(owner) = &self.owner {
            panel.title = format!("{} · {owner}", panel.title);
            for line in &mut panel.lines {
                line.name.clone_from(owner);
            }
        }
    }
}

/// The name of the App of key `key` of kind `kind` on its line, a bundle's without its `.app`.
#[must_use]
pub fn app_name(kind: KeyKind, key: &[u8]) -> String {
    let name = app_display_name(kind, key);
    match name.strip_suffix(".app") {
        Some(stem) => stem.to_owned(),
        None => name,
    }
}

/// The name of the App of key `key` of kind `kind` as the Apps page lists it, a bundle's with its
/// `.app`.
#[must_use]
pub fn app_display_name(kind: KeyKind, key: &[u8]) -> String {
    let key = match kind {
        KeyKind::Bundle => model::programs::AppKey::Bundle(key),
        KeyKind::Executable => model::programs::AppKey::Executable(key),
        KeyKind::Ungrouped | KeyKind::Process => {
            unreachable!("the processes of no App name no App")
        }
    };
    let mut name = String::with_capacity(key.name().len());
    model::byte_display::append(&mut name, key.name());
    name
}

/// The place in `points` of the point of each of `drawn` that stands for the same second or
/// span, none where the owners have none. Both run oldest first, and two readings of one wall
/// second share that second's point.
fn owner_places(drawn: &FilesPoints<'_>, points: &OwnerPoints) -> Vec<Option<usize>> {
    let mut places = Vec::with_capacity(drawn.count());
    let mut place = 0;
    for index in 0..drawn.count() {
        let second = drawn.wall_second(index);
        while place < points.count() && points.wall_second(place) < second {
            place += 1;
        }
        places
            .push((place < points.count() && points.wall_second(place) == second).then_some(place));
    }
    places
}

/// The points a chart by owner draws: at each of the page's points, the owners' point of its
/// second or span under each measure the chart draws.
struct OwnerObservations<'drawn> {
    drawn: &'drawn FilesPoints<'drawn>,
    points: &'drawn [(usize, OwnerPoints)],
    /// The place of each of `points` at each of the page's points, in the order of `points`.
    places: Vec<Vec<Option<usize>>>,
}

/// Whose readings a line keyed by a measure's name draws.
fn owner_line(reading: &Reading) -> OwnerLine {
    match reading.channel {
        Some(place) => OwnerLine::Drawn(place),
        None if reading.stack == Some(false) => OwnerLine::Everyone,
        None => OwnerLine::Other,
    }
}

impl OwnerObservations<'_> {
    /// Whether the files hold a reading of the Apps at the page's point `index`.
    fn holds(&self, index: usize) -> bool {
        self.points
            .iter()
            .zip(&self.places)
            .all(|((_, points), places)| places[index].is_some_and(|place| points.reads(place)))
    }

    /// An owner point can combine ticks even at the finest level when the wall clock repeats.
    /// The whole Mac's dashed total still reads the individual tick there.
    fn mark_combined(&self, panel: &mut Panel, readings: &[Reading]) {
        for ((index, points), places) in self.points.iter().zip(&self.places) {
            let key = measure(*index).name;
            let mut combined = None;
            for (index, place) in places.iter().enumerate() {
                if place.is_some_and(|place| points.ticks(place) > 1) {
                    combined.get_or_insert_with(|| vec![false; places.len()])[index] = true;
                }
            }
            if let Some(combined) = combined {
                let combined: Arc<[bool]> = combined.into();
                for (line, reading) in panel.lines.iter_mut().zip(readings) {
                    if reading.key == key {
                        line.combined = Some(Arc::clone(&combined));
                    }
                }
            }
        }
    }
}

impl Observations for OwnerObservations<'_> {
    fn count(&self) -> usize {
        self.drawn.count()
    }

    fn wall_ns(&self, index: usize) -> Result<u64, String> {
        self.drawn.wall_ns(index)
    }

    fn value(&self, reading: &Reading, index: usize) -> Result<(Option<f32>, Evidence), String> {
        let owners = self
            .points
            .iter()
            .position(|(index, _)| measure(*index).name == reading.key);
        let Some(owners) = owners else {
            // The whole Mac's total, a line of the page's own points.
            return self.drawn.value(reading, index);
        };
        let Some(place) = self.places[owners][index] else {
            return Ok((None, Evidence::default()));
        };

        let line = owner_line(reading);
        // An owner's mean is finite and narrows as a line's value does.
        let points = &self.points[owners].1;
        let value = points.value(place, line).and_then(|value| value.to_f32());
        Ok((value, points.evidence(place, line)))
    }

    /// The dashed whole-Mac line keeps its own peaks. An owner's peak belongs
    /// to the individual line even in a stack, so the Data table reads it separately.
    fn reach(&self, reading: &Reading, index: usize) -> Result<Option<LineReach>, String> {
        if reading.dashed {
            self.drawn.reach(reading, index)
        } else {
            Ok(None)
        }
    }
}

#[test]
fn readout_measures_prepare_series_only_for_visible_charts() {
    // Goal: a Top apps readout needs no chart series of its own.
    // Method: request all four Overview readouts, with only the CPU chart on screen.
    let points = Points::with_apps(
        &[],
        &readout_app_measures(("overview", &crate::live_graphs::shipped().graphs)),
    );
    let visible = ["live-cpu-apps".to_owned()].into_iter().collect();

    let charts = page_apps(
        "overview",
        &points,
        &(1..4),
        Shown::Drawn(&visible),
        &mut AppColors::default(),
    )
    .unwrap();

    let prepared: Vec<_> = charts
        .iter()
        .filter(|chart| !chart.points.is_empty())
        .map(|chart| chart.specification.id.as_ref())
        .collect();
    assert_eq!(prepared, ["live-cpu-apps"]);
}

#[test]
fn an_empty_app_chart_has_no_owner_to_hide() {
    let totals = page_app_totals(&Points::new(&[]), None).unwrap();
    let panel = totals[0].empty_panel().unwrap();
    assert!(panel.lines[0].legend_id.is_none());
}
