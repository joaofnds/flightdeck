use gpui::TestAppContext;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, FOOTPRINT_BYTES, IDLE_WAKEUPS, PAGEINS,
    PROCESS_READINGS, RESIDENT_BYTES, Second, THREADS, USER_NS,
};

use super::apps_layout::{example_process, example_program};
use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit};
use crate::live_projection::files_projection::tests::{appender_start, tick_at};

#[gpui::test]
fn a_hover_on_the_process_group_charts_reads_every_chart_at_the_hovered_second(
    cx: &mut TestAppContext,
) {
    // Goal: a hover on a chart of the App's process groups reads every chart of them at the
    // hovered second, and leaving reads the newest second again.
    // Method: open the Apps page over Example, hover the second before the newest on the CPU
    // chart, read the worker group's legend on each of the eight charts, the CPU chart's
    // tooltip and the second each chart reads out, then leave for the sidebar and read them
    // again.
    let mut harness = open_example_groups(cx);

    harness
        .driver
        .hover_second_on(GROUPS_CPU_PLOT, OPENED_SECOND - 2);

    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-process-groups-cpu:worker:120%")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-process-groups-cpu:1:worker:120%")
    );
    harness.driver.expect_worker_legends(&HOVERED_LEGENDS);
    harness.driver.expect_groups_second(OPENED_SECOND - 2);
    harness
        .driver
        .leave_plot(GROUPS_CPU_PLOT, PlotExit::Sidebar);
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-process-groups-cpu:worker:240%")
    );
    harness.driver.expect_worker_legends(&NEWEST_LEGENDS);
    assert!(
        !harness
            .driver
            .reading_is_visible("chart-tooltip:live-process-groups-cpu")
    );
    harness.driver.expect_groups_second(OPENED_SECOND - 1);
    harness.teardown();
}

#[gpui::test]
fn a_process_group_s_small_rates_read_as_the_small_rates_they_are(cx: &mut TestAppContext) {
    // Goal: a process group that spends a hundred-thousandth of a core and a milliwatt reads so
    // in its legends, rather than as nothing.
    // Method: append five ticks of Example's worker spending 10 µs of CPU time and 1 mJ a second,
    // open the Apps page over them, and read the worker's CPU and power legends.
    let recording = InputHarness::recording();
    let mut appender = appender_start(&Recording::open(&recording).unwrap(), [1; 16]);
    let mut second = Second::new();
    for tick in 0..5 {
        tick_at(&mut second, OPENED_SECOND - 5 + tick, tick);
        let mut worker = [0; PROCESS_READINGS];
        worker[USER_NS] = 10_000;
        worker[ENERGY_NJ] = 1_000_000;
        second.processes.push(example_process(10, 0, worker));
        assert_eq!(appender.append(&second, example_program), Outcome::Written);
    }
    appender.close();

    let mut harness = InputHarness::open_over(cx, "apps", recording);
    harness.driver.resize_window(1536.0, 8000.0);

    for legend in [
        "chart-legend:live-process-groups-cpu:worker:0.001%",
        "chart-legend:live-process-groups-power:worker:1 mW",
    ] {
        assert!(harness.driver.reading_is_visible(legend), "{legend}");
    }
    harness.teardown();
}

#[gpui::test]
fn a_hover_on_a_missed_second_reads_no_process_group_reading(cx: &mut TestAppContext) {
    // Goal: a second the recording missed reads as unavailable on every chart of the App's
    // process groups, never as the newest reading, and leaving reads the newest second again.
    // Method: open the Apps page over Example, whose recording missed the fourth second before
    // the window's clock, hover that second on the CPU chart and read the worker group's legend
    // on each chart and the second each reads out, then leave for the sidebar and read them
    // again.
    let mut harness = open_example_groups(cx);

    harness
        .driver
        .hover_second_on(GROUPS_CPU_PLOT, OPENED_SECOND - 4);

    harness.driver.expect_worker_legends(&MISSED_LEGENDS);
    harness.driver.expect_groups_second(OPENED_SECOND - 4);
    harness
        .driver
        .leave_plot(GROUPS_CPU_PLOT, PlotExit::Sidebar);
    harness.driver.expect_worker_legends(&NEWEST_LEGENDS);
    harness.driver.expect_groups_second(OPENED_SECOND - 1);
    harness.teardown();
}

#[gpui::test]
fn a_process_groups_maximum_holds_the_second_that_read_it(cx: &mut TestAppContext) {
    // Goal: the Data table of a chart of the App's process groups holds the second of a group's
    // highest reading when a person picks it.
    // Method: open the Apps page over Example, whose worker group read the most from disk the
    // second before the newest, open the Disk chart's Data table, pick the worker group's
    // highest read and read the second the page holds.
    let mut harness = open_example_groups(cx);
    harness.driver.click("chart-data:live-process-groups-disk");

    harness
        .driver
        .click("chart-maximum:live-process-groups-disk:worker read");

    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 2));
    harness.teardown();
}

#[gpui::test]
fn the_data_table_and_a_legend_toggle_of_the_process_group_charts_keep_their_readings(
    cx: &mut TestAppContext,
) {
    // Goal: the Disk chart's Data table gives the worker group's readings, and hiding the
    // group's line on the CPU chart hides it there alone and changes no reading.
    // Method: open the Apps page over Example, whose worker group read 100 MB/s only before the
    // newest second. Read and close the Disk chart's Data table, click the worker group's
    // legend on the CPU chart, then check the hidden lines and the group's legends.
    let mut harness = open_example_groups(cx);
    assert!(!harness.driver.reading_is_visible("100 MB/s"));

    harness.driver.click("chart-data:live-process-groups-disk");

    assert!(harness.driver.chart_inspector_is_open());
    for text in ["100 MB/s", "40 MB/s"] {
        assert!(harness.driver.reading_is_visible(text), "{text}");
    }
    harness.driver.click("chart-data-close");
    harness
        .driver
        .click("chart-legend:live-process-groups-cpu:worker:240%");
    assert_eq!(
        harness.driver.hidden_lines("live-process-groups-cpu"),
        ["worker"]
    );
    assert!(
        harness
            .driver
            .hidden_lines("live-process-groups-disk")
            .is_empty()
    );
    harness.driver.expect_worker_legends(&NEWEST_LEGENDS);
    harness.teardown();
}

#[gpui::test]
fn the_process_group_charts_stack_as_the_prototypes_areas(cx: &mut TestAppContext) {
    // Goal: the App's process groups stack as filled areas, and disk keeps its two directions
    // apart as lines, as the prototype draws them.
    // Method: open the Apps page over Example and read each chart's stacking and fill.
    let harness = open_example_groups(cx);

    for id in GROUP_CHARTS {
        let drawn = harness
            .driver
            .panel_reading(id, |panel| (panel.stack, panel.fill));
        if id == "live-process-groups-disk" {
            assert_eq!(drawn, (Some(false), Some(0.1)));
        } else {
            assert_eq!(drawn, (Some(true), Some(0.45)), "{id}");
        }
    }
    harness.teardown();
}

/// The plot of the CPU chart of the App's process groups.
pub(super) const GROUPS_CPU_PLOT: &str = "live-process-groups-cpu-plot";

/// The eight charts of the App's process groups.
const GROUP_CHARTS: [&str; 8] = [
    "live-process-groups-cpu",
    "live-process-groups-resident",
    "live-process-groups-footprint",
    "live-process-groups-disk",
    "live-process-groups-power",
    "live-process-groups-wakeups",
    "live-process-groups-pageins",
    "live-process-groups-threads",
];

/// The worker group's legend on the charts other than CPU at the second before the newest.
const HOVERED_LEGENDS: [&str; 7] = [
    "chart-legend:live-process-groups-resident:worker:3 GiB",
    "chart-legend:live-process-groups-footprint:worker:5 GiB",
    "chart-legend:live-process-groups-disk:worker read:100 MB/s",
    "chart-legend:live-process-groups-power:worker:1 W",
    "chart-legend:live-process-groups-wakeups:worker:6 /s",
    "chart-legend:live-process-groups-pageins:worker:4 pages/s",
    "chart-legend:live-process-groups-threads:worker:8 threads",
];

/// The worker group's legend on the charts other than CPU at the newest second.
const NEWEST_LEGENDS: [&str; 7] = [
    "chart-legend:live-process-groups-resident:worker:6 GiB",
    "chart-legend:live-process-groups-footprint:worker:9 GiB",
    "chart-legend:live-process-groups-disk:worker read:40 MB/s",
    "chart-legend:live-process-groups-power:worker:2 W",
    "chart-legend:live-process-groups-wakeups:worker:12 /s",
    "chart-legend:live-process-groups-pageins:worker:8 pages/s",
    "chart-legend:live-process-groups-threads:worker:14 threads",
];

/// The worker group's legend on every chart at the second the recording missed.
const MISSED_LEGENDS: [&str; 8] = [
    "chart-legend:live-process-groups-cpu:worker:Unavailable",
    "chart-legend:live-process-groups-resident:worker:Unavailable",
    "chart-legend:live-process-groups-footprint:worker:Unavailable",
    "chart-legend:live-process-groups-disk:worker read:Unavailable",
    "chart-legend:live-process-groups-power:worker:Unavailable",
    "chart-legend:live-process-groups-wakeups:worker:Unavailable",
    "chart-legend:live-process-groups-pageins:worker:Unavailable",
    "chart-legend:live-process-groups-threads:worker:Unavailable",
];

/// What each of Example's two worker processes read in each of the five ticks of its
/// recording, from the fifth second before the window's clock to the newest, by reading index.
/// The recording misses the second tick. Each worker process reads half of the group's reading
/// in `HOVERED_LEGENDS` the second before the newest, and half of `NEWEST_LEGENDS` at the newest
/// second, so the group reads the most from disk the second before the newest.
const WORKER_READINGS: [Option<[(usize, i64); 9]>; 5] = [
    Some(worker_readings(10, 1 << 29, 1 << 29, 0, 0, 0, 0, 0, 1)),
    None,
    Some(worker_readings(10, 3 << 29, 5 << 29, 0, 0, 0, 0, 0, 4)),
    Some(worker_readings(
        60,
        3 << 29,
        5 << 29,
        500_000_000,
        3,
        2,
        50_000_000,
        10_000_000,
        4,
    )),
    Some(worker_readings(
        120,
        3 << 30,
        9 << 29,
        1_000_000_000,
        6,
        4,
        20_000_000,
        5_000_000,
        7,
    )),
];

/// The readings of a worker process that took `cpu` percent of a core, kept `resident` and
/// `footprint` bytes, spent `energy` nanojoules, woke `wakeups` times from idle, paged in
/// `pageins` pages, read `read` and wrote `written` bytes and ran `threads` threads.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is one reading of the fixture"
)]
const fn worker_readings(
    cpu: i64,
    resident: i64,
    footprint: i64,
    energy: i64,
    wakeups: i64,
    pageins: i64,
    read: i64,
    written: i64,
    threads: i64,
) -> [(usize, i64); 9] {
    [
        (USER_NS, cpu * 10_000_000),
        (RESIDENT_BYTES, resident),
        (FOOTPRINT_BYTES, footprint),
        (ENERGY_NJ, energy),
        (IDLE_WAKEUPS, wakeups),
        (PAGEINS, pageins),
        (DISK_READ_BYTES, read),
        (DISK_WRITTEN_BYTES, written),
        (THREADS, threads),
    ]
}

/// Opens the Apps page over Example's recording and lays it out wide and tall enough to show
/// every chart of its process groups.
pub(super) fn open_example_groups(cx: &mut TestAppContext) -> InputHarness {
    let recording = InputHarness::recording();
    append_example_groups(&Recording::open(&recording).unwrap());
    let mut harness = InputHarness::open_over(cx, "apps", recording);
    harness.driver.resize_window(1536.0, 8000.0);
    harness
}

/// Appends the ticks of `WORKER_READINGS` from the fifth second before the window's clock, each
/// with Example's two worker processes and a helper that takes 5% of a core and keeps 256 MiB.
fn append_example_groups(recording: &Recording) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();

    for (tick, readings) in (0..).zip(WORKER_READINGS) {
        let Some(readings) = readings else { continue };
        tick_at(&mut second, OPENED_SECOND - 5 + tick, tick);
        let mut worker = [0; PROCESS_READINGS];
        for (index, value) in readings {
            worker[index] = value;
        }
        let mut helper = [0; PROCESS_READINGS];
        helper[USER_NS] = 50_000_000;
        helper[RESIDENT_BYTES] = 1 << 28;
        helper[THREADS] = 1;
        second.processes.push(example_process(10, 0, worker));
        second.processes.push(example_process(11, 0, worker));
        second.processes.push(example_process(12, 1, helper));
        assert_eq!(appender.append(&second, example_program), Outcome::Written);
    }
    appender.close();
}

impl InputDriver {
    /// What `read` reads of the page's chart `id`.
    pub(super) fn panel_reading<T>(
        &self,
        id: &str,
        read: impl FnOnce(&crate::data::Panel) -> T,
    ) -> T {
        self.view.read_with(&self.context, |dashboard, _| {
            read(
                dashboard
                    .panels
                    .iter()
                    .find(|panel| panel.id == id)
                    .unwrap(),
            )
        })
    }

    fn chart_inspector_is_open(&self) -> bool {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.chart_inspector.is_some()
        })
    }

    fn hidden_lines(&self, id: &str) -> Vec<String> {
        self.view.read_with(&self.context, |dashboard, _| {
            let panel = dashboard
                .panels
                .iter()
                .find(|panel| panel.id == id)
                .unwrap();
            dashboard.chart_look(panel).hidden.to_vec()
        })
    }

    fn expect_worker_legends(&mut self, legends: &[&'static str]) {
        for legend in legends {
            assert!(self.reading_is_visible(legend), "{legend}");
        }
    }

    /// Asserts that each chart of the App's process groups reads out `expected`.
    fn expect_groups_second(&self, expected: u64) {
        for id in GROUP_CHARTS {
            assert_eq!(
                self.chart_accessibility_reading(id).0,
                Some(expected),
                "{id}"
            );
        }
    }
}
