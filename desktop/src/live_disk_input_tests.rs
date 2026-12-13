use gpui::{TestAppContext, px};
use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Absence, Attribution, DISK_READ_BYTES, PROCESS_READINGS, ProcessIdentity, Second,
    SecondProcess, Usage,
};

use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit};
use crate::live_projection::files_projection::tests::{appender_start, files_value, tick_at};

/// The bundles of the two Apps the recordings hold, Alpha's and Bravo's.
const APPS: [&[u8]; 2] = [b"/Applications/Alpha.app", b"/Applications/Bravo.app"];

/// The bytes Alpha and Bravo read in each second up to the newest, where the second before the
/// newest is the one Bravo reads more in, and the fourth before it a missed tick.
const TWO_APPS_READING: [Option<[Option<i64>; 2]>; 6] = [
    Some([Some(1_000_000), Some(500_000)]),
    Some([Some(2_000_000), Some(1_000_000)]),
    None,
    Some([Some(2_000_000), Some(1_000_000)]),
    Some([Some(3_000_000), Some(4_000_000)]),
    Some([Some(4_000_000), Some(2_000_000)]),
];

#[gpui::test]
fn storage_ranks_the_apps_disk_io_of_the_newest_second(cx: &mut TestAppContext) {
    // Goal: the Storage page ranks the Apps by the bytes they read in the newest second.
    // Method: open Storage over Alpha reading 4 MB and Bravo 2 MB in the newest second, then
    // read the Disk I/O ranking.
    let mut harness = open_storage_over(cx, &TWO_APPS_READING);

    assert!(
        harness
            .driver
            .reading_is_visible("ranking:Disk I/O:Alpha:4 MB/s")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("ranking:Disk I/O:Bravo:2 MB/s")
    );
    harness.teardown();
}

#[gpui::test]
fn a_storage_hover_ranks_the_hovered_second_and_its_exit_restores_the_newest(
    cx: &mut TestAppContext,
) {
    // Goal: a hover on the Storage throughput chart ranks the Apps of the hovered second, and
    // leaving the chart ranks the newest second's again. Method: hover the second before the
    // newest, in which Bravo reads 4 MB and Alpha 3 MB, read the ranking, leave for the sidebar
    // and read it again.
    let mut harness = open_storage_over(cx, &TWO_APPS_READING);
    harness
        .driver
        .hover_previous_second_on("live-storage-throughput-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("ranking:Disk I/O:Bravo:4 MB/s")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("ranking:Disk I/O:Alpha:4 MB/s")
    );
    harness
        .driver
        .leave_plot("live-storage-throughput-plot", PlotExit::Sidebar);
    assert!(
        harness
            .driver
            .reading_is_visible("ranking:Disk I/O:Alpha:4 MB/s")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("ranking:Disk I/O:Bravo:4 MB/s")
    );
    harness.teardown();
}

#[gpui::test]
fn a_missed_second_ranks_no_app(cx: &mut TestAppContext) {
    // Goal: a second the collector missed ranks no App, rather than another second's Apps or a
    // wait for readings that will not come. Method: hover the missed second on the Storage
    // throughput chart, then read the ranking card.
    let mut harness = open_storage_over(cx, &TWO_APPS_READING);
    let missed = harness
        .driver
        .second_position("live-storage-throughput-plot", 896.5 / 900.0);

    harness.driver.hover_position(missed);

    assert!(
        harness
            .driver
            .reading_is_visible("App totals unavailable at this observation")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("ranking:Disk I/O:Alpha:4 MB/s")
    );
    harness.teardown();
}

#[gpui::test]
fn disk_attribution_follows_the_machine_charts_and_keeps_the_responsive_ranking_pair(
    cx: &mut TestAppContext,
) {
    // Goal: the Disk by App row sits below the machine's charts, with its ranking beside the
    // chart down to 640 points wide and below it under that. Method: read the cards' bounds at
    // 1320, 640 and 639 points wide.
    let mut harness = open_storage_over(cx, &TWO_APPS_READING);
    harness.driver.assert_disk_attribution_layout(false);

    harness.driver.resize_disk_attribution(640.0);
    harness.driver.assert_disk_attribution_layout(false);
    harness.driver.resize_disk_attribution(639.0);
    harness.driver.assert_disk_attribution_layout(true);
    harness.teardown();
}

#[gpui::test]
fn a_missed_second_reads_unavailable_and_the_exit_restores_the_newest(cx: &mut TestAppContext) {
    // Goal: the Disk by App chart reads a missed second as unavailable rather than borrowing
    // another second's rate, and leaving the chart removes its tooltip and reads the newest
    // second again. Method: hover the missed second, read Alpha's legend, leave for the
    // sidebar, then read the tooltip and the legend.
    let mut harness = open_storage_over(cx, &TWO_APPS_READING);
    let missed = harness
        .driver
        .second_position("live-disk-apps-plot", 896.5 / 900.0);
    harness.driver.hover_position(missed);

    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-disk-apps:Alpha:Unavailable")
    );
    harness
        .driver
        .leave_plot("live-disk-apps-plot", PlotExit::Sidebar);
    assert!(
        !harness
            .driver
            .reading_is_visible("chart-tooltip:live-disk-apps")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-disk-apps:Alpha:4 MB/s")
    );
    harness.teardown();
}

#[gpui::test]
fn disk_attribution_tooltip_keeps_the_legend_order_when_a_later_app_reads_higher(
    cx: &mut TestAppContext,
) {
    // Goal: the tooltip lists the Apps in the legend's order, so a row stays where the reader
    // found it. Method: hover the second before the newest, in which Bravo, second in the
    // legend, reads more than Alpha, then read the tooltip's rows.
    let mut harness = open_storage_over(cx, &TWO_APPS_READING);

    harness
        .driver
        .hover_previous_second_on("live-disk-apps-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-disk-apps:1:Alpha:3 MB/s")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-disk-apps:2:Bravo:4 MB/s")
    );
    harness.teardown();
}

#[gpui::test]
fn disk_attribution_tooltip_keeps_rows_for_apps_without_a_reading(cx: &mut TestAppContext) {
    // Goal: the tooltip keeps a row for each App whose reading macOS refused, so the reader sees
    // the reading is missing rather than the App gone. Method: hover the second before the
    // newest, in which neither App's bytes were read, then read the tooltip's rows.
    let mut harness = open_storage_over(
        cx,
        &[
            Some([Some(1_000_000), Some(500_000)]),
            Some([Some(2_000_000), Some(1_000_000)]),
            Some([None, None]),
            Some([Some(4_000_000), Some(2_000_000)]),
        ],
    );

    harness
        .driver
        .hover_previous_second_on("live-disk-apps-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-disk-apps:1:Alpha:Unavailable")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-disk-apps:2:Bravo:Unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn an_app_ranked_at_an_arrow_stepped_second_opens_at_that_second(cx: &mut TestAppContext) {
    // Goal: an App picked from the ranking of a second reached by arrow keys opens on the Apps
    // page at that second. Method: step left on the Disk by App chart, hold the second with
    // Enter, click Alpha's ranking, then read the page, the held second and the App it shows.
    let mut harness = open_storage_over(cx, &TWO_APPS_READING);
    harness.driver.step_left_on_disk_apps();
    harness.driver.press("enter");

    harness
        .driver
        .click_ranked_app("ranking:Disk I/O:Alpha:3 MB/s");

    harness.driver.assert_app_opened(APPS[0], OPENED_SECOND - 2);
    harness.teardown();
}

#[gpui::test]
fn disk_attribution_data_keeps_tiny_rates_and_native_legend_switches(cx: &mut TestAppContext) {
    // Goal: the Data table keeps a rate of a few bytes a second, and the legend's Space and Enter
    // hide and show the App. Method: open the Data of Alpha reading 10 bytes a second, then
    // hide and show Alpha with the legend's keys, reading the Data after each.
    let mut harness = open_storage_over(
        cx,
        &[
            Some([Some(10), Some(4_000_000)]),
            Some([Some(10), Some(4_000_000)]),
            Some([Some(10), Some(4_000_000)]),
        ],
    );
    harness
        .driver
        .disk_chart_control("chart-data:live-disk-apps");
    assert!(harness.driver.reading_is_visible("10 B/s"));
    harness.driver.disk_chart_control("chart-data-close");
    harness.driver.focus_disk_legend();

    harness.driver.press("space");
    harness.driver.release_disk_legend_key("space");
    harness
        .driver
        .disk_chart_control("chart-data:live-disk-apps");

    assert!(!harness.driver.reading_is_visible("10 B/s"));
    harness.driver.disk_chart_control("chart-data-close");
    harness.driver.focus_disk_legend();
    harness.driver.press("enter");
    harness.driver.release_disk_legend_key("enter");
    harness
        .driver
        .disk_chart_control("chart-data:live-disk-apps");
    assert!(harness.driver.reading_is_visible("10 B/s"));
    harness.teardown();
}

/// Opens the Storage page 1320 points wide over a run whose ticks end the second before the
/// window opens, one a second, each holding the bytes `reads` names for Alpha and Bravo.
fn open_storage_over(cx: &mut TestAppContext, reads: &[Option<[Option<i64>; 2]>]) -> InputHarness {
    let recording = InputHarness::recording();
    let first = OPENED_SECOND - u64::try_from(reads.len()).unwrap();
    append_disk_apps(&Recording::open(&recording).unwrap(), first, reads);

    let mut harness = InputHarness::open_over(cx, "storage", recording);
    harness.driver.resize_disk_attribution(1320.0);
    harness
}

/// Appends a tick of run 1 at each wall second from `first`, where an entry of `reads` is a
/// tick, none a missed one. Each tick reads the Mac's one disk reading 8 MB and writing 1 MB,
/// and the one process of each of Alpha and Bravo reading the bytes the tick names for it, none
/// where macOS refused that reading.
fn append_disk_apps(recording: &Recording, first: u64, reads: &[Option<[Option<i64>; 2]>]) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();

    for (tick, reads) in (0..).zip(reads) {
        let Some(reads) = reads else {
            continue;
        };
        tick_at(&mut second, first + tick, tick);
        second.machine.extend([
            files_value("disks_scan_state", 0, 0.0),
            files_value("disk_failed", 0, 0.0),
            files_value("disk_read_bytes", 0, 8_000_000.0),
            files_value("disk_written_bytes", 0, 1_000_000.0),
        ]);
        second.machine.sort_by_key(|value| value.series);
        for (program, read) in (0..).zip(reads) {
            second.processes.push(disk_process(program, *read));
        }
        let outcome = appender.append(&second, |program| Program {
            executable_name: b"app",
            app_path: Some(APPS[usize::try_from(program).unwrap()]),
        });
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// The one process of program `program`, which read `read` bytes, or whose bytes macOS refused.
fn disk_process(program: u32, read: Option<i64>) -> SecondProcess {
    let mut readings = [0; PROCESS_READINGS];
    readings[DISK_READ_BYTES] = read.unwrap_or(0);
    let mut usage = Usage::read(readings);
    if read.is_none() {
        usage.withhold(DISK_READ_BYTES, Absence::Refused);
    }

    SecondProcess {
        identity: ProcessIdentity {
            pid: 100 + i32::try_from(program).unwrap(),
            unique_id: 100 + u64::from(program),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage,
        attribution: Attribution::App,
    }
}

impl InputDriver {
    fn resize_disk_attribution(&mut self, width: f32) {
        self.context
            .simulate_resize(gpui::size(px(width), px(5000.0)));
        self.context.run_until_parked();
    }

    fn assert_disk_attribution_layout(&mut self, narrow: bool) {
        let machine = self.chart_bounds("chart-card:live-storage-errors");
        let row = self.chart_bounds("attribution-row:live-disk-apps");
        let history = self.chart_bounds("chart-card:live-disk-apps");
        let ranking = self.chart_bounds("attribution-ranking:live-disk-apps");
        assert!(machine.bottom() < row.top());
        if narrow {
            assert_eq!(ranking.top() - history.bottom(), px(8.0));
        } else {
            assert_eq!(ranking.left() - history.right(), px(8.0));
            assert_eq!(ranking.top(), history.top());
        }
    }

    /// Focuses the Disk by App chart with a right press, which holds no second, and steps it a
    /// second left.
    fn step_left_on_disk_apps(&mut self) {
        let bounds = self.chart_bounds("live-disk-apps-plot");
        self.context.simulate_mouse_down(
            bounds.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::none(),
        );
        self.context.simulate_mouse_up(
            bounds.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::none(),
        );
        self.press("left");
    }

    /// Asserts the page shows the Apps page of the App of bundle `bundle` at `second`.
    pub(super) fn assert_app_opened(&self, bundle: &[u8], second: u64) {
        let app = crate::live_request::AppKey {
            kind: "bundle".into(),
            bytes_hex: crate::live_request::app_key_bytes_hex(bundle),
        };

        self.view.read_with(&self.context, |dashboard, _| {
            assert_eq!(dashboard.request.route, "apps");
            assert_eq!(dashboard.request.second, Some(second));
            assert_eq!(dashboard.request.app, Some(app));
        });
    }

    fn disk_chart_control(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).unwrap();
        self.context
            .simulate_click(bounds.center(), gpui::Modifiers::none());
        self.context.run_until_parked();
    }

    fn focus_disk_legend(&mut self) {
        let bounds = self
            .context
            .debug_bounds("chart-legend:live-disk-apps:Alpha:10 B/s")
            .unwrap();
        self.context.simulate_mouse_down(
            bounds.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::none(),
        );
        self.context.simulate_mouse_up(
            bounds.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::none(),
        );
        self.context.run_until_parked();
    }

    fn release_disk_legend_key(&mut self, key: &str) {
        self.context.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        self.context.run_until_parked();
    }
}
