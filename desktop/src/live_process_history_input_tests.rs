use gpui::TestAppContext;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{PROCESS_READINGS, RESIDENT_BYTES, Second, USER_NS};

use super::all_groups::{GROUPS_CPU_PLOT, open_example_groups};
use super::apps_layout::{example_process, example_program};
use super::{InputDriver, OPENED_SECOND, PlotExit};
use crate::live_projection::files_projection::tests::{appender_start, tick_at};

#[gpui::test]
fn a_drag_before_the_held_second_counts_the_dragged_interval(cx: &mut TestAppContext) {
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");

    harness.driver.drag_across(NAMED_CPU_PLOT, 0.25, 0.75);

    let driver = &harness.driver;
    let status = driver
        .view
        .read_with(&driver.context, |page, _| page.incident_status());
    assert_eq!(
        status.as_deref(),
        Some("CPU samples · 0 measured · 0 unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn a_drag_ending_at_the_newest_tick_counts_the_entire_stretch(cx: &mut TestAppContext) {
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");
    let driver = &mut harness.driver;
    driver.view.update(&mut driver.context, |page, cx| {
        page.select_range(
            crate::time_range::Range::Between {
                first: OPENED_SECOND - 20,
                last: OPENED_SECOND - 1,
            },
            cx,
        );
    });
    driver.context.run_until_parked();

    let status = driver
        .view
        .read_with(&driver.context, |page, _| page.incident_status());
    assert_eq!(
        status.as_deref(),
        Some("CPU samples · 4 measured · 4 unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn inspecting_a_second_before_the_visible_minute_counts_that_second(cx: &mut TestAppContext) {
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    driver.collect_helper_alone(70);
    driver.show_range(crate::time_range::Range::Last(60));

    driver.select_second(OPENED_SECOND - 2);
    driver.context.run_until_parked();

    let status = driver
        .view
        .read_with(&driver.context, |page, _| page.incident_status());
    assert_eq!(
        status.as_deref(),
        Some("CPU samples · 2 measured · 0 unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn inspecting_after_a_drag_counts_the_chosen_reading(cx: &mut TestAppContext) {
    let mut harness = open_example_groups(cx);
    let driver = &mut harness.driver;
    driver.name_group("worker");
    driver.drag_across(NAMED_CPU_PLOT, 0.25, 0.75);

    driver.select_second(OPENED_SECOND - 2);
    driver.context.run_until_parked();

    let status = driver
        .view
        .read_with(&driver.context, |page, _| page.incident_status());
    assert_eq!(
        status.as_deref(),
        Some("CPU samples · 2 measured · 0 unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn the_selected_group_counts_only_cpu_samples_in_the_selected_interval(cx: &mut TestAppContext) {
    // Two workers miss a tick. Inspect one good second, then change to the single helper.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");
    let range = harness
        .driver
        .reading_is_visible("process-history-state:CPU samples · 4 measured · 4 unavailable");

    harness
        .driver
        .hover_second_on(NAMED_CPU_PLOT, OPENED_SECOND - 2);
    let held = harness
        .driver
        .reading_is_visible("process-history-state:CPU samples · 2 measured · 0 unavailable");
    harness.driver.leave_plot(NAMED_CPU_PLOT, PlotExit::Sidebar);
    harness.driver.name_group("helper");
    let helper = harness
        .driver
        .reading_is_visible("process-history-state:CPU samples · 2 measured · 2 unavailable");

    assert!(range);
    assert!(held);
    assert!(helper);
    harness.teardown();
}

#[gpui::test]
fn a_named_process_group_reads_its_charts_and_the_app_s_at_the_hovered_second(
    cx: &mut TestAppContext,
) {
    // Goal: the charts of a named process group read the group at the hovered second and the
    // newest, and the App's charts below them read the whole App at the same second.
    // Method: open the Apps page over Example, name its worker group with the picker, read the
    // group's and the App's chart readings, hover the second before the newest on the group's
    // CPU chart and read them again, then leave for the sidebar and read them a third time.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");
    harness.driver.expect_readings(&NAMED_NEWEST_READINGS);

    harness
        .driver
        .hover_second_on(NAMED_CPU_PLOT, OPENED_SECOND - 2);

    harness.driver.expect_readings(&NAMED_HOVERED_READINGS);
    harness.driver.leave_plot(NAMED_CPU_PLOT, PlotExit::Sidebar);
    harness.driver.expect_readings(&NAMED_NEWEST_READINGS);
    harness.teardown();
}

#[gpui::test]
fn a_named_process_group_s_data_table_counts_the_seconds_it_read(cx: &mut TestAppContext) {
    // Goal: the Data table of a named group's chart says how many of the seconds it draws read
    // the group, so a second the recording missed counts as one without a reading.
    // Method: open the Apps page over Example, whose recording read the worker group at three
    // of the four seconds its CPU chart draws, name the group with the picker, open the CPU
    // chart's Data table and read its samples column.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");

    harness.driver.click("chart-data:live-process-group-cpu");

    assert!(harness.driver.reading_is_visible("Available samples"));
    assert!(harness.driver.reading_is_visible("3 / 4"));
    harness.teardown();
}

#[gpui::test]
fn a_named_process_group_stays_named_and_drawn_after_its_processes_exit(cx: &mut TestAppContext) {
    // Goal: a named group whose processes have all exited stays named, and its charts keep
    // drawing the seconds the group ran.
    // Method: open the Apps page over Example, name its worker group with the picker, append
    // two later seconds of a restarted collector in which only the helper runs, let the
    // clock pass them, and read the page's named group and its CPU chart's line.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");

    harness.driver.collect_helper_alone(2);

    assert_eq!(harness.driver.named_group().as_deref(), Some(WORKER_FILTER));
    let drawn = harness
        .driver
        .panel_reading("live-process-group-cpu", |panel| {
            panel.lines[0].values.clone()
        });
    assert!(drawn.contains(&Some(240.0)), "{drawn:?}");
    harness.teardown();
}

#[gpui::test]
fn the_process_group_picker_names_a_group_by_name(cx: &mut TestAppContext) {
    // Goal: the picker above the charts lists the App's groups by name and names the one a
    // person picks, as the prototype's does.
    // Method: open the Apps page over Example, read the picker, open it, pick the helper group,
    // and read the page's named group, the picker and whether its list stays open.
    let mut harness = open_example_groups(cx);
    assert!(
        harness
            .driver
            .reading_is_visible("process-group-picker:All process groups")
    );

    harness.driver.name_group("helper");

    assert_eq!(
        harness.driver.named_group().as_deref(),
        Some("hex:68656c706572")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("process-group-picker:helper")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("process-group-option:worker")
    );
    harness.teardown();
}

#[gpui::test]
fn every_process_group_in_the_picker_clears_the_named_group(cx: &mut TestAppContext) {
    // Goal: picking every group clears the named group, so the page draws its charts of every
    // group again in place of the named group's, and the App's charts stay.
    // Method: open the Apps page over Example, name its worker group with the picker, then pick
    // every group in the picker and read the page's named group and which charts it draws.
    let mut harness = open_example_groups(cx);
    harness.driver.name_group("worker");

    harness.driver.click("process-group-picker");
    harness.driver.click("all-process-groups");

    assert_eq!(harness.driver.named_group(), None);
    assert!(!harness.driver.reading_is_visible(NAMED_CPU_PLOT));
    assert!(harness.driver.reading_is_visible(GROUPS_CPU_PLOT));
    assert!(harness.driver.reading_is_visible("live-app-cpu-plot"));
    harness.teardown();
}

#[gpui::test]
fn the_process_group_table_keeps_its_cells_in_the_order_of_its_columns(cx: &mut TestAppContext) {
    // Goal: a group's row of the process group table gives its idle wakeups before its
    // threads, on the row's own line, and gives no page-ins.
    // Method: open the Apps page over Example, whose worker group wakes 12 times a second, runs
    // 14 threads and pages in 8 pages a second at the newest second, and compare the bounds of
    // the worker row's cells.
    let mut harness = open_example_groups(cx);

    let row = harness.driver.chart_bounds(WORKER_ROW);
    let wakeups = harness.driver.chart_bounds("12.0");
    let threads = harness.driver.chart_bounds("14");

    assert_eq!(wakeups.center().y, row.center().y);
    assert_eq!(threads.center().y, row.center().y);
    assert!(wakeups.right() <= threads.left());
    assert!(!harness.driver.reading_is_visible("8 pages/s"));
    harness.teardown();
}

/// The plot of the named process group's CPU chart.
const NAMED_CPU_PLOT: &str = "live-process-group-cpu-plot";

/// The page's filter of the worker group.
const WORKER_FILTER: &str = "hex:776f726b6572";

/// The disk reading of the worker group's row of the process group table at the newest second.
const WORKER_ROW: &str = "executable-disk:hex:776f726b6572:50.0 MB/s";

/// The named worker group's readings and Example's CPU at the newest second.
const NAMED_NEWEST_READINGS: [&str; 5] = [
    "chart-reading:live-process-group-cpu:240%",
    "chart-reading:live-process-group-wakeups:12 /s",
    "chart-reading:live-process-group-pageins:8 pages/s",
    "chart-reading:live-process-group-threads:14 threads",
    "chart-reading:live-app-cpu:245%",
];

/// The named worker group's readings and Example's CPU the second before the newest.
const NAMED_HOVERED_READINGS: [&str; 5] = [
    "chart-reading:live-process-group-cpu:120%",
    "chart-reading:live-process-group-wakeups:6 /s",
    "chart-reading:live-process-group-pageins:4 pages/s",
    "chart-reading:live-process-group-threads:8 threads",
    "chart-reading:live-app-cpu:125%",
];

impl InputDriver {
    /// Names the App's group `name` with the picker above its charts, as a person does.
    fn name_group(&mut self, name: &str) {
        self.click("process-group-picker");
        let option: &'static str = Box::leak(format!("process-group-option:{name}").into());
        self.click(option);
    }

    /// The page's filter of the process group it names, none where it names none.
    fn named_group(&self) -> Option<String> {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.request.executable.clone()
        })
    }

    fn expect_readings(&mut self, readings: &[&'static str]) {
        for reading in readings {
            assert!(self.reading_is_visible(reading), "{reading}");
        }
    }

    /// Appends `seconds` from the window's clock through a restarted collector, in which only
    /// Example's helper runs, and lets the clock pass them.
    fn collect_helper_alone(&mut self, seconds: u64) {
        let recording = Recording::open(&self.shown_recording()).unwrap();
        let mut appender = appender_start(&recording, [2; 16]);
        let mut second = Second::new();
        let mut helper = [0; PROCESS_READINGS];
        helper[USER_NS] = 50_000_000;
        helper[RESIDENT_BYTES] = 1 << 28;
        for tick in 0..seconds {
            tick_at(&mut second, self.clock_second.get() + tick, tick);
            second.processes.push(example_process(12, 1, helper));
            assert_eq!(appender.append(&second, example_program), Outcome::Written);
        }
        appender.close();
        self.pass_seconds(seconds);
    }
}
