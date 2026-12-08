//! The charts by App of the pages the files draw: each App that led the chart's range on a line of
//! its own, and the others together as Other, from the Apps the read of the page's lines took.
use std::borrow::Cow;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{AppLine, AppPoints, Points};
use recording_files::summary::MEASURES;

use super::super::{
    APP_COLORS, APP_STATISTICS_HELP, Coordinates, Domain, LineReach, Observations, Panel, Reading,
    Specification, empty_panel, panels_panel, reading,
};
use super::{FilesPoints, Shown};

/// The most Apps a chart by App draws on lines of their own. The others draw together as Other.
const DRAWN_MAX: usize = 8;
const _: () = assert!(APP_COLORS.len() == DRAWN_MAX + 1);

/// The chart by App of a page.
struct AppChart {
    route: &'static str,
    id: &'static str,
    title: &'static str,
    unit: &'static str,
    /// What one of `unit` is in the measure's own unit per second, or for a gauge in its own unit.
    divisor: f32,
    /// The measure's name in `MEASURES`.
    measure: &'static str,
    help: &'static str,
}

const CHARTS: [AppChart; 1] = [AppChart {
    route: "cpu",
    id: "live-cpu-apps",
    title: "CPU by app",
    unit: "%",
    // Nanoseconds of CPU time per second, of which one core's 1e9 is 100%.
    divisor: 1e7,
    measure: "cpu_ns",
    help: "CPU time of each App's processes per second, where 100% is one core, so an App can \
        pass 100%. The eight Apps with the highest mean over the range shown draw lines of their \
        own, and Other adds up the rest.",
}];

impl AppChart {
    /// The chart by App of page `route`, none where it draws none.
    fn of(route: &str) -> Option<&'static Self> {
        CHARTS.iter().find(|chart| chart.route == route)
    }

    /// The place in `MEASURES` of the measure the chart draws.
    fn measure_index(&self) -> usize {
        let Some(index) = MEASURES
            .iter()
            .position(|measure| measure.name == self.measure)
        else {
            unreachable!("the files keep no {} measure", self.measure);
        };
        index
    }

    /// The chart's line of `line`, the Apps' line `app` of those drawn, named `name`.
    fn reading(&self, line: AppLine, name: Cow<'static, str>) -> Reading {
        let (key, color, channel) = match line {
            AppLine::Other => ("other", APP_COLORS[0], None),
            AppLine::Drawn(app) => ("app", APP_COLORS[app + 1], Some(app)),
        };
        Reading {
            name,
            channel,
            ..reading(key, "", color, self.divisor)
        }
    }
}

/// The measure of `MEASURES` whose Apps the page `route` ranks for the `shown` charts, none where
/// it shows no chart by App.
#[must_use]
pub fn page_app_measure(route: &str, shown: Shown<'_>) -> Option<usize> {
    let chart = AppChart::of(route)?;
    shown.shows(chart.id).then(|| chart.measure_index())
}

/// What a page's chart by App draws: its lines and the points of each.
pub struct AppsDrawn {
    chart: &'static AppChart,
    specification: Specification,
    /// None where the read took no App, as for a chart out of view.
    points: Option<AppPoints>,
}

/// The chart by App of page `route`, of the Apps `points` ranked, none where the page draws
/// none. The Apps that led the range draw on lines of their own, highest first, after Other.
pub fn page_apps(route: &str, points: &Points) -> Result<Option<AppsDrawn>, ReadError> {
    let Some(chart) = AppChart::of(route) else {
        return Ok(None);
    };
    let mut lines = vec![chart.reading(AppLine::Other, Cow::Borrowed("Other"))];
    let Some(measure) = points.app_measure() else {
        return Ok(Some(AppsDrawn::of(chart, lines, None)));
    };
    assert_eq!(measure, chart.measure_index());

    let ranked = points.ranked_apps()?;
    let drawn: Vec<(KeyKind, Vec<u8>)> = ranked
        .ranked()
        .iter()
        .take(DRAWN_MAX)
        .map(|app| (app.kind, app.key.clone()))
        .collect();
    for (index, (kind, key)) in drawn.iter().enumerate() {
        lines.push(chart.reading(AppLine::Drawn(index), Cow::Owned(app_name(*kind, key))));
    }
    let app_points = points.app_points(&drawn)?;
    Ok(Some(AppsDrawn::of(chart, lines, Some(app_points))))
}

impl AppsDrawn {
    fn of(chart: &'static AppChart, lines: Vec<Reading>, points: Option<AppPoints>) -> Self {
        Self {
            chart,
            specification: Specification {
                id: chart.id,
                title: chart.title,
                unit: chart.unit,
                lines,
                maximum: None,
                stack: true,
                fill: 1.0,
                help: chart.help,
                caption: None,
            },
            points,
        }
    }

    /// The chart with its lines and no readings.
    pub(super) fn empty_panel(&self) -> Result<Panel, String> {
        let mut panel = empty_panel(&self.specification)?;
        self.help_put(&mut panel);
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
        let Some(points) = self.points.as_ref().filter(|_| shown.shows(self.chart.id)) else {
            return self.empty_panel();
        };

        let observations = AppObservations {
            drawn,
            points,
            places: app_places(drawn, points),
        };
        let mut panel = panels_panel(&self.specification, domain, &observations, coordinates)?;
        self.help_put(&mut panel);
        Ok(panel)
    }

    /// Puts the chart's own help in `panel`, since its points are the Apps' means and it keeps no
    /// Data table of their highest readings.
    fn help_put(&self, panel: &mut Panel) {
        panel.help = Some(format!("{} {APP_STATISTICS_HELP}", self.chart.help));
    }
}

/// The name of the App of key `key` of kind `kind` on its line, a bundle's without its `.app`.
fn app_name(kind: KeyKind, key: &[u8]) -> String {
    let key = match kind {
        KeyKind::Bundle => model::programs::AppKey::Bundle(key),
        KeyKind::Executable => model::programs::AppKey::Executable(key),
        KeyKind::Ungrouped => return "Ungrouped".to_owned(),
    };
    let mut name = String::with_capacity(key.name().len());
    model::byte_display::append(&mut name, key.name());
    match name.strip_suffix(".app") {
        Some(stem) => stem.to_owned(),
        None => name,
    }
}

/// The place in `points` of the point of each of `drawn` that stands for the same second or
/// span, none where the Apps have none. Both run oldest first, and two readings of one wall
/// second share that second's point.
fn app_places(drawn: &FilesPoints<'_>, points: &AppPoints) -> Vec<Option<usize>> {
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

/// The points a chart by App draws: at each of the page's points, the Apps' point of its second
/// or span.
struct AppObservations<'drawn> {
    drawn: &'drawn FilesPoints<'drawn>,
    points: &'drawn AppPoints,
    places: Vec<Option<usize>>,
}

impl Observations for AppObservations<'_> {
    fn count(&self) -> usize {
        self.drawn.count()
    }

    fn wall_ns(&self, index: usize) -> Result<u64, String> {
        self.drawn.wall_ns(index)
    }

    fn value(&self, reading: &Reading, index: usize) -> Result<Option<f32>, String> {
        let line = match reading.channel {
            Some(app) => AppLine::Drawn(app),
            None => AppLine::Other,
        };
        let Some(place) = self.places[index] else {
            return Ok(None);
        };

        // An App's mean is finite and narrows as a line's value does.
        Ok(self
            .points
            .value(place, line)
            .and_then(|value| value.to_f32()))
    }

    /// None, since a chart by App keeps no Data table of its lines' highest readings.
    fn reach(&self, _reading: &Reading, _index: usize) -> Result<Option<LineReach>, String> {
        Ok(None)
    }
}
