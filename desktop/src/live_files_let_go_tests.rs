//! How a page shows the hours whose single seconds the recording let go of, under a period longer
//! than the day it keeps them for (docs/recording-format.md, Retention).
use std::ops::Range;
use std::path::PathBuf;

use gpui::{Entity, TestAppContext, VisualTestContext};
use recording_files::directory::Directory;
use recording_files::lifecycle::{
    InProcessBuild, Outcome, Recording, Run, Sealer, Shared, no_steps,
};
use recording_files::read::ReadingName;
use recording_files::retention::{ClockReading, RetentionPeriod};
use recording_files::second::Second;

use super::Level;
use super::recordings::{app_process, cpu, two_apps};
use super::tests::{
    HOUR_SECONDS, MORNING, SECOND_NS, graph_reading, temperature_shown, window_from_files_on,
};
use crate::chart_axes::interval_text;
use crate::live_board_bar::board_span_text;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_hover::Target;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_simple::SIMPLE_ROUTE;
use crate::time_range;

const DAY_SECONDS: u64 = 86_400;
/// The first second of the hour that keeps its seconds.
const NEXT_HOUR: u64 = MORNING + HOUR_SECONDS;
/// The run's first second, a minute before that hour.
const FIRST: u64 = NEXT_HOUR - 60;
/// The recording ends two minutes after it begins, and is looked at a day later, once its first
/// minute is older than that and before its second is.
const NOW: u64 = NEXT_HOUR + DAY_SECONDS + 30;

/// A recording under a period of three days that let go of the first of its two minutes. In every
/// ten seconds each of its two CPUs, its processor's temperature above 50 degrees and the two
/// tenths of a core of Steady's one process climb from nothing by a step a second.
fn recording_let_go(label: &str) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let period = RetentionPeriod::from_seconds(3 * DAY_SECONDS).unwrap();
    period.write(&Directory::open(&path).unwrap()).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..120 {
        tick_at(&mut second, FIRST + tick, tick);
        let step = tick % 10;
        let climbs = f64::from(u32::try_from(step).unwrap());
        second
            .machine
            .push(files_value("cpu_celsius", 0, 50.0 + climbs));
        for cpu in [0, 1] {
            let busy = 10.0 * climbs;
            second
                .machine
                .push(files_value("cpu_user_ticks", cpu, busy));
            second
                .machine
                .push(files_value("cpu_system_ticks", cpu, 0.0));
            second.machine.push(files_value("cpu_nice_ticks", cpu, 0.0));
            second
                .machine
                .push(files_value("cpu_idle_ticks", cpu, 100.0 - busy));
        }
        let user_ns = i64::try_from(step * SECOND_NS / 5).unwrap();
        second.processes.push(app_process(0, cpu(user_ns)));
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    let_go(&recording);
    path
}

/// Seals the minutes `recording` holds, writes the file of its ended hour and lets go of the
/// minutes of that hour, as the recording process does over the day until `NOW`.
fn let_go(recording: &Recording) {
    let run = Run {
        identity: [2; 16],
        boot: 1,
        shared: Shared::new(),
    };
    let clock = |second: u64| ClockReading {
        boot: 1,
        continuous_ns: (second - FIRST) * SECOND_NS,
        wall_ns: second * SECOND_NS,
    };
    let first = clock(NOW - DAY_SECONDS + HOUR_SECONDS);
    let mut sealer = Sealer::start(recording, run, InProcessBuild, &first, &mut no_steps).unwrap();
    sealer.pass(&clock(NOW), &mut no_steps).unwrap();
}

/// The dashboard over wall seconds `first` to before `end` of that recording.
struct Page {
    page: Entity<LiveDashboard>,
    context: VisualTestContext,
}

impl Page {
    fn over(cx: &mut TestAppContext, label: &str, seconds: Range<u64>) -> Self {
        Self::of_route(cx, EVERYTHING_ROUTE, label, seconds)
    }

    fn of_route(cx: &mut TestAppContext, route: &str, label: &str, seconds: Range<u64>) -> Self {
        let recording = recording_let_go(label);
        let (page, context) = window_from_files_on(cx, route, recording, NOW);
        let mut page = Self { page, context };
        page.show(seconds);
        page
    }

    fn show(&mut self, seconds: Range<u64>) {
        self.page.update(&mut self.context, |page, cx| {
            let (first, last) = (seconds.start, seconds.end - 1);
            page.select_range(time_range::Range::Between { first, last }, cx);
        });
        self.context.run_until_parked();
    }

    fn of<R>(&self, read: impl FnOnce(&LiveDashboard) -> R) -> R {
        self.page.read_with(&self.context, |page, _| read(page))
    }

    fn level(&self) -> Level {
        self.of(|page| page.files_chart_shown().unwrap().points.level())
    }

    fn hold(&mut self, target: Target) {
        self.page
            .update(&mut self.context, |page, cx| page.pin_target(target, cx));
        self.context.run_until_parked();
    }

    fn close(mut self) {
        close_dashboard_window(&mut self.context, &self.page);
    }
}

/// What the graph `id` of the page says.
fn chart_said(page: &LiveDashboard, id: &str) -> serde_json::Value {
    let report = page.board_report();
    let mut charts = report["charts"].as_array().unwrap().iter();
    charts.find(|chart| chart["id"] == id).unwrap().clone()
}

/// `value` to three digits after the point, which the sums of a mean do not all share.
fn rounded(value: f64) -> f64 {
    (value * 1e3).round() / 1e3
}

#[gpui::test]
fn a_range_of_an_hour_let_go_draws_its_ten_seconds_and_no_other_does(cx: &mut TestAppContext) {
    // Goal: a chart past its first day draws the averages it has, and one that begins with the
    // first hour still held keeps every second.
    // Method: show the minute let go, the one after it, whose plots draw from seconds before it
    // too, and both.
    let cases = [
        (FIRST..NEXT_HOUR, Level::TenSeconds, 6, "10 s averages"),
        (NEXT_HOUR..NEXT_HOUR + 60, Level::Second, 60, "every second"),
        (
            FIRST..NEXT_HOUR + 60,
            Level::TenSeconds,
            12,
            "10 s averages",
        ),
    ];

    for (index, (seconds, level, drawn, points)) in cases.into_iter().enumerate() {
        let page = Page::over(cx, &format!("let-go-range-{index}"), seconds.clone());

        let shown = page.of(|page| {
            let panel = page.panels.iter().find(|panel| panel.id == "board-cpu");
            let values = &panel.unwrap().lines.last().unwrap().values;
            values.iter().flatten().count()
        });

        assert_eq!((page.level(), shown), (level, drawn), "{seconds:?}");
        let said = page.of(|page| chart_said(page, "board-cpu")["points"].clone());
        assert_eq!(said, points, "{seconds:?}");
        page.close();
    }
}

#[gpui::test]
fn a_second_held_in_an_hour_let_go_shows_the_averages_of_its_ten(cx: &mut TestAppContext) {
    // Goal: the page never gives an average as what one second read, nor nothing for a second it
    // has an average of, whatever the charts beside it draw.
    // Method: hold a second and then a reading of the highest, over the minute let go and over
    // ten hours, whose charts draw longer spans, and read all the page says of it.
    let span = FIRST + 20..FIRST + 30;
    let second = span.start + 7;
    let highest = ReadingName {
        wall_second: span.end - 1,
        run: [1; 16],
        part: 0,
        tick: 29,
    };
    let targets = [Target::of_second(second), Target::of_name(highest)];
    let ranges = [FIRST..NEXT_HOUR, FIRST - 36_000..NEXT_HOUR + 60];

    for (index, seconds) in ranges.into_iter().enumerate() {
        let mut page = Page::over(cx, &format!("let-go-hold-{index}"), seconds);
        for target in &targets {
            page.hold(target.clone());
            page.of(|page| {
                let when = format!("on average, {}", board_span_text(&span));
                assert_eq!(page.files_shown_span(), Some(span.clone()));
                assert_eq!(
                    [page.board_when(), page.board_readouts_when()],
                    [&*when, &*when]
                );
                assert_eq!(temperature_shown(page).map(rounded), Some(54.5));
                assert_eq!(
                    graph_reading(page, "board-cpu", "Steady").map(rounded),
                    Some(0.9)
                );
                let table = page.files_board_table().unwrap();
                assert_eq!(
                    (table.second, &table.span),
                    (Some(target.second), &Some(span.clone()))
                );
                let cores = table.apps.iter().map(|app| app.cores.map(rounded));
                assert_eq!(cores.collect::<Vec<_>>(), [Some(0.9)]);
            });
        }
        page.close();
    }
}

#[gpui::test]
fn the_simple_page_says_what_ten_seconds_let_go_averaged(cx: &mut TestAppContext) {
    // Goal: the page in words tells of a second past its first day as it does of one of today, and
    // never as if it had read that second alone.
    // Method: hold a second of the minute let go on the Simple page, and read its first sentence
    // and how it splits the processor's App.
    let mut page = Page::of_route(cx, SIMPLE_ROUTE, "let-go-simple", FIRST..NEXT_HOUR);

    page.hold(Target::of_second(FIRST + 27));

    let (headline, split) = page.of(|page| {
        let programs = page.board_programs().unwrap();
        let split = (programs.app_name(), programs.parts.clone());
        (page.simple_spoken().unwrap().headline, split)
    });
    let span = interval_text(&(FIRST + 20..FIRST + 30));
    assert!(
        headline.contains(&format!(" on average from {span}")),
        "{headline}"
    );
    assert_eq!(split, (Some("Steady".into()), vec![("steady".into(), 1.0)]));
    page.close();
}
