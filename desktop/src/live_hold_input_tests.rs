//! Holding a second of the live Mac with a click, which keeps every chart as it was drawn at
//! the click and shows the held second's readings until the user lets go.

use std::path::PathBuf;

use gpui::{Modifiers, MouseButton, TestAppContext, px};

use model::programs::Program;
use num_traits::ToPrimitive;
use recording_files::lifecycle::{
    Build, BuildRequest, Outcome, Recording, Run, Sealer, Shared, no_steps,
};
use recording_files::period::LeftOut;
use recording_files::retention::ClockReading;
use recording_files::second::{
    Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, USER_NS, Usage,
};

use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit};
use crate::chart_axes::TimeWindow;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_plot::time::Axis;
use crate::live_projection::files_projection::tests::{appender_start, files_value, tick_at};
use crate::time_range::Range;

const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;

/// The Apps a hold's recording may run, each by its executable and its bundle, one process each.
const APPS: [(&[u8], &[u8]); 9] = [
    (b"a", b"/Applications/A.app"),
    (b"b", b"/Applications/B.app"),
    (b"c", b"/Applications/C.app"),
    (b"d", b"/Applications/D.app"),
    (b"e", b"/Applications/E.app"),
    (b"f", b"/Applications/F.app"),
    (b"g", b"/Applications/G.app"),
    (b"h", b"/Applications/H.app"),
    (b"brief", b"/Applications/Brief.app"),
];

/// What one second of a hold's recording reads: both CPUs busy `cpu_percent` of their ticks, App
/// memory of `app_memory_gib`, the memory pressure `pressure`, 0 normal to 2 critical, and the
/// CPU time each App of `APPS` spent in the second, in milliseconds, none where it did not run.
#[derive(Clone, Copy)]
struct Reading {
    cpu_percent: i64,
    app_memory_gib: i64,
    pressure: i64,
    apps_cpu_ms: [Option<i64>; APPS.len()],
}

/// A second of 10% CPU, 4 GiB of App memory at normal pressure, and the three Apps at half, a
/// quarter and an eighth of a core.
const STEADY: Reading = Reading {
    cpu_percent: 10,
    app_memory_gib: 4,
    pressure: 0,
    apps_cpu_ms: [
        Some(500),
        Some(250),
        Some(125),
        None,
        None,
        None,
        None,
        None,
        None,
    ],
};

/// `STEADY` with the CPUs at 60%, the memory pressure at warning and A at nine tenths of a core.
const BUSY: Reading = Reading {
    cpu_percent: 60,
    pressure: 1,
    apps_cpu_ms: [
        Some(900),
        Some(250),
        Some(125),
        None,
        None,
        None,
        None,
        None,
        None,
    ],
    ..STEADY
};

/// The plot the tests place behind the dialog.
const PLOT_BEHIND: &str = "board-disk-plot";

/// The second the tests hold, ten seconds before the newest second the recordings hold.
const HELD: u64 = OPENED_SECOND - 11;

/// Twenty seconds of `STEADY` ending the second before the window opens, `BUSY` at `HELD`.
fn busy_at_held() -> Vec<(u64, Reading)> {
    steady_with(20, &[(HELD, BUSY)])
}

/// Opens the window on page `route` over run 1's ticks of `readings`, each a wall second and
/// what it read, in a window tall enough to draw every chart.
fn open_over_readings(
    cx: &mut TestAppContext,
    route: &str,
    readings: &[(u64, Reading)],
) -> InputHarness {
    let recording = InputHarness::recording();
    append_readings(&Recording::open(&recording).unwrap(), [1; 16], readings);

    open_over_drawn(cx, route, recording)
}

/// Seals the minutes the runs of `recording` left open, as the recording process does when it
/// starts again as run 2 at `now`.
fn seal_left_open(recording: &Recording, now: &ClockReading) {
    let run = Run {
        identity: [2; 16],
        boot: 1,
        shared: Shared::new(),
    };

    Sealer::start(recording, run, NoHourEnded, now, &mut no_steps).unwrap();
}

/// The builder of a recording none of whose hours has ended, so it is never asked to build.
struct NoHourEnded;

impl Build for NoHourEnded {
    fn build(
        &mut self,
        _recording: &std::path::Path,
        _request: &BuildRequest<'_>,
    ) -> std::io::Result<Option<LeftOut>> {
        unreachable!("no hour of the recording has ended")
    }
}

/// Opens the window on page `route` over `recording`, tall enough to draw every chart.
fn open_over_drawn(cx: &mut TestAppContext, route: &str, recording: PathBuf) -> InputHarness {
    let mut harness = InputHarness::open_over(cx, route, recording);
    harness.driver.resize_window(1536.0, 2600.0);
    harness.driver.draw_next_frame();
    harness
}

/// Appends a tick of run `run` for each of `readings`, a wall second and what it read.
fn append_readings(recording: &Recording, run: [u8; 16], readings: &[(u64, Reading)]) {
    let mut appender = appender_start(recording, run);
    let mut second = Second::new();

    for (tick, &(wall_second, reading)) in (0..).zip(readings) {
        tick_at(&mut second, wall_second, tick);
        reading_write(&mut second, reading);
        let outcome = appender.append(&second, |program| {
            let (executable_name, app_path) = APPS[usize::try_from(program).unwrap()];
            Program {
                executable_name,
                app_path: Some(app_path),
            }
        });
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// Writes what `reading` reads into `second`, whose tick is set.
fn reading_write(second: &mut Second, reading: Reading) {
    const GIBIBYTE: i64 = 1 << 30;
    let busy = reading.cpu_percent;
    for cpu in 0..2 {
        second.machine.extend([
            files_value("cpu_user_ticks", cpu, busy.to_f64().unwrap()),
            files_value("cpu_system_ticks", cpu, 0.0),
            files_value("cpu_nice_ticks", cpu, 0.0),
            files_value("cpu_idle_ticks", cpu, (100 - busy).to_f64().unwrap()),
        ]);
    }
    let memory = [
        ("memory_total_bytes", 32 * GIBIBYTE),
        ("memory_wired_bytes", 2 * GIBIBYTE),
        ("memory_compressed_bytes", GIBIBYTE),
        ("memory_anonymous_bytes", reading.app_memory_gib * GIBIBYTE),
        ("memory_purgeable_bytes", 0),
        ("memory_file_backed_bytes", GIBIBYTE),
        ("memory_pressure", reading.pressure),
    ];
    for (name, value) in memory {
        second
            .machine
            .push(files_value(name, 0, value.to_f64().unwrap()));
    }
    second.machine.sort_by_key(|value| value.series);
    let running = (0..)
        .zip(reading.apps_cpu_ms)
        .filter_map(|(program, milliseconds)| {
            milliseconds.map(|milliseconds| (program, milliseconds))
        });
    for (program, milliseconds) in running {
        let mut readings = [0; PROCESS_READINGS];
        readings[USER_NS] = milliseconds * 1_000_000;
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: 100 + i32::try_from(program).unwrap(),
                unique_id: 100 + u64::from(program),
                pid_version: 0,
                start_awake_ns: 0,
            },
            program,
            usage: Usage::read(readings),
            attribution: Attribution::App,
        });
    }
}

#[gpui::test]
fn leaving_a_chart_after_a_click_shows_the_held_second_everywhere(cx: &mut TestAppContext) {
    // Goal: once the pointer leaves the charts, the page shows the second a click held, though
    // a hover of another second came between: the charts' readings, the readouts and the table of
    // Apps, rather than the newest second they showed before the click.
    // Method: on Everything over twenty seconds whose held second reads busier than the others,
    // hover and click the held second on the processor chart, hover the second before the
    // newest, leave for the bar, then read the second each chart shows, what the chart by
    // App reads, the memory pressure readout and the second the table of Apps reads.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness.driver.hover_second_on("board-cpu-plot", HELD);
    let held = harness.driver.cpu_apps_value();
    harness.driver.click_second_on("board-cpu-plot", HELD);
    harness
        .driver
        .hover_second_on("board-cpu-plot", OPENED_SECOND - 2);

    harness.driver.leave_plot("board-cpu-plot", PlotExit::Bar);
    harness.driver.context.run_until_parked();

    assert_eq!(harness.driver.pinned_second(), Some(HELD));
    let shown = ["board-cpu", "board-memory"]
        .map(|panel| harness.driver.chart_accessibility_reading(panel).0);
    assert_eq!(shown, [Some(HELD); 2]);
    assert_eq!(harness.driver.cpu_apps_value(), held);
    assert!(
        harness
            .driver
            .reading_is_visible("board-fact:Pressure:warning")
    );
    assert_eq!(harness.driver.ranked_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_step_past_the_first_second_of_a_held_window_stays_at_that_second(cx: &mut TestAppContext) {
    // Goal: a keyboard step while a second is held stops at the first second of the window the
    // charts were drawn in, as a hover does, and leaves that window as it was.
    // Method: on Everything, click the second after the first of the window its charts show on the
    // CPU chart by App, step a second left on that chart and then another, then read the second
    // the page shows and the window.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    let drawn = harness.driver.view_window().unwrap();
    harness
        .driver
        .hover_second_on("board-cpu-plot", drawn.first + 1);
    harness
        .driver
        .click_second_on("board-cpu-plot", drawn.first + 1);
    harness.driver.leave_plot("board-cpu-plot", PlotExit::Top);
    harness.driver.step_left();

    harness.driver.press("left");

    assert_eq!(harness.driver.shown_reading_second(), Some(drawn.first));
    assert_eq!(harness.driver.view_window(), Some(drawn));
    harness.teardown();
}

#[gpui::test]
fn a_click_at_the_left_edge_of_moving_charts_leaves_them_where_they_are(cx: &mut TestAppContext) {
    // Goal: a second the charts still show is held where it stands, also one before the window
    // that ends at the newest second, since charts that follow the clock trail it.
    // Method: on Everything at one minute as its charts glide, click the oldest second the CPU
    // chart shows, then read the second held, the window, and where the chart stands.
    let mut harness = InputHarness::setup_gliding(cx, EVERYTHING_ROUTE);
    harness.driver.show_range(Range::minutes(1));
    let oldest = harness.driver.chart_second(0.0);
    assert!(oldest < harness.driver.view_window().unwrap().first);
    let stood = harness.driver.chart_axis();

    harness.driver.click_left_edge();

    assert_eq!(harness.driver.pinned_second(), Some(oldest));
    let window = TimeWindow {
        first: oldest,
        span: 60,
    };
    assert_eq!(harness.driver.view_window(), Some(window));
    assert_eq!(harness.driver.chart_axis(), stood);
    harness.teardown();
}

#[gpui::test]
fn a_click_at_the_left_edge_during_a_hold_leaves_the_charts_where_they_are(
    cx: &mut TestAppContext,
) {
    // Goal: the window keeps the second held where the click that picks it follows another, or a
    // pause on the newest second, so that the arrow keys step on from it.
    // Method: on Everything at one minute as its charts glide, pause, click the oldest second the
    // CPU chart shows, and step a second right.
    let mut harness = InputHarness::setup_gliding(cx, EVERYTHING_ROUTE);
    harness.driver.show_range(Range::minutes(1));
    let oldest = harness.driver.chart_second(0.0);
    let driver = &mut harness.driver;
    driver
        .view
        .update(&mut driver.context, LiveDashboard::pause);
    let stood = driver.chart_axis();

    driver.click_left_edge();
    let held = driver.pinned_second();
    driver.press("right");

    assert_eq!(held, Some(oldest));
    assert_eq!(driver.pinned_second(), Some(oldest + 1));
    assert_eq!(driver.view_window().unwrap().first, oldest);
    assert_eq!(driver.chart_axis(), stood);
    harness.teardown();
}

#[gpui::test]
fn charts_kept_for_a_pick_stay_where_they_are(cx: &mut TestAppContext) {
    // Goal: charts that stay because the user picked a second on them, though another range was
    // asked for, keep the seconds they show at that pick and at the next click.
    // Method: on Everything at one minute as its charts glide, ask for a range that ends before
    // them and pick a second on them before it is read, then click their left edge.
    let mut harness = InputHarness::setup_gliding(cx, EVERYTHING_ROUTE);
    harness.driver.show_range(Range::minutes(1));
    let driver = &mut harness.driver;
    let drawn = TimeWindow {
        first: driver.chart_second(0.0),
        span: 60,
    };
    let stood = driver.chart_axis();
    let earlier = Range::Between {
        first: drawn.first - 300,
        last: drawn.first - 100,
    };
    driver.view.update(&mut driver.context, |page, cx| {
        page.set_range(earlier, cx);
        page.pin_second(drawn.first + 30, cx);
    });
    driver.context.run_until_parked();
    assert_eq!(driver.view_window(), Some(drawn));
    assert!((driver.chart_axis().right - stood.right).abs() < 1.0);

    driver.click_left_edge();

    assert_eq!(driver.pinned_second(), Some(drawn.first));
    assert_eq!(driver.view_window(), Some(drawn));
    harness.teardown();
}

#[gpui::test]
fn a_stretch_picked_beside_the_newest_seconds_is_drawn_where_it_lies(cx: &mut TestAppContext) {
    // Goal: the charts show the seconds the range names, and a click on them holds one of those,
    // also where the stretch is as long as the live range before it and ends seconds from now.
    // Method: on Everything as its charts glide over ten seconds, show the ten that ended one
    // before the newest, and click the charts' left edge.
    let mut harness = InputHarness::setup_gliding(cx, EVERYTHING_ROUTE);
    harness.driver.show_range(Range::Last(10));
    let newest = harness.driver.view_window().unwrap();
    let stretch = Range::Between {
        first: newest.first - 1,
        last: newest.first + 8,
    };

    harness.driver.show_range(stretch);
    let shown = [0.0, 1.0].map(|fraction| harness.driver.chart_second(fraction));
    harness.driver.click_left_edge();

    assert_eq!(shown, [newest.first - 1, newest.first + 8]);
    assert_eq!(harness.driver.pinned_second(), Some(newest.first - 1));
    harness.teardown();
}

#[gpui::test]
fn a_click_inside_a_window_laid_around_the_held_second_keeps_that_window(cx: &mut TestAppContext) {
    // Goal: a click while a second is held keeps the window the charts show, also where a range
    // picked while held laid the window around the held second, which the window ending at the
    // newest second would leave out. Method: over a run 1,800 seconds back and a recent run, at
    // the last hour on Everything, click a second of the older run on its CPU chart, pick the
    // last 5 minutes, click 100 seconds later inside the window that range shows, then read the
    // window.
    let held = OPENED_SECOND - 1_800;
    let mut harness = open_over_runs(cx, held);
    harness.driver.show_range(Range::minutes(60));
    harness.driver.hover_second_on("board-cpu-plot", held);
    harness.driver.click_second_on("board-cpu-plot", held);
    harness.driver.show_range(Range::minutes(5));
    let laid = TimeWindow {
        first: held - 149,
        span: 300,
    };
    assert_eq!(harness.driver.view_window(), Some(laid));
    harness.driver.hover_second_on("board-cpu-plot", held + 100);

    harness.driver.click_second_on("board-cpu-plot", held + 100);

    assert_eq!(harness.driver.view_window(), Some(laid));
    harness.teardown();
}

#[gpui::test]
fn a_range_picked_after_a_second_click_is_laid_against_the_second_held_last(
    cx: &mut TestAppContext,
) {
    // Goal: a range picked while a second is held is laid against the second held last, rather
    // than the second held before it. Method: over a run 1,800 seconds back and a recent run,
    // at the last hour on Everything, click a second of the older run on its CPU chart, then the
    // held second of the recent run, pick the last 5 minutes, then read the window.
    let older = OPENED_SECOND - 1_800;
    let mut harness = open_over_runs(cx, older);
    harness.driver.show_range(Range::minutes(60));
    harness.driver.hover_second_on("board-cpu-plot", older);
    harness.driver.click_second_on("board-cpu-plot", older);
    harness.driver.hover_second_on("board-cpu-plot", HELD);
    harness.driver.click_second_on("board-cpu-plot", HELD);

    harness.driver.show_range(Range::minutes(5));

    let window = harness.driver.view_window().unwrap();
    assert!(window.contains(HELD), "{window:?}");
    assert!(!window.contains(older), "{window:?}");
    harness.teardown();
}

#[gpui::test]
fn a_live_window_shown_before_the_next_tick_leaves_its_hover_behind(cx: &mut TestAppContext) {
    // Hide during a hover, append two seconds, then show before the timer can end the hover.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness.driver.hover_second_on("board-cpu-plot", HELD);
    assert_eq!(harness.driver.page_shown_second(), Some(HELD));

    let newest = harness.driver.show_before_next_tick(|_, _| {});

    assert_eq!(harness.driver.page_shown_second(), Some(newest));
    assert_eq!(harness.driver.ranked_second(), None);
    assert_eq!(harness.driver.shown_reading_second(), None);
    harness.teardown();
}

#[gpui::test]
fn a_pinned_window_shown_before_the_next_tick_returns_to_its_exact_reading(
    cx: &mut TestAppContext,
) {
    // Hold A's peak, point at the second before it and hide briefly while the live recording
    // grows.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness.driver.hold_maximum_of_app_a();
    let peak = harness.driver.cpu_reading_at(HELD);
    let drawn = harness.driver.view_window();
    harness.driver.hover_second_on("board-cpu-plot", HELD - 1);
    assert_eq!(harness.driver.page_shown_second(), Some(HELD - 1));

    harness
        .driver
        .show_before_next_tick(LiveDashboard::files_chart_wake);

    let target = harness
        .driver
        .view
        .read_with(&harness.driver.context, |page, _| {
            page.reading_target()
                .and_then(crate::live_hover::Target::name)
        });
    assert_eq!(target, Some(peak));
    assert_eq!(harness.driver.ranked_second(), Some(HELD));
    assert_eq!(harness.driver.view_window(), drawn);
    harness.teardown();
}

#[gpui::test]
fn a_live_window_that_cannot_refresh_on_show_draws_no_old_points(cx: &mut TestAppContext) {
    // Make the live recording unreachable during a hide and inspect the first plot on return.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    let recording = harness.driver.shown_recording();
    let moved = recording.with_extension("away");
    assert!(harness.driver.draws_cpu_points());
    harness.driver.hide_window();
    std::fs::rename(&recording, &moved).unwrap();

    harness.driver.show_window();

    std::fs::rename(moved, recording).unwrap();
    assert_eq!(harness.driver.page_shown_second(), None);
    assert!(!harness.driver.draws_cpu_points());
    harness.teardown();
}

#[gpui::test]
fn hiding_and_showing_the_window_over_a_hold_keeps_the_held_page(cx: &mut TestAppContext) {
    // Goal: a window macOS hides and shows again while a second is held keeps the held second
    // and the window its charts were drawn in, though the recording went on collecting.
    // Method: on Everything, click the held second on the processor chart, hide the window as
    // macOS does, append a newer second, show the window again, then read the second the page
    // holds, the window, the second the processor chart shows and the lines of the chart by App.
    let readings = busy_at_held();
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &readings);
    let drawn = harness.driver.view_window();
    let lines = harness.driver.chart_line_names("board-cpu");
    harness.driver.hover_second_on("board-cpu-plot", HELD);
    harness.driver.click_second_on("board-cpu-plot", HELD);

    harness.driver.hide_window();
    harness.driver.collect_later(&[STEADY]);
    harness.driver.show_window();

    assert_eq!(harness.driver.pinned_second(), Some(HELD));
    assert_eq!(harness.driver.view_window(), drawn);
    let (shown, _) = harness.driver.chart_accessibility_reading("board-cpu");
    assert_eq!(shown, Some(HELD));
    assert_eq!(harness.driver.chart_line_names("board-cpu"), lines);
    harness.teardown();
}

#[gpui::test]
fn closing_and_opening_the_window_over_a_hold_keeps_the_held_page(cx: &mut TestAppContext) {
    // Goal: a window closed and opened again while a second is held keeps the held second and
    // the window its charts were drawn in, as a window macOS hid and showed again does.
    // Method: on Everything, click the held second on the processor chart, close the window and
    // open it from what the app keeps of it, then read the second the page holds, the window,
    // the second the processor chart shows and the lines of the chart by App.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    let drawn = harness.driver.view_window();
    let lines = harness.driver.chart_line_names("board-cpu");
    harness.driver.hover_second_on("board-cpu-plot", HELD);
    harness.driver.click_second_on("board-cpu-plot", HELD);

    harness.driver.close_and_open_window(None);

    assert_eq!(harness.driver.pinned_second(), Some(HELD));
    assert_eq!(harness.driver.view_window(), drawn);
    let (shown, _) = harness.driver.chart_accessibility_reading("board-cpu");
    assert_eq!(shown, Some(HELD));
    assert_eq!(harness.driver.chart_line_names("board-cpu"), lines);
    harness.teardown();
}

#[gpui::test]
fn a_hover_beside_a_peak_shows_the_second_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: nothing on a plot stands for a peak, so where the charts read spans no unseen
    // target takes a hover from the second under the pointer.
    // Method: on Everything at the last hour, narrowed until its charts read ten-second spans,
    // over 200 seconds of 10% CPU but for one second at 60%, hover eight points before that
    // second, then read the second the processor chart shows.
    let peak = OPENED_SECOND - 15;
    let readings = steady_with(200, &[(peak, BUSY)]);
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &readings);
    harness.driver.show_range(Range::minutes(60));
    harness.driver.draw_at_width(450.0);
    let position = harness
        .driver
        .position_beside_second("board-cpu-plot", peak);
    let under_the_pointer = harness
        .driver
        .second_at_plot_x("board-cpu-plot", position.x);
    assert_ne!(under_the_pointer, Some(peak));

    harness.driver.hover_position(position);
    harness.driver.context.run_until_parked();

    let (shown, _) = harness.driver.chart_accessibility_reading("board-cpu");
    assert_eq!(shown, under_the_pointer);
    harness.teardown();
}

#[gpui::test]
fn the_keyboard_holds_a_maximum_from_the_data_table(cx: &mut TestAppContext) {
    // Goal: the Data table is the one route to a line's maximum, so it works from the keyboard.
    // Method: on Everything over twenty seconds whose held second reads busier than the others,
    // open the processor chart's Data table, tab from its close control to the first maximum, press
    // return there, then read the second the page holds.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness.driver.click_control("board-title:board-cpu");

    harness.driver.press("tab");
    harness.driver.press("enter");

    assert_eq!(harness.driver.pinned_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn the_space_key_holds_a_maximum_from_the_data_table(cx: &mut TestAppContext) {
    // Goal: a button takes space as well as return.
    // Method: as the keyboard's return, with space pressed on the first maximum.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness.driver.click_control("board-title:board-cpu");

    harness.driver.press("tab");
    harness.driver.press("space");

    assert_eq!(harness.driver.pinned_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_maximum_can_be_held_during_a_hold_and_after_letting_go(cx: &mut TestAppContext) {
    // Goal: holding another second and letting go leave a line's maximum as it was, so a peak
    // seen before a hold can still be held during it and after it.
    // Method: on Everything over twenty seconds whose held second reads busier than the others,
    // click another second on the processor chart, hold the CPU's maximum, let go, hold it again,
    // and read the second the page holds after each.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness
        .driver
        .hover_second_on("board-cpu-plot", OPENED_SECOND - 3);
    harness
        .driver
        .click_second_on("board-cpu-plot", OPENED_SECOND - 3);
    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 3));
    harness.driver.hold_cpu_maximum();
    assert_eq!(harness.driver.pinned_second(), Some(HELD));
    harness.driver.follow_latest();
    harness.driver.context.run_until_parked();
    assert_eq!(harness.driver.pinned_second(), None);

    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.pinned_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_maximums_control_stands_under_its_heading(cx: &mut TestAppContext) {
    // Goal: the row's control says when the maximum was read, so it sits in that column and
    // leaves the amount its own.
    // Method: on Everything over twenty seconds whose held second reads busier than the others,
    // open the processor chart's Data table, then read where the control lies against its column's
    // heading.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());

    harness.driver.click_control("board-title:board-cpu");

    let heading = harness
        .driver
        .context
        .debug_bounds("chart-data:Line:Read at:Read at")
        .unwrap();
    let control = harness
        .driver
        .context
        .debug_bounds("chart-maximum:board-cpu:Whole Mac")
        .unwrap();
    assert!(control.left() >= heading.left());
    assert!(control.center().x <= heading.right());
    harness.teardown();
}

#[gpui::test]
fn holding_a_flat_lines_maximum_keeps_the_window_the_charts_show(cx: &mut TestAppContext) {
    // Goal: a hold keeps the window its charts were drawn in, and a plot paints a reading a hair
    // before that window, so the earliest reading of a flat line must not be one that moves them.
    // Method: on Everything over twenty seconds of a flat CPU, hold the CPU's maximum, then read
    // the window.
    let flat = steady_with(20, &[]);
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &flat);
    let drawn = harness.driver.view_window();

    harness.driver.hold_cpu_maximum();

    assert!(harness.driver.pinned_second().is_some());
    assert_eq!(harness.driver.view_window(), drawn);
    harness.teardown();
}

#[gpui::test]
fn a_maximum_held_above_a_chart_stays_shown_while_the_pointer_rests(cx: &mut TestAppContext) {
    // Goal: holding a maximum closes the dialog above the charts, which puts a plot under a
    // pointer that has not moved. The first frame reports that as a hover, and it must not take
    // the page from the second the user just picked.
    // Method: on Everything over twenty seconds whose held second reads busier than the others, in
    // a window short enough that the CPU maximum's control lies above the plot behind the dialog,
    // hold the maximum with the pointer left on it, then read the second the processor chart
    // shows.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness.driver.place_cpu_maximum_above_a_plot();

    harness
        .driver
        .click_control("chart-maximum:board-cpu:Whole Mac");

    let (shown, _) = harness.driver.chart_accessibility_reading("board-cpu");
    assert_eq!(shown, Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_move_after_holding_a_maximum_hovers_the_plot_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: the hover a held maximum set aside belongs to a pointer that has not moved, so the
    // next move over that plot reads as an ordinary hover.
    // Method: the same hold with the pointer left above the plot behind the dialog, one point's
    // move along the plot, then the second the processor chart shows and the second under the
    // pointer.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    let control = harness.driver.place_cpu_maximum_above_a_plot();
    harness
        .driver
        .click_control("chart-maximum:board-cpu:Whole Mac");
    let moved = gpui::point(control.x + px(1.0), control.y);
    let under_the_pointer = harness.driver.second_at_plot_x(PLOT_BEHIND, moved.x);
    assert_ne!(under_the_pointer, Some(HELD));

    harness.driver.hover_position(moved);
    harness.driver.context.run_until_parked();

    let (shown, _) = harness.driver.chart_accessibility_reading("board-cpu");
    assert_eq!(shown, under_the_pointer);
    harness.teardown();
}

#[gpui::test]
fn a_move_after_holding_a_maximum_lets_a_plot_scrolled_under_the_pointer_hover(
    cx: &mut TestAppContext,
) {
    // Goal: the pointer's next move ends what a held maximum set aside, so a plot that scrolls
    // under it afterwards reads as it ordinarily does.
    // Method: the same hold, a move to the plot behind the dialog's bottom edge, a scroll that
    // takes the plot off the pointer and one that brings it back, then the second the processor
    // chart shows and the second under the pointer.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness.driver.place_cpu_maximum_above_a_plot();
    harness
        .driver
        .click_control("chart-maximum:board-cpu:Whole Mac");
    let plot = harness.driver.plot_bounds(PLOT_BEHIND);
    let pointer = gpui::point(plot.center().x, plot.bottom() - px(1.0));
    harness.driver.hover_position(pointer);
    harness.driver.scroll_at(pointer, -2.0);

    harness.driver.scroll_at(pointer, 2.0);

    let (shown, _) = harness.driver.chart_accessibility_reading("board-cpu");
    let under_the_pointer = harness.driver.second_at_plot_x(PLOT_BEHIND, pointer.x);
    assert_ne!(under_the_pointer, Some(HELD));
    assert_eq!(shown, under_the_pointer);
    harness.teardown();
}

#[gpui::test]
fn a_narrowed_range_gives_the_highest_reading_inside_it(cx: &mut TestAppContext) {
    // Goal: narrowing the range is how a second spike is found, so the table keeps to the window
    // the charts show and a higher reading past that window is no maximum of it.
    // Method: on Everything over 300 seconds of 10% CPU but for 95% at one second and 60% at a
    // later one, pick a range that holds the later spike alone, hold the CPU's maximum, then
    // read the second the page holds.
    let spike = OPENED_SECOND - 100;
    let readings = steady_with(
        300,
        &[(OPENED_SECOND - 250, cpu_at(95)), (spike, cpu_at(60))],
    );
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &readings);
    harness.driver.show_range(Range::Between {
        first: OPENED_SECOND - 150,
        last: OPENED_SECOND - 50,
    });

    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.pinned_second(), Some(spike));
    harness.teardown();
}

#[gpui::test]
fn a_charts_width_keeps_a_lines_maximum(cx: &mut TestAppContext) {
    // Goal: a chart's width sets whether its line draws seconds or spans of them, and changes
    // nothing a table holds.
    // Method: on Everything at the last hour over 600 seconds of 10% CPU but for 95% at a second
    // inside a span, their minutes sealed half a second later, inside the hour, as the
    // recording process seals them when it starts again, hold the CPU's maximum in a window
    // wide enough to draw seconds, let go, hold it again in a window that draws spans, and
    // read the second held each time.
    let peak = OPENED_SECOND - 307;
    let recording = InputHarness::recording();
    let opened = Recording::open(&recording).unwrap();
    append_readings(&opened, [1; 16], &steady_with(600, &[(peak, cpu_at(95))]));
    let half_a_second = NANOSECONDS_PER_SECOND / 2;
    let now = ClockReading {
        boot: 1,
        continuous_ns: 600 * NANOSECONDS_PER_SECOND + half_a_second,
        wall_ns: OPENED_SECOND * NANOSECONDS_PER_SECOND - half_a_second,
    };
    seal_left_open(&opened, &now);
    let mut harness = open_over_drawn(cx, EVERYTHING_ROUTE, recording);
    harness.driver.show_range(Range::minutes(60));
    harness.driver.draw_at_width(2_400.0);
    harness.driver.hold_cpu_maximum();
    assert_eq!(harness.driver.pinned_second(), Some(peak));
    harness.driver.follow_latest();
    harness.driver.show_range(Range::minutes(60));
    harness.driver.draw_at_width(700.0);

    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.pinned_second(), Some(peak));
    harness.teardown();
}

#[gpui::test]
fn readings_collected_under_an_open_table_move_its_maximums(cx: &mut TestAppContext) {
    // Goal: the table stays true as the recording goes on, so a pick holds what its row says now
    // rather than what it said when the dialog opened.
    // Method: on Everything over twenty seconds whose held second reads busier than the others,
    // open the processor chart's Data table, collect two later seconds, the second at 95% CPU,
    // since a run's first tick reads no CPU, hold the CPU's maximum, and read the second the page
    // holds.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness.driver.click_control("board-title:board-cpu");
    let cpu_peak = harness.driver.collect_later(&[STEADY, cpu_at(95)]) + 1;
    harness
        .driver
        .click_control("chart-maximum:board-cpu:Whole Mac");
    assert_eq!(harness.driver.pinned_second(), Some(cpu_peak));
    harness.teardown();
}

#[gpui::test]
fn a_maximum_the_window_has_left_holds_nothing(cx: &mut TestAppContext) {
    // Goal: a pick acts on the table as last drawn, and the window can have moved off that
    // reading before the table is drawn again, where a hold would show a second the charts
    // no longer do.
    // Method: on Everything at the last 5 minutes over twenty seconds whose held second reads
    // busier than the others, open the processor chart's Data table and keep the reading it names,
    // collect 300 later seconds, which the window follows past it, pick that reading as its
    // control does, then read whether the dialog closed and the second the page holds. The
    // harness draws the table again after every change, before a click can land, so the pick
    // goes to the page directly.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness.driver.show_range(Range::minutes(5));
    harness.driver.click_control("board-title:board-cpu");
    let drawn = harness.driver.cpu_reading_at(HELD);
    harness.driver.collect_later(&vec![STEADY; 300]);
    assert!(!harness.driver.view_window().unwrap().contains(HELD));

    harness.driver.pick_maximum(drawn);

    assert_eq!(
        harness.driver.context.debug_bounds("chart-data-close"),
        None
    );
    assert_eq!(harness.driver.pinned_second(), None);
    harness.teardown();
}

#[gpui::test]
fn a_shift_tab_from_the_close_control_reaches_the_last_maximum(cx: &mut TestAppContext) {
    // Goal: the dialog keeps the focus inside it in both directions, so backward from its first
    // control is its last, the highest reading of its last line.
    // Method: on Memory over twenty seconds whose cached memory holds steady, so its highest is its
    // first reading, open the memory chart's Data table, press shift tab and return, then read the
    // second the page holds.
    let mut harness = open_over_readings(cx, "memory-dashboard", &memory_peak_at_held());
    harness
        .driver
        .click_control("board-title:board-memory-kinds");

    harness.driver.press("shift-tab");
    harness.driver.press("enter");

    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 20));
    harness.teardown();
}

#[gpui::test]
fn a_tab_past_the_last_maximum_returns_to_the_close_control(cx: &mut TestAppContext) {
    // Goal: the dialog keeps the focus inside it in both directions.
    // Method: the memory chart's Data table, a shift tab to its last control, a tab back past
    // it, a return, then whether the dialog closed holding nothing.
    let mut harness = open_over_readings(cx, "memory-dashboard", &memory_peak_at_held());
    harness
        .driver
        .click_control("board-title:board-memory-kinds");

    harness.driver.press("shift-tab");
    harness.driver.press("tab");
    harness.driver.press("enter");

    assert_eq!(
        harness.driver.context.debug_bounds("chart-data-close"),
        None
    );
    assert_eq!(harness.driver.pinned_second(), None);
    harness.teardown();
}

#[gpui::test]
fn a_shift_tab_brings_a_maximum_below_the_dialogs_fold_into_view(cx: &mut TestAppContext) {
    // Goal: the focus stays on screen where the table is taller than the window.
    // Method: the memory chart's Data table in a short window, a shift tab to its last control,
    // then where that control lies against the window.
    let mut harness = open_over_readings(cx, "memory-dashboard", &memory_peak_at_held());
    harness
        .driver
        .click_control("board-title:board-memory-kinds");
    harness.driver.resize_window(1000.0, 300.0);

    harness.driver.press("shift-tab");
    harness.driver.draw_next_frame();

    let control = harness
        .driver
        .context
        .debug_bounds("chart-maximum:board-memory-kinds:Cached")
        .unwrap();
    assert!(control.top() >= px(0.0));
    assert!(control.bottom() <= px(300.0));
    harness.teardown();
}

#[gpui::test]
fn a_shift_tab_brings_a_maximum_past_the_dialogs_side_into_view(cx: &mut TestAppContext) {
    // Goal: the focus stays on screen where the table is wider than the window.
    // Method: the memory chart's Data table in a narrow window, a shift tab to its last
    // control, then where that control lies against the window.
    let mut harness = open_over_readings(cx, "memory-dashboard", &memory_peak_at_held());
    harness
        .driver
        .click_control("board-title:board-memory-kinds");
    harness.driver.resize_window(400.0, 1300.0);

    harness.driver.press("shift-tab");
    harness.driver.draw_next_frame();

    let control = harness
        .driver
        .context
        .debug_bounds("chart-maximum:board-memory-kinds:Cached")
        .unwrap();
    assert!(control.left() >= px(0.0));
    assert!(control.right() <= px(400.0));
    harness.teardown();
}

#[gpui::test]
fn a_wheel_scrolls_a_table_wider_than_the_window_sideways(cx: &mut TestAppContext) {
    // Goal: a pointer reaches the columns past the window's side with the wheel, as the keyboard
    // does with Tab.
    // Method: the memory chart's Data table in a narrow window, the wheel turned sideways over
    // it, then where a control lies before and after.
    let mut harness = open_over_readings(cx, "memory-dashboard", &memory_peak_at_held());
    harness
        .driver
        .click_control("board-title:board-memory-kinds");
    harness.driver.resize_window(400.0, 1300.0);
    let name = "chart-maximum:board-memory-kinds:Cached";
    let before = harness.driver.context.debug_bounds(name).unwrap();

    harness
        .driver
        .context
        .simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(px(200.0), before.center().y),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(-100.0), px(0.0))),
            modifiers: Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
    harness.driver.draw_next_frame();

    let after = harness.driver.context.debug_bounds(name).unwrap();
    assert_eq!(after.left(), before.left() - px(100.0));
    harness.teardown();
}

#[gpui::test]
fn a_tab_back_to_the_close_control_brings_it_into_view(cx: &mut TestAppContext) {
    // Goal: the way out of the dialog stays on screen after the table scrolled.
    // Method: the memory chart's Data table in a short window, a shift tab to its last control,
    // a tab past it to Close, then where Close lies against the window.
    let mut harness = open_over_readings(cx, "memory-dashboard", &memory_peak_at_held());
    harness
        .driver
        .click_control("board-title:board-memory-kinds");
    harness.driver.resize_window(1000.0, 300.0);
    harness.driver.press("shift-tab");
    harness.driver.draw_next_frame();

    harness.driver.press("tab");
    harness.driver.draw_next_frame();

    let close = harness
        .driver
        .context
        .debug_bounds("chart-data-close")
        .unwrap();
    assert!(close.top() >= px(0.0));
    assert!(close.bottom() <= px(300.0));
    harness.teardown();
}

#[gpui::test]
fn a_tab_moves_nothing_in_a_dialog_that_fits(cx: &mut TestAppContext) {
    // Goal: a table the window holds whole stays where the reader found it.
    // Method: the memory chart's Data table in a tall window, then where Close lies before and
    // after a shift tab to the table's last control.
    let mut harness = open_over_readings(cx, "memory-dashboard", &memory_peak_at_held());
    harness
        .driver
        .click_control("board-title:board-memory-kinds");
    let before = harness.driver.context.debug_bounds("chart-data-close");

    harness.driver.press("shift-tab");
    harness.driver.draw_next_frame();

    assert_eq!(
        harness.driver.context.debug_bounds("chart-data-close"),
        before
    );
    harness.teardown();
}

#[gpui::test]
fn an_open_data_table_keeps_its_readings_where_its_chart_leaves_the_view(cx: &mut TestAppContext) {
    // Goal: the Data dialog draws its chart's readings, so they stay in the table though a
    // narrower window lays the chart's plot out of view behind the dialog.
    // Method: on Memory over twenty seconds whose App memory peaks at the held second, open
    // the memory chart's Data table, narrow the window until the Memory plot lies below its
    // fold, then look for the last row's control, which names its highest reading.
    let mut harness = open_over_readings(cx, "memory-dashboard", &memory_peak_at_held());
    harness
        .driver
        .click_control("board-title:board-memory-kinds");

    harness.driver.resize_window(400.0, 1300.0);
    harness.driver.draw_next_frame();

    let highest = harness
        .driver
        .context
        .debug_bounds("chart-maximum:board-memory-kinds:Cached");
    assert!(highest.is_some());
    harness.teardown();
}

/// Twenty seconds of `STEADY` ending the second before the window opens, App memory at 12 GiB
/// at `HELD`.
fn memory_peak_at_held() -> Vec<(u64, Reading)> {
    let peak = Reading {
        app_memory_gib: 12,
        ..STEADY
    };

    steady_with(20, &[(HELD, peak)])
}

#[gpui::test]
fn holding_a_maximum_ranks_the_short_lived_app_no_key_names(cx: &mut TestAppContext) {
    // Goal: an App that ran for the one second of a peak is found from the peak, though it did too
    // little of the range for the key of a chart to name it.
    // Method: on Everything over twenty seconds of eight Apps at half a core each, but for the held
    // second, where the CPU reads 95%, the eight a tenth of a core, and Brief, which ran then
    // alone, three tenths. Read whom the key of the chart by App names, hold the CPU's maximum,
    // then read the second the table of Apps reads and the App the CPU ranking leads with.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &brief_app_at_held());
    let named = harness.driver.chart_key_names("board-cpu");
    assert!(named.iter().any(|name| name == "A"), "{named:?}");
    assert!(!named.iter().any(|name| name == "Brief"), "{named:?}");

    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.ranked_second(), Some(HELD));
    assert_eq!(harness.driver.leading_cpu_app(), "Brief");
    harness.teardown();
}

#[gpui::test]
fn holding_a_maximum_during_a_hold_keeps_to_the_held_window(cx: &mut TestAppContext) {
    // Goal: a hold keeps the window its charts were drawn in while the recording goes on, so a
    // maximum collected after that window is none of the held window's.
    // Method: on Everything over twenty seconds where A reads nine tenths of a core at the held
    // second, click the second after the newest-but-one on the chart by App, collect two later
    // seconds where A reads a whole core, hold A's maximum, then read the second the page holds.
    let mut harness = open_over_readings(cx, EVERYTHING_ROUTE, &busy_at_held());
    harness
        .driver
        .hover_second_on("board-cpu-plot", OPENED_SECOND - 2);
    harness
        .driver
        .click_second_on("board-cpu-plot", OPENED_SECOND - 2);
    let mut whole_core = STEADY;
    whole_core.apps_cpu_ms[0] = Some(1_000);
    harness.driver.collect_later(&[STEADY, whole_core]);

    harness.driver.hold_maximum_of_app_a();

    assert_eq!(harness.driver.pinned_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn holding_an_apps_maximum_holds_its_run_where_another_read_the_same_second(
    cx: &mut TestAppContext,
) {
    // Goal: a chart by App names the reading of each point, so its maximum holds that reading where
    // two runs read its wall second, and the page shows the chart's readings of it at once.
    // Method: on Everything over run 1's seconds up to the held second, where A reads nine tenths
    // of a core, and run 2's from the held second on, whose first tick reads no App's rates,
    // hold A's maximum, then read the second the chart by App shows and what it reads there.
    let recording = InputHarness::recording();
    let opened = Recording::open(&recording).unwrap();
    let readings = busy_at_held();
    let (first_run, second_run) = readings.split_at(readings.len() - 10);
    append_readings(&opened, [1; 16], first_run);
    let again: Vec<_> = std::iter::once((HELD, STEADY))
        .chain(second_run.iter().copied())
        .collect();
    append_readings(&opened, [2; 16], &again);
    let mut harness = open_over_drawn(cx, EVERYTHING_ROUTE, recording);

    harness.driver.hold_maximum_of_app_a();

    let (shown, reading) = harness.driver.chart_accessibility_reading("board-cpu");
    assert_eq!(shown, Some(HELD));
    assert!(!reading.contains("Unavailable"), "{reading}");
    harness.teardown();
}

/// Twenty seconds ending the second before the window opens of eight Apps of `APPS` at half a
/// core each and the CPUs at 10%, but for `HELD`, where the CPUs read 95%, the eight a tenth of a
/// core, and Brief, which ran then alone, three tenths.
fn brief_app_at_held() -> Vec<(u64, Reading)> {
    let mut steady = cpu_at(10);
    steady.apps_cpu_ms = [Some(500); APPS.len()];
    steady.apps_cpu_ms[8] = None;
    let mut peak = cpu_at(95);
    peak.apps_cpu_ms = [Some(100); APPS.len()];
    peak.apps_cpu_ms[8] = Some(300);

    (OPENED_SECOND - 20..OPENED_SECOND)
        .map(|second| (second, if second == HELD { peak } else { steady }))
        .collect()
}

/// `count` seconds of `STEADY` ending the second before the window opens, but for `peaks`, each
/// a second of them and what it read.
fn steady_with(count: u64, peaks: &[(u64, Reading)]) -> Vec<(u64, Reading)> {
    (OPENED_SECOND - count..OPENED_SECOND)
        .map(|second| {
            let peak = peaks.iter().find(|(at, _)| *at == second);
            (second, peak.map_or(STEADY, |(_, reading)| *reading))
        })
        .collect()
}

/// `STEADY` with both CPUs busy `cpu_percent` of their ticks.
const fn cpu_at(cpu_percent: i64) -> Reading {
    Reading {
        cpu_percent,
        ..STEADY
    }
}

/// Opens Everything over two runs: run 1's three seconds of `STEADY` around `older`, and run 2's
/// `busy_at_held`.
fn open_over_runs(cx: &mut TestAppContext, older: u64) -> InputHarness {
    let recording = InputHarness::recording();
    let opened = Recording::open(&recording).unwrap();
    let around: Vec<_> = (older - 1..=older + 1)
        .map(|second| (second, STEADY))
        .collect();
    append_readings(&opened, [1; 16], &around);
    append_readings(&opened, [2; 16], &busy_at_held());

    open_over_drawn(cx, EVERYTHING_ROUTE, recording)
}

impl InputDriver {
    /// Opens the Data table of the processor chart and holds the highest reading of `A`.
    fn hold_maximum_of_app_a(&mut self) {
        self.click_control("board-title:board-cpu");
        self.click_control("chart-maximum:board-cpu:A");
    }

    /// Opens the Data table of the processor chart and holds the highest reading of its line of all
    /// cores.
    fn hold_cpu_maximum(&mut self) {
        self.click_control("board-title:board-cpu");
        self.click_control("chart-maximum:board-cpu:Whole Mac");
    }

    /// Opens the processor chart's Data table and scrolls the page behind it until the control of
    /// the chart's highest reading stands above `PLOT_BEHIND`. Where that control's middle lies.
    fn place_cpu_maximum_above_a_plot(&mut self) -> gpui::Point<gpui::Pixels> {
        self.resize_window(1700.0, 800.0);
        self.click_control("board-title:board-cpu");
        let control = self
            .context
            .debug_bounds("chart-maximum:board-cpu:Whole Mac");
        let control = control.unwrap().center();
        let behind = self.plot_bounds(PLOT_BEHIND);
        self.view.update(&mut self.context, |page, cx| {
            page.list.scroll_by(behind.center().y - control.y);
            cx.notify();
        });
        self.context.run_until_parked();
        assert!(self.plot_bounds(PLOT_BEHIND).contains(&control));

        control
    }

    /// A place eight points before `second` on the chart whose plot is `plot`.
    fn position_beside_second(
        &mut self,
        plot: &'static str,
        second: u64,
    ) -> gpui::Point<gpui::Pixels> {
        let at = self.held_second_position(plot, second);

        gpui::point(at.x - gpui::px(8.0), at.y)
    }

    /// The second a plain hover at `x` across the chart whose plot is `plot` shows.
    fn second_at_plot_x(&mut self, plot: &'static str, x: gpui::Pixels) -> Option<u64> {
        let bounds = self.plot_bounds(plot);
        let fraction = f32::from(x - bounds.left()) / f32::from(bounds.size.width);

        self.view_window()?.second_at(fraction)
    }

    /// Simulates a hide and show with no timer tick between the visibility reports.
    fn show_before_next_tick(
        &mut self,
        before_frame: impl FnOnce(&mut LiveDashboard, &mut gpui::Context<LiveDashboard>),
    ) -> u64 {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.observe_visibility_callback(false, cx);
        });
        let newest = self.collect_later(&[STEADY, STEADY]) + 1;
        let before = self.view.read_with(&self.context, |page, _| page.renders);

        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.observe_visibility_callback(true, cx);
            before_frame(dashboard, cx);
        });
        self.context.run_until_parked();

        let after = self.view.read_with(&self.context, |page, _| page.renders);
        assert_eq!(after, before + 1);
        newest
    }

    fn draws_cpu_points(&self) -> bool {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.panels.iter().any(|panel| {
                panel.id == "board-cpu"
                    && panel
                        .lines
                        .iter()
                        .any(|line| line.values.iter().any(Option::is_some))
            })
        })
    }

    /// Reports the window hidden as macOS does, then runs the page's step for it, which rests
    /// the reader.
    fn hide_window(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.observe_visibility_callback(false, cx);
            dashboard.tick_presence(cx);
        });
        self.context.run_until_parked();
    }

    /// Reports the window shown again as macOS does, then runs the page's step for it.
    fn show_window(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.observe_visibility_callback(true, cx);
            dashboard.tick_presence(cx);
        });
        self.context.run_until_parked();
    }

    /// Rests the pointer on `second` of the chart whose plot is `plot`.
    pub(super) fn hover_second_on(&mut self, plot: &'static str, second: u64) {
        let position = self.held_second_position(plot, second);
        self.hover_position(position);
        self.context.run_until_parked();
    }

    /// Clicks `second` of the chart whose plot is `plot`, where the pointer rests, as a person
    /// holds a second.
    fn click_second_on(&mut self, plot: &'static str, second: u64) {
        let position = self.held_second_position(plot, second);
        self.context.simulate_click(position, Modifiers::none());
        self.context.run_until_parked();
    }

    /// Where the CPU chart stands.
    fn chart_axis(&self) -> Axis {
        self.view.read_with(&self.context, |dashboard, cx| {
            let now = cx.background_executor().now();
            dashboard.plots.axis("board-cpu", now).unwrap()
        })
    }

    /// Clicks the CPU chart at the left edge of its plot.
    fn click_left_edge(&mut self) {
        let position = self.second_position("board-cpu-plot", 0.001);
        self.hover_position(position);
        self.context.run_until_parked();
        self.context.simulate_click(position, Modifiers::none());
        self.context.run_until_parked();
    }

    /// Where `second` lies on the chart whose plot is `plot`, in the window the page shows.
    pub(super) fn held_second_position(
        &mut self,
        plot: &'static str,
        second: u64,
    ) -> gpui::Point<gpui::Pixels> {
        let window = self.view_window().unwrap();

        self.second_position(plot, window.fraction_of(second).unwrap())
    }

    /// Focuses the processor chart with a right press, which picks no second and gives it the keys
    /// until it ends, as Tab does, and steps it a second left.
    fn step_left(&mut self) {
        let bounds = self.context.debug_bounds("board-cpu-plot").unwrap();
        self.context
            .simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
        self.press("left");
        self.context.run_until_parked();
    }

    /// The second the page's readings show.
    fn shown_reading_second(&self) -> Option<u64> {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.reading_target().map(|target| target.second)
        })
    }

    /// The value the processor chart reads at the second it shows, without the clock its reading
    /// starts with.
    fn cpu_apps_value(&self) -> String {
        let (_, reading) = self.chart_accessibility_reading("board-cpu");

        reading.split_once("; ").unwrap().1.to_owned()
    }

    /// The name of each line of the chart `panel_id`.
    fn chart_line_names(&self, panel_id: &str) -> Vec<String> {
        self.view.read_with(&self.context, |dashboard, _| {
            let panel = dashboard
                .panels
                .iter()
                .find(|panel| panel.id == panel_id)
                .unwrap();

            panel.lines.iter().map(|line| line.name.clone()).collect()
        })
    }

    /// The Apps the key of a chart names.
    fn chart_key_names(&self, panel_id: &str) -> Vec<String> {
        self.view.read_with(&self.context, |dashboard, _| {
            let mut panels = dashboard.panels.iter();
            let panel = panels.find(|panel| panel.id == panel_id).unwrap();
            let named = panel.board.owners.named.iter();
            named.map(|&line| panel.lines[line].name.clone()).collect()
        })
    }

    /// The name of the App of the page's table that used the most of the processor.
    fn leading_cpu_app(&self) -> String {
        self.view.read_with(&self.context, |dashboard, _| {
            let apps = dashboard.files_board_table().unwrap().apps.iter();
            let leader = apps.max_by(|one, other| {
                one.processor_percent
                    .partial_cmp(&other.processor_percent)
                    .unwrap()
            });
            leader.unwrap().name.clone()
        })
    }

    /// The second the page's table of Apps reads.
    fn ranked_second(&self) -> Option<u64> {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.files_board_table().unwrap().second
        })
    }

    /// The reading the processor chart names at its point of `second`.
    fn cpu_reading_at(&self, second: u64) -> crate::data::Peak {
        self.view.read_with(&self.context, |dashboard, _| {
            let cpu = dashboard
                .panels
                .iter()
                .find(|panel| panel.id == "board-cpu")
                .unwrap();
            let places = cpu.places.as_ref().unwrap();

            *places
                .iter()
                .find(|place| place.wall_second == second)
                .unwrap()
        })
    }

    /// Picks `reading` as the control of a maximum in the Data table does.
    fn pick_maximum(&mut self, reading: crate::data::Peak) {
        self.view
            .update_in(&mut self.context, |dashboard, window, cx| {
                dashboard.chart_inspector_hold(reading, window, cx);
            });
        self.context.run_until_parked();
    }

    /// Sizes the window `width` points wide and tall enough to draw every chart, where the
    /// width sets whether the charts of the last hour read seconds or spans of them.
    fn draw_at_width(&mut self, width: f32) {
        self.resize_window(width, 3_600.0);
        self.draw_next_frame();
    }

    /// Appends `readings`, one a second from the second the window's clock reads, as a run of
    /// their own named by that second, lets the clock pass them, and answers that second.
    fn collect_later(&mut self, readings: &[Reading]) -> u64 {
        let first = self.clock_second.get();
        let mut run = [3; 16];
        run[..8].copy_from_slice(&first.to_le_bytes());
        let seconds: Vec<_> = (first..).zip(readings.iter().copied()).collect();
        let recording = Recording::open(&self.shown_recording()).unwrap();
        append_readings(&recording, run, &seconds);

        self.pass_seconds(u64::try_from(readings.len()).unwrap());
        first
    }
}
