use model::programs::Program;
use recording_files::second::{
    Attribution, DISK_READ_BYTES, PROCESS_READINGS, ProcessIdentity, SecondProcess, USER_NS, Usage,
};

use super::*;

#[gpui::test]
fn machine_cpu_reference_follows_hover_and_restores_on_exit(cx: &mut TestAppContext) {
    // Goal: the dashed All CPU line reads the hovered second beside the Apps, and the newest once
    // the pointer leaves. Method: hover the second before the newest, then leave for the sidebar.
    let mut harness = open_over_machine_and_app(cx, b"Steady");
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-cpu-apps:All CPU:120%")
    );

    harness
        .driver
        .hover_previous_second_on("live-cpu-apps-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-cpu-apps:All CPU:30%")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-cpu-apps:2:All CPU:30%")
    );
    let (second, reading) = harness.driver.chart_accessibility_reading("live-cpu-apps");
    assert_eq!(second, Some(OPENED_SECOND - 2));
    assert!(reading.ends_with("2% all Apps; All CPU: 30%"), "{reading}");
    harness
        .driver
        .leave_plot("live-cpu-apps-plot", PlotExit::Sidebar);
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-cpu-apps:All CPU:120%")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-cpu-apps:Steady:3%")
    );
    harness.teardown();
}

#[gpui::test]
fn machine_disk_reference_follows_hover_apart_from_the_app_bytes(cx: &mut TestAppContext) {
    // Goal: the dashed All disk I/O line and the Apps' bytes each read the hovered second, and
    // the newest once the pointer leaves. Method: hover the second before the newest, then leave.
    let mut harness = open_over_machine_and_app(cx, b"Steady");
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-disk-apps:All disk I/O:6 MB/s")
    );

    harness
        .driver
        .hover_previous_second_on("live-disk-apps-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-disk-apps:All disk I/O:1.5 MB/s")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-disk-apps:2:All disk I/O:1.5 MB/s")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-disk-apps:Steady:1 MB/s")
    );
    let (second, reading) = harness.driver.chart_accessibility_reading("live-disk-apps");
    assert_eq!(second, Some(OPENED_SECOND - 2));
    assert!(
        reading.ends_with("1 MB/s all Apps; All disk I/O: 1.5 MB/s"),
        "{reading}"
    );
    harness
        .driver
        .leave_plot("live-disk-apps-plot", PlotExit::Sidebar);
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-disk-apps:All disk I/O:6 MB/s")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-disk-apps:Steady:1.5 MB/s")
    );
    harness.teardown();
}

#[gpui::test]
fn machine_references_withhold_neighboring_readings_at_a_missed_second(cx: &mut TestAppContext) {
    // Goal: at a second the recording missed, the dashed lines read nothing rather than a
    // neighbor's reading. Method: record two runs a second apart and hover the second between.
    let recording = InputHarness::recording();
    let opened = Recording::open(&recording).unwrap();
    append_machine_and_app(&opened, [1; 16], b"Steady", OPENED_SECOND - 7);
    append_machine_and_app(&opened, [2; 16], b"Steady", OPENED_SECOND - 3);
    let mut harness = InputHarness::open_over(cx, "overview", recording);
    harness.driver.show_overview_at(1100.0);
    let gap = harness
        .driver
        .second_position("live-disk-apps-plot", 896.5 / 900.0);

    harness.driver.hover_position(gap);

    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-disk-apps:All disk I/O:Unavailable")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-cpu-apps:All CPU:Unavailable")
    );
    let (second, reading) = harness.driver.chart_accessibility_reading("live-cpu-apps");
    assert_eq!(second, Some(OPENED_SECOND - 4));
    assert!(
        reading.ends_with("Unavailable; All CPU: Unavailable"),
        "{reading}"
    );
    harness
        .driver
        .leave_plot("live-disk-apps-plot", PlotExit::Sidebar);
    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-disk-apps:All disk I/O:6 MB/s")
    );
    harness.teardown();
}

#[gpui::test]
fn machine_reference_data_reports_the_selected_reference_value(cx: &mut TestAppContext) {
    // Goal: the Disk history's Data table lists the dashed All disk I/O line beside the Apps.
    // Method: open the table from the chart's Data control.
    let mut harness = open_over_machine_and_app(cx, b"Steady");

    harness
        .driver
        .click_resident_legend("chart-data:live-disk-apps");

    assert!(harness.driver.reading_is_visible("All disk I/O"));
    assert!(harness.driver.reading_is_visible("6 MB/s"));
    assert!(harness.driver.reading_is_visible("1.5 MB/s"));
    harness.teardown();
}

macro_rules! machine_visibility_case {
    ($name:ident, $app:literal, $reference_legend:literal, $data:literal, $reference:literal,
        $app_reading:literal) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: hiding a dashed whole-Mac line hides it alone, even beside an App of its
            // name. Method: open over an App named as the line, hide the line from its legend,
            // and read the chart's Data table.
            let mut harness = open_over_machine_and_app(cx, $app);

            harness.driver.click_resident_legend($reference_legend);

            harness.driver.click_resident_legend($data);
            assert!(!harness.driver.reading_is_visible($reference));
            assert!(harness.driver.reading_is_visible($app_reading));
            harness.teardown();
        }
    };
}

machine_visibility_case!(
    machine_cpu_visibility_survives_an_app_of_its_name,
    b"All CPU",
    "chart-legend:live-cpu-apps:All CPU:120%",
    "chart-data:live-cpu-apps",
    "120%",
    "3%"
);
machine_visibility_case!(
    machine_disk_visibility_survives_an_app_of_its_name,
    b"All disk I/O",
    "chart-legend:live-disk-apps:All disk I/O:6 MB/s",
    "chart-data:live-disk-apps",
    "6 MB/s",
    "1.5 MB/s"
);

/// Opens Overview, its four App histories laid out at 1100 wide, over the three seconds before
/// the window's clock as `append_machine_and_app` records them for the App run from `name`.
fn open_over_machine_and_app(cx: &mut TestAppContext, name: &'static [u8]) -> InputHarness {
    let recording = InputHarness::recording();
    append_machine_and_app(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        name,
        OPENED_SECOND - 3,
    );

    let mut harness = InputHarness::open_over(cx, "overview", recording);
    harness.driver.show_overview_at(1100.0);
    harness
}

/// Appends ticks 0 to 2 of run `run` from wall second `first`, in which the Mac's two CPUs are 75%,
/// 30% and 120% busy in all, its disk reads and writes 3, 1.5 and 6 MB, and the one process of
/// the App run from executable `name` spends 1%, 2% and 3% of a core and reads 0.5, 1 and 1.5 MB.
fn append_machine_and_app(recording: &Recording, run: [u8; 16], name: &'static [u8], first: u64) {
    let mut appender = appender_start(recording, run);
    let mut second = Second::new();

    for (tick, [busy_first, busy_second, read, written]) in (0..).zip([
        [50.0, 25.0, 1_000_000.0, 2_000_000.0],
        [20.0, 10.0, 1_000_000.0, 500_000.0],
        [80.0, 40.0, 4_000_000.0, 2_000_000.0],
    ]) {
        second.clear();
        second.tick = Tick {
            tick,
            wall_ns: (first + tick) * SECOND_NS,
            continuous_ns: (tick + 1) * SECOND_NS,
            awake_ns: (tick + 1) * SECOND_NS,
            elapsed_ns: (tick > 0).then_some(SECOND_NS),
            sources: 0,
        };
        for (cpu, busy) in [(0, busy_first), (1, busy_second)] {
            second.machine.extend([
                files_value("cpu_user_ticks", cpu, busy),
                files_value("cpu_system_ticks", cpu, 0.0),
                files_value("cpu_nice_ticks", cpu, 0.0),
                files_value("cpu_idle_ticks", cpu, 100.0 - busy),
            ]);
        }
        second.machine.extend([
            files_value("disks_scan_state", 0, 0.0),
            files_value("disk_failed", 0, 0.0),
            files_value("disk_read_bytes", 0, read),
            files_value("disk_written_bytes", 0, written),
        ]);
        second.machine.sort_by_key(|value| value.series);
        let mut readings = [0; PROCESS_READINGS];
        let growth = i64::try_from(tick + 1).unwrap();
        readings[USER_NS] = 10_000_000 * growth;
        readings[DISK_READ_BYTES] = 500_000 * growth;
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: 100,
                unique_id: 100,
                pid_version: 0,
                start_awake_ns: 0,
            },
            program: 0,
            usage: Usage::read(readings),
            attribution: Attribution::App,
        });
        let outcome = appender.append(&second, |_| Program {
            executable_name: name,
            app_path: None,
        });
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}
