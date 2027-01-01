//! How a page shows the hours whose single seconds the recording let go of, under a period longer
//! than the day it keeps them for (docs/recording-format.md, Retention).
use std::ops::Range;
use std::path::PathBuf;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px};
use recording_files::directory::Directory;
use recording_files::lifecycle::{
    InProcessBuild, Outcome, Recording, Run, Sealer, Shared, no_steps,
};
use recording_files::read::ReadingName;
use recording_files::retention::{ClockReading, RetentionPeriod};
use recording_files::second::{DISK_WRITTEN_BYTES, Second};

use super::recordings::{app_process, cpu, two_apps};
use super::tests::{
    HOUR_SECONDS, MORNING, SECOND_NS, graph_reading, newest_chosen, temperature_shown, wall_second,
    window_from_files_on,
};
use super::{FilesChart, Laid, Level};
use crate::chart_axes::{clock, interval_text};
use crate::live_board_bar::{board_span_text, clock_on_day};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_graphs::Dashboard;
use crate::live_hover::Target;
use crate::live_let_go::{
    HIGHEST_LET_GO, Kept, PROCESSES_LET_GO, SENSORS_LET_GO, SPLIT_LET_GO, STARTERS_LET_GO,
    processes_kept_since,
};
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_projection::{Opened, TableList};
use crate::live_simple::flow::FlowBy;
use crate::live_simple::{Part, SIMPLE_ROUTE};
use crate::time_range;

const DAY_SECONDS: u64 = 86_400;
/// The first second of the hour that keeps its seconds.
const NEXT_HOUR: u64 = MORNING + HOUR_SECONDS;
/// The run's first second, a minute before that hour.
pub(super) const FIRST: u64 = NEXT_HOUR - 60;
/// The recording ends two minutes after it begins, and is looked at a day later, once its first
/// minute is older than that and before its second is.
pub(super) const NOW: u64 = NEXT_HOUR + DAY_SECONDS + 30;

/// A recording under a period of three days that let go of the first of its two minutes. In every
/// ten seconds each of its two CPUs, its processor's temperature above 50 degrees and the two
/// tenths of a core of Steady's one process climb from nothing by a step a second, its graphics'
/// temperature and what that process writes fall from the first, and in one of the ten macOS warns
/// of its memory and its heat. Its one fan keeps its speed.
pub(super) fn recording_let_go(label: &str) -> PathBuf {
    recording_let_go_of(label, 120)
}

/// The first `ticks` seconds of that recording.
fn recording_let_go_of(label: &str, ticks: u64) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let period = RetentionPeriod::from_seconds(3 * DAY_SECONDS).unwrap();
    period.write(&Directory::open(&path).unwrap()).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..ticks {
        tick_at(&mut second, FIRST + tick, tick);
        let step = tick % 10;
        let climbs = f64::from(u32::try_from(step).unwrap());
        second
            .machine
            .push(files_value("cpu_celsius", 0, 50.0 + climbs));
        second
            .machine
            .push(files_value("gpu_celsius", 0, 50.0 - climbs));
        second.machine.push(files_value("fan_rpm", 0, 1_350.0));
        for state in ["memory_pressure", "thermal_state"] {
            let warned = f64::from(u8::from(step == 3));
            second.machine.push(files_value(state, 0, warned));
        }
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
        let mut usage = cpu(user_ns);
        usage[DISK_WRITTEN_BYTES] = i64::try_from((10 - step) * 1_000_000).unwrap();
        second.processes.push(app_process(0, usage));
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
    let reading = |second: u64| ClockReading {
        boot: 1,
        continuous_ns: (second - FIRST) * SECOND_NS,
        wall_ns: second * SECOND_NS,
    };
    let first = reading(NOW - DAY_SECONDS + HOUR_SECONDS);
    let mut sealer = Sealer::start(recording, run, InProcessBuild, &first, &mut no_steps).unwrap();
    // A pass lets go of an hour's minutes only once a pass before it left the hour its file.
    for now in [first, reading(NOW)] {
        sealer.pass(&now, &mut no_steps).unwrap();
    }
}

#[test]
fn a_recording_that_ended_within_ten_seconds_draws_them_on_every_page() {
    // Goal: a range that ends with a recording whose single seconds are gone draws the ten seconds
    // it ended in, on the page it opens on and on each one the user turns to.
    // Method: end the recording five seconds into ten, and read its last hundred seconds, which
    // the page reads as spans of ten, a day later, twice.
    let path = recording_let_go_of("let-go-ended", 115);
    let mut chart = FilesChart::new(path);
    let mut turned = || {
        let range = Laid::Newest(time_range::Range::Last(100));
        chart
            .read(range, wall_second(NOW), &newest_chosen())
            .unwrap();
        assert_eq!(chart.points.level(), Level::TenSeconds);
        chart.panels_seconds.clone()
    };

    let first = turned();
    let second = turned();

    assert_eq!(first, FIRST + 20..FIRST + 120);
    assert_eq!(second, first);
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

    /// Records one more second and has the page read what may have changed, as it does each second.
    fn recording_goes_on(&mut self) {
        let path = self.of(|page| page.files_chart_shown().unwrap().recording.clone());
        let mut appender = appender_start(&Recording::open(&path).unwrap(), [3; 16]);
        let mut second = Second::new();
        tick_at(&mut second, NOW - 1, 0);
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
        appender.close();
        self.page.update(&mut self.context, |page, cx| {
            page.files_chart_read(cx);
        });
        self.context.run_until_parked();
    }

    /// Searches for every process, and gives what the search says.
    fn searched(&mut self) -> serde_json::Value {
        let page = self.page.clone();
        self.context.update(|window, cx| {
            page.update(cx, |page, cx| page.find_every_process(None, window, cx));
        });
        self.context.run_until_parked();
        self.of(LiveDashboard::process_report)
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

    /// Lists every process in the table, and gives what it says and which second or span it is of.
    fn processes(&mut self) -> (Vec<String>, Option<String>, String) {
        self.page.update(&mut self.context, |page, cx| {
            page.board_list(TableList::Processes, cx);
        });
        self.context.run_until_parked();
        self.of(|page| {
            (
                page.board_table_names(),
                page.board_table_notice(),
                page.board_table_note(),
            )
        })
    }

    /// Points at wall second `second` of the graph `id`, and gives whether the card there says that
    /// the recording let go of what it draws.
    fn point_at(&mut self, id: &str, second: u64) -> bool {
        let position = self.of(|page| {
            let plot = page.plots.placed(id).unwrap();
            let seconds = &page.files_chart_shown().unwrap().panels_seconds;
            let along = |second: u64| f32::from(u16::try_from(second - seconds.start).unwrap());
            let along = along(second) / along(seconds.end);
            gpui::point(plot.left() + plot.size.width * along, plot.center().y)
        });
        self.context
            .simulate_mouse_move(position, None, Modifiers::none());
        self.context.run_until_parked();
        let note = format!("chart-tooltip-kept:{id}:{SPLIT_LET_GO}");
        self.context.debug_bounds(note.leak()).is_some()
    }

    /// Shows a page of one graph, `used`, of what each App used of the processor without the whole
    /// Mac's line.
    fn show_apps_alone(&mut self) {
        let described = serde_json::json!({
            "graphs": [
                {"id": "used", "title": "Apps", "reading": "cpu_ns", "by": "app"},
            ],
            "modules": [{"show": "used", "column": 0, "row": 0, "columns": 12, "rows": 6}],
        });
        self.page.update(&mut self.context, |page, cx| {
            page.board_show(Dashboard::described(&described.to_string()).unwrap(), cx);
        });
        self.context.run_until_parked();
    }

    /// Opens the Data table of the graph `id`.
    fn open_table(&mut self, id: &str) {
        let title = format!("board-title:{id}");
        let title = self.context.debug_bounds(title.leak()).unwrap();
        self.context
            .simulate_click(title.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    /// The highest reading of the row `name` of the Data table of the graph `id`, and the second it
    /// was read in.
    fn highest_of(&mut self, id: &str, name: &str) -> (String, Option<u64>) {
        self.open_table(id);
        let highest = self.table_highest(name);
        self.page.update_in(&mut self.context, |page, window, cx| {
            page.close_chart_inspector(window, cx);
        });
        self.context.run_until_parked();
        highest
    }

    /// The highest reading of the row `name` of the open Data table and the second it was read in.
    fn table_highest(&self, name: &str) -> (String, Option<u64>) {
        self.of(|page| {
            let (_, table) = page.chart_inspector_shown().unwrap();
            let row = table.iter().find(|row| row.cells[0] == name).unwrap();
            let second = row.place.map(|place| place.wall_second);
            (row.cells[3].clone(), second)
        })
    }

    /// What the open Data table says over its rows.
    fn table_notes(&self) -> Vec<String> {
        self.of(LiveDashboard::chart_inspector_notes)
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

/// What This Mac says of the fact `name`.
fn fact_said(page: &LiveDashboard, name: &str) -> serde_json::Value {
    let report = page.board_report();
    let mut facts = report["this_mac"].as_array().unwrap().iter();
    facts.find(|fact| fact["name"] == name).unwrap()["reading"].clone()
}

/// `value` to three digits after the point, which the sums of a mean do not all share.
fn rounded(value: f64) -> f64 {
    (value * 1e3).round() / 1e3
}

#[gpui::test]
fn a_range_of_an_hour_let_go_draws_its_ten_seconds_and_no_other_does(cx: &mut TestAppContext) {
    // Goal: a chart past its first day draws the averages it has, and one that begins with the
    // first hour still held keeps every second. Either way a second of a memory warning shows.
    // Method: show the minute let go, the one after it, whose plots draw from seconds before it
    // too, and both.
    let cases = [
        (FIRST..NEXT_HOUR, Level::TenSeconds, 6, "10 s averages"),
        (FIRST..NEXT_HOUR - 3, Level::TenSeconds, 5, "10 s averages"),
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
        let memory = page.of(|page| chart_said(page, "board-memory"));
        let pressure = serde_json::json!({"label": "Pressure", "reading": "warning"});
        assert_eq!(memory["facts"].as_array().unwrap().last(), Some(&pressure));
        page.close();
    }
}

#[gpui::test]
fn a_second_held_in_an_hour_let_go_shows_the_averages_of_its_ten(cx: &mut TestAppContext) {
    // Goal: the page never gives an average as what one second read, nor nothing for a second it
    // has an average of, whatever the charts beside it draw, and it names the worst state of the
    // ten, since states have no average.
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
                    Some(45.0)
                );
                let table = page.files_board_table().unwrap();
                assert_eq!(
                    (table.second, &table.span),
                    (Some(target.second), &Some(span.clone()))
                );
                let used = table.apps.iter();
                let used = used.map(|app| app.processor_percent.map(rounded));
                assert_eq!(used.collect::<Vec<_>>(), [Some(45.0)]);
                let note = format!("10 s averages, {}", board_span_text(&span));
                assert_eq!(page.board_table_note(), note);
                assert_eq!(fact_said(page, "Memory pressure"), "warning");
                assert_eq!(fact_said(page, "Thermal state"), "fair");
            });
        }
        page.close();
    }
}

#[gpui::test]
fn a_highest_held_in_an_hour_let_go_stands_beside_the_average_of_its_ten(cx: &mut TestAppContext) {
    // Goal: a user who picks a line's highest reading finds that reading on the page, and not only
    // the average of the ten seconds it is in.
    // Method: hold the ninety percent the last of ten seconds read, of the whole Mac and then with
    // Steady singled out, and read the heading of the processor.
    let span = FIRST + 20..FIRST + 30;
    let mut page = Page::over(cx, "let-go-hold-highest", FIRST..NEXT_HOUR);
    let app = page.of(|page| page.files_board_table().unwrap().apps[0].key.clone());
    page.hold(Target::of_second(span.end - 1));
    let heading = |page: &Page| page.of(|page| chart_said(page, "board-cpu")["reading"].clone());

    let whole = heading(&page);
    page.page.update(&mut page.context, |page, cx| {
        page.board_single(app, cx);
    });
    page.context.run_until_parked();
    let singled = heading(&page);

    let (when, read_at) = (board_span_text(&span), clock(span.end - 1, true));
    let said = format!("45% on average, {when}, 90% at {read_at}");
    assert_eq!([whole, singled], [said.clone(), said]);
    page.close();
}

#[gpui::test]
fn a_highest_that_says_what_its_average_does_is_said_once(cx: &mut TestAppContext) {
    // Goal: a graph of what stood still over the ten seconds held gives one number, not two.
    // Method: hold a second of the minute let go, in which the one fan never changed its speed.
    let mut page = Page::over(cx, "let-go-hold-steady", FIRST..NEXT_HOUR);
    page.hold(Target::of_second(FIRST + 27));

    let fans = page.of(|page| chart_said(page, "board-fans")["reading"].clone());

    assert_eq!(fans, "1,350 rpm");
    page.close();
}

#[gpui::test]
fn a_few_seconds_let_go_are_pointed_at_over_the_ten_they_are_in(cx: &mut TestAppContext) {
    // Goal: a zoom so short that the ten seconds drawn for it are mostly outside it still tells
    // what they averaged under the pointer.
    // Method: show five seconds of the minute let go while the recording goes on, point at one of
    // them, and read what the table lists.
    let mut page = Page::over(cx, "let-go-zoom", FIRST..NEXT_HOUR);
    page.recording_goes_on();
    (page.page).update(&mut page.context, |page, cx| {
        page.show_seconds(FIRST + 20, 5, cx);
    });
    page.context.run_until_parked();

    page.point_at("board-cpu", FIRST + 22);

    let (second, span, used) = page.of(|page| {
        let table = page.files_board_table().unwrap();
        let used = table.apps.iter();
        let used = used.map(|app| app.processor_percent.map(rounded));
        (table.second, table.span.clone(), used.collect::<Vec<_>>())
    });
    assert_eq!(second, Some(FIRST + 22));
    assert_eq!(span, Some(FIRST + 20..FIRST + 30));
    assert_eq!(used, [Some(45.0)]);
    page.close();
}

#[gpui::test]
fn the_processes_of_an_hour_let_go_say_that_they_are_kept_for_a_day(cx: &mut TestAppContext) {
    // Goal: a list with no process says why, and one of part of a range says of which part.
    // Method: list the processes of the minute let go, of a second of it, and of both minutes.
    let kept = NEXT_HOUR..NEXT_HOUR + 60;
    let mut page = Page::over(cx, "let-go-processes", FIRST..NEXT_HOUR);

    let (names, notice, _) = page.processes();
    assert_eq!((names, notice.as_deref()), (vec![], Some(PROCESSES_LET_GO)));
    page.hold(Target::of_second(FIRST + 27));
    let (names, notice, note) = page.processes();
    assert_eq!((names, notice.as_deref()), (vec![], Some(PROCESSES_LET_GO)));
    assert_eq!(note, format!("at {}", clock_on_day(FIRST + 27)));
    page.close();

    let mut page = Page::over(cx, "let-go-processes-part", FIRST..NEXT_HOUR + 60);
    let (names, notice, note) = page.processes();
    assert_eq!(
        (names, notice),
        (vec!["steady".into(), "Search".into()], None)
    );
    assert_eq!(note, format!("averages, {}", board_span_text(&kept)));
    page.close();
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

#[gpui::test]
fn a_range_that_cuts_the_tens_it_ends_in_misses_no_reading(cx: &mut TestAppContext) {
    // Goal: seconds that the recording keeps only together with others outside the range are not
    // told as ones nobody recorded.
    // Method: show a minute let go from within its first ten seconds to within its last, and read
    // what the Simple page says of it.
    let page = Page::of_route(cx, SIMPLE_ROUTE, "let-go-cut", FIRST + 3..NEXT_HOUR - 4);

    let (cut, said) = page.of(|page| {
        let said = page.simple_spoken().unwrap().lines.concat().join(" ");
        (page.files_board_seconds_cut(), said)
    });

    assert_eq!(cut, 7 + 6);
    assert!(!said.contains("no reading"), "{said}");
    page.close();
}

#[gpui::test]
fn who_started_what_ran_in_an_hour_let_go_is_said_to_be_gone(cx: &mut TestAppContext) {
    // Goal: Where it went never splits a time by the part of it whose starters are left.
    // Method: ask who started what ran over the minute let go, a second of it, both minutes and
    // the one kept.
    let mut page = Page::of_route(cx, SIMPLE_ROUTE, "let-go-started", FIRST..NEXT_HOUR);
    page.page.update(&mut page.context, |page, cx| {
        page.flow_by_pick(FlowBy::Starter, cx);
    });
    page.context.run_until_parked();
    let said = |page: &Page| page.of(|page| page.flow_started_notice(Part::Processor));

    assert_eq!(said(&page), Some(STARTERS_LET_GO));
    page.hold(Target::of_second(FIRST + 27));
    assert_eq!(said(&page), Some(STARTERS_LET_GO));
    page.show(FIRST..NEXT_HOUR + 60);
    assert_eq!(said(&page), Some(STARTERS_LET_GO));
    page.show(NEXT_HOUR..NEXT_HOUR + 60);
    assert_eq!(said(&page), None);
    page.close();
}

#[gpui::test]
fn an_app_opened_in_an_hour_let_go_says_why_it_lists_no_process(cx: &mut TestAppContext) {
    // Goal: an opened program never stands over nothing, and one whose processes are kept for part
    // of the range says from when, since its own reading is of all of it.
    // Method: open Steady and its one program over the minute let go and over both minutes.
    let since = processes_kept_since(NEXT_HOUR);
    let cases = [
        (FIRST..NEXT_HOUR, vec![PROCESSES_LET_GO]),
        (FIRST..NEXT_HOUR + 60, vec!["PID 100", &since]),
    ];

    for (index, (seconds, under)) in cases.into_iter().enumerate() {
        let mut page = Page::over(cx, &format!("let-go-opened-{index}"), seconds);
        let app = page.of(|page| page.files_board_table().unwrap().apps[0].key.clone());
        page.page.update(&mut page.context, |page, cx| {
            let program = Opened::Program {
                app: Some(app.clone()),
                executable: b"steady".to_vec(),
            };
            page.board_open(&Opened::App(app), cx);
            page.board_open(&program, cx);
        });
        page.context.run_until_parked();

        let names = page.of(LiveDashboard::board_table_names);
        let under = under.into_iter().map(|name| format!("- - {name}"));
        let expected = ["Steady".into(), "- steady".into()];
        assert_eq!(names, expected.into_iter().chain(under).collect::<Vec<_>>());
        page.close();
    }
}

#[gpui::test]
fn what_ten_seconds_leave_out_says_that_it_is_kept_for_a_day(cx: &mut TestAppContext) {
    // Goal: a graph of what the averages keep nothing of never says that the Mac did none of it,
    // and one they do keep draws on.
    // Method: list the processes of the minute kept for Steady's, show page faults by App, wakeups
    // by App and the sensors over the minute let go, then follow that process there and over both.
    let described = serde_json::json!({
        "graphs": [
            {"id": "faults", "title": "Page faults", "reading": "faults", "by": "app"},
            {"id": "wakeups", "title": "Idle wakeups", "reading": "idle_wakeups", "by": "app"},
        ],
        "modules": [
            {"show": "faults", "column": 0, "row": 0, "columns": 6, "rows": 4},
            {"show": "wakeups", "column": 6, "row": 0, "columns": 6, "rows": 4},
            {"show": "sensors", "column": 0, "row": 4, "columns": 12, "rows": 4},
        ],
    });
    let nothing = serde_json::Value::Null;
    let mut page = Page::over(cx, "let-go-notices", NEXT_HOUR..NEXT_HOUR + 60);
    page.processes();
    let process = page.of(|page| {
        let table = page.files_board_table().unwrap();
        table.owners(TableList::Processes).unwrap()[0].key.clone()
    });

    page.page.update(&mut page.context, |page, cx| {
        page.board_show(Dashboard::described(&described.to_string()).unwrap(), cx);
    });
    page.show(FIRST..NEXT_HOUR);
    page.of(|page| {
        assert_eq!(chart_said(page, "faults")["notice"], SPLIT_LET_GO);
        assert_eq!(chart_said(page, "wakeups")["notice"], nothing);
        assert_eq!(page.board_report()["sensors"]["detail"], SENSORS_LET_GO);
    });

    page.page.update(&mut page.context, |page, cx| {
        page.board_single(process, cx);
    });
    page.context.run_until_parked();
    page.of(|page| assert_eq!(chart_said(page, "wakeups")["notice"], PROCESSES_LET_GO));

    page.show(FIRST..NEXT_HOUR + 60);
    page.of(|page| assert_eq!(chart_said(page, "wakeups")["notice"], nothing));
    page.close();
}

#[gpui::test]
fn a_graph_of_one_process_says_from_when_it_is_kept(cx: &mut TestAppContext) {
    // Goal: a graph with a hole where the recording let go of what it draws says so beside its
    // title and at the pointer, rather than that nothing was read or ran there.
    // Method: single out Steady's process over both minutes, read its graph, then point at a
    // second let go and at one kept, and read the graph over the minute let go alone.
    let mut page = Page::over(cx, "let-go-since", NEXT_HOUR..NEXT_HOUR + 60);
    page.processes();
    let process = page.of(|page| {
        let table = page.files_board_table().unwrap();
        table.owners(TableList::Processes).unwrap()[0].key.clone()
    });
    page.page.update(&mut page.context, |page, cx| {
        page.board_single(process, cx);
    });
    page.show(FIRST..NEXT_HOUR + 60);
    let said = |page: &Page| {
        page.of(|page| {
            let chart = chart_said(page, "board-cpu");
            [chart["reading"].clone(), chart["kept"].clone()]
        })
    };
    let kept = serde_json::json!(Kept::Since(NEXT_HOUR).beside_title());

    let over_both = said(&page);
    let gone_note = page.point_at("board-cpu", FIRST + 27);
    let at_gone = said(&page);
    let kept_note = page.point_at("board-cpu", NEXT_HOUR + 27);
    let at_kept = said(&page);
    page.show(FIRST..NEXT_HOUR);
    let over_gone = said(&page);

    let average = "45% on average".into();
    assert_eq!(over_both, [average, kept.clone()]);
    assert_eq!(at_gone, [SPLIT_LET_GO.into(), kept.clone()]);
    assert!(gone_note);
    let span = board_span_text(&(NEXT_HOUR + 20..NEXT_HOUR + 30));
    let at = format!("45% on average, {span}");
    assert_eq!(at_kept, [at.into(), kept]);
    assert!(!kept_note);
    assert_eq!(
        over_gone,
        [serde_json::Value::Null, serde_json::Value::Null]
    );
    page.close();
}

#[gpui::test]
fn a_search_past_the_first_day_says_how_far_back_processes_go(cx: &mut TestAppContext) {
    // Goal: a user who looks for a process never reads that none ran where the recording no longer
    // says.
    // Method: open the search over the minute let go, over both minutes, over the one kept and at a
    // second let go.
    let since = processes_kept_since(NEXT_HOUR);
    let cases = [
        (FIRST..NEXT_HOUR, PROCESSES_LET_GO.into()),
        (FIRST..NEXT_HOUR + 60, format!("1 process. {since}.")),
        (NEXT_HOUR..NEXT_HOUR + 60, "1 process".into()),
    ];
    for (index, (seconds, caption)) in cases.into_iter().enumerate() {
        let mut page = Page::over(cx, &format!("let-go-search-{index}"), seconds);
        assert_eq!(page.searched()["caption"], caption);
        page.close();
    }

    let mut page = Page::over(cx, "let-go-search-held", FIRST..NEXT_HOUR);
    page.hold(Target::of_second(FIRST + 27));
    let notice = "Single processes are kept for one day. Go back to pick a later second.";
    assert_eq!(page.searched()["notice"], notice);
    page.close();
}

#[gpui::test]
fn the_data_table_names_an_app_s_highest_second_past_its_first_day(cx: &mut TestAppContext) {
    // Goal: an App's highest second stays findable once the seconds are let go, as the whole Mac's
    // does.
    // Method: open the Data table of the processor by App over fifty seconds let go and over fifty
    // kept, whose highest is each tenth, and read the row of Steady and of the whole Mac.
    for (index, first) in [FIRST + 10, NEXT_HOUR].into_iter().enumerate() {
        let mut page = Page::over(cx, &format!("let-go-data-{index}"), first..first + 50);

        page.open_table("board-cpu");

        let tenth = ("90%".to_owned(), Some(first + 9));
        assert_eq!(page.table_highest("Steady"), tenth);
        assert_eq!(page.table_highest("Whole Mac"), tenth);
        assert_eq!(page.table_notes(), Vec::<String>::new());
        page.close();
    }
}

#[gpui::test]
fn the_data_table_says_that_the_highest_of_apps_together_is_kept_for_a_day(
    cx: &mut TestAppContext,
) {
    // Goal: a row that adds several Apps up has no highest among their averages, and says so rather
    // than send the user to zoom for it.
    // Method: open the Data table of a graph by App that does not draw the whole Mac over the
    // minute let go and over the one kept, and read the row of all Apps.
    let mut page = Page::over(cx, "let-go-data-apps", FIRST..NEXT_HOUR);
    page.show_apps_alone();

    page.open_table("used");
    let let_go = (page.table_highest("All apps"), page.table_notes());
    page.show(NEXT_HOUR..NEXT_HOUR + 60);
    let kept = (page.table_highest("All apps"), page.table_notes());

    let said = vec![HIGHEST_LET_GO.to_owned()];
    assert_eq!(let_go, (("Not kept".to_owned(), None), said));
    assert_eq!(kept, (("90%".to_owned(), Some(NEXT_HOUR + 9)), vec![]));
    page.close();
}

#[gpui::test]
fn the_data_table_finds_the_highest_over_most_of_an_hour_past_its_first_day(
    cx: &mut TestAppContext,
) {
    // Goal: a range whose graphs draw ten seconds a point whether or not its seconds have gone
    // never names the highest of the seconds left as that of all of it.
    // Method: over forty minutes that end with the minute let go, and over forty that end with the
    // one kept, in which Steady reads as much, open the Data table of a graph by App. A run's
    // first tick has no rate, so what its first ten seconds read at most is a least.
    let mut page = Page::over(cx, "let-go-forty", NEXT_HOUR - 2_400..NEXT_HOUR);
    page.show_apps_alone();
    page.open_table("used");
    let read = |page: &Page| {
        let highest = ["Steady", "All apps"].map(|name| page.table_highest(name));
        (highest, page.table_notes())
    };

    let gone = read(&page);
    page.show(NEXT_HOUR + 60 - 2_400..NEXT_HOUR + 60);
    let reaching_past = read(&page);

    let steady = ("≥ 90%".to_owned(), Some(FIRST + 9));
    let together = ("Not kept".to_owned(), None);
    let said = vec![HIGHEST_LET_GO.to_owned()];
    assert_eq!(gone, ([steady, together], said));
    assert_eq!(reaching_past, gone);
    page.close();
}

#[gpui::test]
fn the_ends_of_a_range_past_its_first_day_count_toward_its_highest(cx: &mut TestAppContext) {
    // Goal: a range that starts or ends within ten seconds the recording keeps together names no
    // lower or later second as its highest, and none outside it.
    // Method: over the minute let go from its fourteenth second on, open the Data table of the
    // processor, whose load peaks as each ten seconds end, then those of what peaks as they begin.
    let mut page = Page::over(cx, "let-go-ends", FIRST + 13..FIRST + 53);

    let first_peak = ("90%".to_owned(), Some(FIRST + 19));
    assert_eq!(page.highest_of("board-cpu", "Steady"), first_peak);
    assert_eq!(page.highest_of("board-cpu", "Whole Mac"), first_peak);

    let (_, written) = page.highest_of("board-disk", "Steady");
    let (_, graphics) = page.highest_of("board-temperature", "Graphics");
    assert_eq!([written, graphics], [Some(FIRST + 20); 2]);
    page.close();
}

#[gpui::test]
fn the_card_at_the_pointer_has_room_for_the_day_beside_the_unit(cx: &mut TestAppContext) {
    // Goal: past the first day the card at the pointer says which ten seconds of which day it is
    // of, on one line, and its unit neither runs into that nor out of the card.
    // Method: point at a second let go, then find where the card, its time and its unit stand.
    let mut page = Page::over(cx, "let-go-card", FIRST..NEXT_HOUR);

    page.point_at("board-cpu", FIRST + 27);

    let placed = ["", "-when", "-unit"].map(|part| {
        let selector = format!("chart-tooltip{part}:board-cpu");
        page.context.debug_bounds(selector.leak()).unwrap()
    });
    let [card, when, unit] = placed;
    assert!(
        when.size.height < unit.size.height * 1.5,
        "{when:?} {unit:?}"
    );
    assert!(when.right() + px(10.0) <= unit.left(), "{when:?} {unit:?}");
    assert!(unit.right() + px(10.0) <= card.right(), "{unit:?} {card:?}");
    page.close();
}

#[gpui::test]
fn the_data_table_never_sends_the_user_to_zoom_for_what_has_gone(cx: &mut TestAppContext) {
    // Goal: a long range says that zooming finds the highest of what adds Apps up only where it
    // does, which is not past the recording's first day.
    // Method: open the Data table of a graph by App over two hours that end with the minute let
    // go, and over those that end with the one kept.
    let mut page = Page::over(cx, "let-go-long", NEXT_HOUR - 7_200..NEXT_HOUR);
    page.show_apps_alone();
    page.open_table("used");
    let gone = (page.table_highest("All apps"), page.table_notes());

    page.show(NEXT_HOUR + 60 - 7_200..NEXT_HOUR + 60);
    let kept = (page.table_highest("All apps"), page.table_notes());

    let said = vec![HIGHEST_LET_GO.to_owned()];
    assert_eq!(gone, (("Not kept".to_owned(), None), said));
    let zoom = "Zoom to an hour or less to find the highest of every row.";
    let said = vec![zoom.to_owned()];
    assert_eq!(kept, (("Not looked up".to_owned(), None), said));
    page.close();
}

#[gpui::test]
fn a_few_seconds_of_an_hour_let_go_show_the_ten_that_hold_them(cx: &mut TestAppContext) {
    // Goal: a range that holds no whole ten seconds never says that nothing was read, since the
    // recording keeps what the ten averaged.
    // Method: show six seconds within ten of the minute let go, record another second meanwhile,
    // and show twelve that reach into the next ten.
    let mut page = Page::over(cx, "let-go-short", FIRST + 33..FIRST + 39);
    let said = |page: &Page| {
        page.of(|page| {
            let window = page.view_window().unwrap();
            let chart = chart_said(page, "board-cpu");
            let shown = window.first - FIRST..window.first + window.span - FIRST;
            (shown, chart["reading"].clone(), chart["notice"].clone())
        })
    };

    let within = said(&page);
    page.recording_goes_on();
    let later = said(&page);
    page.show(FIRST + 33..FIRST + 45);
    let across = said(&page);

    let average = serde_json::json!("45% on average");
    let nothing = serde_json::Value::Null;
    assert_eq!(within, (30..40, average.clone(), nothing.clone()));
    assert_eq!(later, within);
    assert_eq!(across, (30..50, average, nothing));
    page.close();
}

#[gpui::test]
fn a_second_picked_in_the_ten_around_a_range_leaves_it(cx: &mut TestAppContext) {
    // Goal: two quick picks on charts that show the ten seconds around a range never read as a pick
    // on the charts of another one, which would lose the range the user asked for.
    // Method: show six seconds within ten of the minute let go, pick one of the six and one of the
    // ten before the first is read, and read the range.
    let mut page = Page::over(cx, "let-go-picked", FIRST + 33..FIRST + 39);

    page.context.executor().set_block_on_ticks(0..=0);
    page.page.update(&mut page.context, |page, cx| {
        page.pin_second(FIRST + 35, cx);
    });
    page.hold(Target::of_second(FIRST + 31));

    let asked = time_range::Range::Between {
        first: FIRST + 33,
        last: FIRST + 38,
    };
    let shown = page.of(|page| (page.range, page.pinned_second()));
    assert_eq!(shown, (asked, Some(FIRST + 31)));
    page.close();
}

#[gpui::test]
fn an_arrow_steps_to_every_ten_around_a_range(cx: &mut TestAppContext) {
    // Goal: the arrows reach every point the charts show, of which a few seconds let go have the
    // tens around them.
    // Method: show ten seconds over the halves of two tens of the minute let go, which hold the
    // last, and step left.
    let mut page = Page::over(cx, "let-go-stepped", FIRST + 35..FIRST + 45);

    page.page
        .update(&mut page.context, |page, cx| page.chart_step(-1, cx));
    page.context.run_until_parked();

    assert_eq!(page.of(LiveDashboard::pinned_second), Some(FIRST + 34));
    page.close();
}
