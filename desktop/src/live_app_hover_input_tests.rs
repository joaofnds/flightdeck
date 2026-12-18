use gpui::{Modifiers, TestAppContext};
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{ENERGY_NJ, PROCESS_READINGS, RESIDENT_BYTES, Second, USER_NS};

use super::apps_layout::{example_process, example_program};
use super::{InputDriver, InputHarness, OPENED_SECOND};
use crate::live_projection::files_projection::tests::{appender_start, tick_at};

#[gpui::test]
fn each_app_preview_draws_its_totals_and_process_groups_before_the_worker_returns(
    cx: &mut TestAppContext,
) {
    // Draw twice without yielding. The second preview loses a worker and
    // the renderer, so the previous totals and table cannot pass together.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);
    let page = &harness.driver.view;

    harness.driver.context.update(|window, cx| {
        for (second, percent, groups) in
            [(OPENED_SECOND - 2, 70.0, 3), (OPENED_SECOND - 3, 20.0, 1)]
        {
            page.update(cx, |page, cx| {
                page.hover_reading_target(
                    APP_CPU_PLOT.into(),
                    crate::live_hover::Target::of_second(second),
                    std::time::Instant::now(),
                    cx,
                );
            });
            window.refresh();
            window.draw(cx).clear(cx);

            let drawn = page.read(cx);
            assert_eq!(drawn.shown_second(), Some(second));
            assert_eq!(drawn.reading_target().unwrap().second, second);
            assert_eq!(
                drawn.current_app().unwrap()["cpu_percent_one_core"],
                percent
            );
            assert_eq!(drawn.files_executables().unwrap().len(), groups);
        }
    });
    harness.driver.context.run_until_parked();
    assert_eq!(harness.driver.page_shown_second(), Some(OPENED_SECOND - 3));
    harness.teardown();
}

#[gpui::test]
fn a_move_before_repaint_shows_the_app_under_the_pointer(cx: &mut TestAppContext) {
    // Wake the files reader under the displayed plot, then move before GPUI draws
    // again. The worker count and the App totals should both follow the pointer.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);
    let position = harness.driver.second_position(APP_CPU_PLOT, 898.5 / 900.0);

    append_example_ticks(
        &harness.driver.shown_recording(),
        [2; 16],
        OPENED_SECOND,
        &EXAMPLE_TICKS,
    );
    harness.driver.clock_second.set(OPENED_SECOND + 4);
    harness
        .driver
        .move_before_repaint(position, super::LiveDashboard::files_chart_wake);

    assert_eq!(harness.driver.page_shown_second(), Some(OPENED_SECOND - 2));
    harness.driver.expect_visible(&HOVERED_DETAILS);
    harness.teardown();
}

#[gpui::test]
fn a_hover_on_the_app_s_chart_shows_the_hovered_second_s_app_and_process_groups(
    cx: &mut TestAppContext,
) {
    // Goal: a hover on a chart of the App shows the App's summary and its process groups at the
    // hovered second in place of the newest second's.
    // Method: open the Apps page over Example, read its CPU and power cards and the worker
    // group's CPU cell, hover the second before the newest, whose third worker process and
    // renderer group the newest second lacks, and read them again.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);
    harness.driver.expect_visible(&NEWEST_DETAILS);

    harness
        .driver
        .hover_second_on(APP_CPU_PLOT, OPENED_SECOND - 2);

    harness.driver.expect_visible(&HOVERED_DETAILS);
    for newest in NEWEST_DETAILS {
        assert!(!harness.driver.reading_is_visible(newest), "{newest}");
    }
    harness.teardown();
}

#[gpui::test]
fn sub_watt_app_power_reads_in_milliwatts(cx: &mut TestAppContext) {
    // Goal: the power card keeps the prototype's milliwatt precision instead of rounding to
    // 0.1 W.
    // Method: open the Apps page over an Example whose one worker process spends 0.142 J a
    // second, and read its power card.
    let worker = example_values(10, 0, 142_000_000);
    let tick: &[ExampleProcess] = &[(10, 0, worker)];

    let mut harness = open_example(cx, &[tick, tick]);

    assert!(
        harness
            .driver
            .reading_is_visible("summary-card:Process power:142 mW")
    );
    harness.teardown();
}

#[gpui::test]
fn the_app_reads_in_four_summary_cards(cx: &mut TestAppContext) {
    // Goal: the Apps page opens on the prototype's readings of the App that Flightdeck records.
    // Method: open the Apps page over Example and find each card's label and reading.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);

    harness.driver.expect_visible(&[
        "summary-card:CPU:125%",
        "summary-card:Resident memory:2 GiB",
        "summary-card:Disk I/O:0 B/s",
        "summary-card:Process power:2 W",
    ]);
    harness.teardown();
}

#[gpui::test]
fn the_app_s_charts_read_as_the_prototypes_charts_named_for_the_app(cx: &mut TestAppContext) {
    // Goal: the App's charts draw its CPU, resident memory, disk and power under its name, one
    // line each.
    // Method: open the Apps page over Example and read the titles and lines of its charts.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);

    let charts = harness.driver.app_charts();

    assert_eq!(
        charts,
        [
            ("CPU · Example".to_owned(), vec!["Example".to_owned()]),
            (
                "Resident memory · Example".to_owned(),
                vec!["Example".to_owned()]
            ),
            ("Disk I/O · Example".to_owned(), vec!["Example".to_owned()]),
            (
                "Process power · Example".to_owned(),
                vec!["Example".to_owned()]
            ),
        ]
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-card:live-app-power")
    );
    harness.teardown();
}

#[gpui::test]
fn the_app_picker_counts_one_process_group_in_the_singular(cx: &mut TestAppContext) {
    // Goal: an App whose processes form one group reads "1 process group", not "1 process
    // groups".
    // Method: open the Apps page over an Example whose two worker processes form its only
    // group, and find the line beside the App picker.
    let worker = example_values(60, 1 << 30, 0);
    let tick: &[ExampleProcess] = &[(10, 0, worker), (11, 0, worker)];
    let mut harness = open_example(cx, &[tick, tick]);
    let context: &'static str = format!(
        "app-context:1 process group at {}",
        crate::live_presentation::clock(OPENED_SECOND - 1, true)
    )
    .leak();

    assert!(harness.driver.reading_is_visible(context), "{context}");
    harness.teardown();
}

#[gpui::test]
fn the_process_group_table_reads_in_the_prototypes_columns(cx: &mut TestAppContext) {
    // Goal: the table inside the App has the prototype's title, note and the columns of its
    // readings Flightdeck records, and each reading sits under its column.
    // Method: open the Apps page over Example, find the title, note and headings, and align
    // the worker group's disk reading with its heading.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);

    harness.driver.expect_visible(&[
        "Inside Example",
        "Grouped by process name, not PID",
        "app-column:executables:Process group",
        "app-column:executables:Power",
        "app-column:executables:Wakeups/s",
        "app-column:executables:Threads",
        "About process grouping and snapshot coverage",
    ]);
    let heading = harness
        .driver
        .chart_bounds("app-column:executables:Disk I/O");
    let reading = harness.driver.chart_bounds(WORKER_DISK);
    assert_eq!(reading.left(), heading.left());
    harness.teardown();
}

#[gpui::test]
fn a_hover_on_a_second_of_fewer_process_groups_keeps_the_chart_under_the_pointer(
    cx: &mut TestAppContext,
) {
    // Goal: the App's chart stays under the pointer while a hover shows a second whose App has
    // fewer process groups than the newest, so the table above it shrinks.
    // Method: open the Apps page over Example, read where its CPU chart lies, hover the third
    // second before the window's clock, at which only the worker group ran, and read it again.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);
    let newest = harness.driver.chart_bounds(APP_CPU_PLOT);

    harness
        .driver
        .hover_second_on(APP_CPU_PLOT, OPENED_SECOND - 3);

    assert_eq!(harness.driver.chart_bounds(APP_CPU_PLOT), newest);
    assert!(harness.driver.reading_is_visible("summary-card:CPU:20%"));
    harness.teardown();
}

#[gpui::test]
fn a_hover_on_a_second_of_more_process_groups_keeps_the_chart_under_the_pointer(
    cx: &mut TestAppContext,
) {
    // Goal: the App's chart stays under the pointer while a hover shows a second whose App has
    // more process groups than the newest, so the table above it grows.
    // Method: open the Apps page over Example, read where its CPU chart lies, hover the second
    // before the newest, at which the renderer group ran too, and read it again.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);
    let newest = harness.driver.chart_bounds(APP_CPU_PLOT);

    harness
        .driver
        .hover_second_on(APP_CPU_PLOT, OPENED_SECOND - 2);

    assert_eq!(harness.driver.chart_bounds(APP_CPU_PLOT), newest);
    harness.driver.expect_visible(&HOVERED_DETAILS);
    harness.teardown();
}

#[gpui::test]
fn a_hover_on_a_scrolled_page_keeps_the_chart_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: the App's chart stays under the pointer while a hover changes the table above it on
    // a page a person scrolled down to the chart.
    // Method: open the Apps page over Example in a window 900 points tall, wheel the App's CPU
    // chart into view, hover the third second before the window's clock, at which only the
    // worker group ran, and compare where the chart lies and read the second the page shows.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);
    harness.driver.scroll_to_app_cpu();
    let newest = harness.driver.chart_bounds(APP_CPU_PLOT);

    harness
        .driver
        .hover_second_on(APP_CPU_PLOT, OPENED_SECOND - 3);

    assert_eq!(harness.driver.chart_bounds(APP_CPU_PLOT), newest);
    assert_eq!(harness.driver.page_shown_second(), Some(OPENED_SECOND - 3));
    harness.teardown();
}

#[gpui::test]
fn a_wheel_before_the_next_frame_scrolls_from_where_a_hover_left_the_chart(
    cx: &mut TestAppContext,
) {
    // Goal: the wheel moves the page by its own distance even when a hover's end changed the
    // table above the chart since the window last drew, so the chart never jumps as the
    // pointer crosses it.
    // Method: scroll the App's CPU chart into view, hover the second before the newest, whose
    // table has a group more, then leave the plot and turn the wheel in one turn, before the
    // window draws, and compare where the chart lies with where the hover held it.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);
    harness.driver.scroll_to_app_cpu();
    harness
        .driver
        .hover_second_on(APP_CPU_PLOT, OPENED_SECOND - 2);
    let hovered = harness.driver.chart_bounds(APP_CPU_PLOT);

    harness
        .driver
        .leave_and_wheel_before_drawing(gpui::px(24.0));

    assert_eq!(
        harness.driver.chart_bounds(APP_CPU_PLOT).top(),
        hovered.top() - gpui::px(24.0)
    );
    harness.teardown();
}

#[gpui::test]
fn leaving_a_hover_and_scrolling_to_the_end_shows_the_page_s_last_chart(cx: &mut TestAppContext) {
    // Goal: a hover at the end of the page keeps blank room below the last chart to hold that
    // chart under the pointer while the table above it shrinks, and the end of the hover removes
    // that room, so scrolling to the end shows the last chart where it stood before the hover.
    // Method: in a window that leaves the page 20 points to scroll, fewer than the table's row
    // the hover takes away, scroll to the end of the page and read where the App's power chart
    // lies, hover that chart at the third second before the window's clock, at which the table
    // has a group fewer, and see the chart stay, then leave the plot, scroll to the end again and
    // compare.
    let mut harness = open_example(cx, &EXAMPLE_TICKS);
    harness.driver.resize_window(1536.0, 2374.0);
    harness.driver.leave_and_scroll_to_end();
    let end = harness.driver.chart_bounds(APP_POWER_CARD);
    harness
        .driver
        .hover_second_on(APP_POWER_PLOT, OPENED_SECOND - 3);
    assert_eq!(harness.driver.page_shown_second(), Some(OPENED_SECOND - 3));
    assert_eq!(harness.driver.chart_bounds(APP_POWER_CARD), end);

    harness.driver.leave_and_scroll_to_end();

    assert_eq!(harness.driver.chart_bounds(APP_POWER_CARD), end);
    harness.teardown();
}

/// The plot of the App's CPU chart.
const APP_CPU_PLOT: &str = "live-app-cpu-plot";

/// The card of the App's power chart, the last on the Apps page, and its plot.
const APP_POWER_CARD: &str = "chart-card:live-app-power";
const APP_POWER_PLOT: &str = "live-app-power-plot";

/// The disk reading of the worker group's row of the process group table.
const WORKER_DISK: &str = "executable-disk:hex:776f726b6572:0.0 B/s";

/// What the Apps page shows of Example at the newest second: its CPU and power cards and the
/// worker group's CPU cell.
const NEWEST_DETAILS: [&str; 3] = [
    "summary-card:CPU:125%",
    "summary-card:Process power:2 W",
    "120.0%",
];

/// What the Apps page shows of Example the second before the newest: its CPU and power cards,
/// the worker group's CPU cell and the renderer group's row.
const HOVERED_DETAILS: [&str; 4] = [
    "summary-card:CPU:70%",
    "summary-card:Process power:3 W",
    "60.0%",
    "executable-disk:hex:72656e6465726572:0.0 B/s",
];

/// A process of Example in a tick: its pid, its program and its readings.
type ExampleProcess = (i32, u32, [i64; PROCESS_READINGS]);

/// Example's four ticks up to the second before the window's clock: its worker and helper
/// groups, then the worker group alone, then a third worker process and a renderer group
/// beside them, then the worker and helper groups again.
const EXAMPLE_TICKS: [&[ExampleProcess]; 4] = [
    &[
        (10, 0, example_values(10, 1 << 29, 0)),
        (11, 0, example_values(10, 1 << 29, 0)),
        (12, 1, example_values(5, 0, 0)),
    ],
    &[
        (10, 0, example_values(10, 1 << 29, 0)),
        (11, 0, example_values(10, 1 << 29, 0)),
    ],
    &[
        (10, 0, example_values(20, 1 << 29, 1_000_000_000)),
        (11, 0, example_values(20, 1 << 29, 1_000_000_000)),
        (13, 0, example_values(20, 1 << 29, 1_000_000_000)),
        (12, 1, example_values(5, 0, 0)),
        (14, 2, example_values(5, 0, 0)),
    ],
    &[
        (10, 0, example_values(60, 1 << 30, 1_000_000_000)),
        (11, 0, example_values(60, 1 << 30, 1_000_000_000)),
        (12, 1, example_values(5, 0, 0)),
    ],
];

/// The readings of a process of Example that took `cpu` percent of a core, kept `resident`
/// bytes and spent `energy` nanojoules in the tick.
const fn example_values(cpu: i64, resident: i64, energy: i64) -> [i64; PROCESS_READINGS] {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = cpu * 10_000_000;
    values[RESIDENT_BYTES] = resident;
    values[ENERGY_NJ] = energy;
    values
}

/// Opens the Apps page over a tick of Example's processes for each of `ticks`, up to the second
/// before the window's clock, in a window wide and tall enough to show the whole page.
fn open_example(cx: &mut TestAppContext, ticks: &[&[ExampleProcess]]) -> InputHarness {
    let recording = InputHarness::recording();
    let first = OPENED_SECOND - u64::try_from(ticks.len()).unwrap();
    append_example_ticks(&recording, [1; 16], first, ticks);
    let mut harness = InputHarness::open_over(cx, "apps", recording);
    harness.driver.resize_window(1536.0, 4000.0);
    harness
}

fn append_example_ticks(
    recording: &std::path::Path,
    run: [u8; 16],
    first: u64,
    ticks: &[&[ExampleProcess]],
) {
    let mut appender = appender_start(&Recording::open(recording).unwrap(), run);
    let mut second = Second::new();
    for (tick, processes) in (0..).zip(ticks) {
        tick_at(&mut second, first + tick, tick);
        for &(pid, program, values) in *processes {
            second.processes.push(example_process(pid, program, values));
        }
        assert_eq!(appender.append(&second, example_program), Outcome::Written);
    }
    appender.close();
}

impl InputDriver {
    /// Fails unless each of `readings` is on the screen.
    fn expect_visible(&mut self, readings: &[&'static str]) {
        for reading in readings {
            assert!(self.reading_is_visible(reading), "{reading}");
        }
    }

    /// The title and the names of the lines of each of the App's charts.
    fn app_charts(&self) -> Vec<(String, Vec<String>)> {
        self.view.read_with(&self.context, |dashboard, _| {
            let charts = dashboard
                .panels
                .iter()
                .filter(|panel| panel.id.starts_with("live-app-"));
            charts
                .map(|panel| {
                    let names = panel.lines.iter().map(|line| line.name.clone());
                    (panel.title.clone(), names.collect())
                })
                .collect()
        })
    }

    /// Lays the page out 900 points tall and turns the wheel only as far as brings the bottom of
    /// the App's CPU plot into the window, so the page keeps room to scroll on. The plot lies
    /// below the window's first 900 points, which draw only what they show, so it is found
    /// before the window shrinks.
    fn scroll_to_app_cpu(&mut self) {
        let plot = crate::charts::plot_bounds(self.chart_bounds(APP_CPU_PLOT));
        self.resize_window(1536.0, 900.0);
        let distance = plot.bottom() - gpui::px(900.0 - 48.0);
        self.context.simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(gpui::px(185.0), gpui::px(700.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), -distance)),
            modifiers: Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        self.context.run_until_parked();
        let plot = crate::charts::plot_bounds(self.chart_bounds(APP_CPU_PLOT));
        assert!(plot.top() >= gpui::px(0.0));
        assert!(plot.bottom() <= gpui::px(900.0));
    }

    /// Moves the pointer off the App's CPU plot onto its card and turns the wheel there by
    /// `distance` in the same turn, so the window draws neither before the wheel.
    fn leave_and_wheel_before_drawing(&mut self, distance: gpui::Pixels) {
        let card = self.chart_bounds(APP_CPU_PLOT);
        let position = gpui::point(card.left() + gpui::px(2.0), card.center().y);
        self.context.update(|window, cx| {
            let moved = gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::none(),
            });
            window.dispatch_event(moved, cx);
            let wheel = gpui::PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
                position,
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), -distance)),
                modifiers: Modifiers::none(),
                touch_phase: gpui::TouchPhase::Moved,
            });
            window.dispatch_event(wheel, cx);
        });
        self.context.run_until_parked();
    }

    /// Moves the pointer onto the sidebar, off every plot, and wheels the page to its end.
    fn leave_and_scroll_to_end(&mut self) {
        self.context.simulate_mouse_move(
            gpui::point(gpui::px(20.0), gpui::px(450.0)),
            None,
            Modifiers::none(),
        );
        self.context.simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(gpui::px(185.0), gpui::px(450.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-10000.0))),
            modifiers: Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        self.context.run_until_parked();
    }
}
