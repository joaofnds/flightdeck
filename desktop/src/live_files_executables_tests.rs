use std::path::PathBuf;

use gpui::{Entity, TestAppContext};
use recording_files::second::{
    Attribution, DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, FOOTPRINT_BYTES, IDLE_WAKEUPS,
    PROCESS_READINGS, RESIDENT_BYTES, THREADS, USER_NS,
};

use super::app_list_tests::bundle_key;
use super::apps_tests::{STEADY, SURGE, recording_of_processes};
use super::groups_tests::{Readings, executable_filter, recording_of_programs, steady_groups};
use super::tests::{MORNING, app_chosen, wall_second, window_from_files_after};
use super::{FilesChart, Laid};
use crate::live_dashboard::{LiveDashboard, Row};
use crate::live_executables::COLUMNS;
use crate::time_range::Range;

/// What a process read each second: its CPU time, resident memory, footprint, energy, disk bytes
/// read and written, idle wakeups and threads.
struct ProcessReadings {
    user_ns: i64,
    resident_bytes: i64,
    footprint_bytes: i64,
    energy_nj: i64,
    disk_read_bytes: i64,
    disk_written_bytes: i64,
    idle_wakeups: i64,
    threads: i64,
}

/// Half a core, half a gibibyte resident, half a watt, half a megabyte of disk a second.
const MAIN_READINGS: ProcessReadings = ProcessReadings {
    user_ns: 500_000_000,
    resident_bytes: 1 << 29,
    footprint_bytes: 1 << 28,
    energy_nj: 500_000_000,
    disk_read_bytes: 300_000,
    disk_written_bytes: 200_000,
    idle_wakeups: 10,
    threads: 8,
};

/// A quarter of a core, a gibibyte resident, a quarter of a watt, a megabyte read a second.
const HELPER_READINGS: ProcessReadings = ProcessReadings {
    user_ns: 250_000_000,
    resident_bytes: 1 << 30,
    footprint_bytes: 1 << 29,
    energy_nj: 250_000_000,
    disk_read_bytes: 1_000_000,
    disk_written_bytes: 0,
    idle_wakeups: 4,
    threads: 3,
};

/// Two cores and more of everything, in another App.
const SURGE_READINGS: ProcessReadings = ProcessReadings {
    user_ns: 2_000_000_000,
    resident_bytes: 1 << 31,
    footprint_bytes: 1 << 30,
    energy_nj: 2_000_000_000,
    disk_read_bytes: 2_000_000,
    disk_written_bytes: 1_000_000,
    idle_wakeups: 50,
    threads: 40,
};

#[test]
fn the_apps_page_lists_the_chosen_app_s_process_groups_at_the_newest_second_from_the_files() {
    // Goal: the Apps page's process group table lists from the files each process group of the
    // chosen App at the newest second, highest CPU first, with its processes and readings as
    // the worker's table shows them, and no other App's group (TASK-224.6 scenario 16).
    // Method: append ticks 0 to 5 of Steady's main process, its helper, which uses less CPU, and
    // Surge's process, choose Steady, read the Apps page's last four seconds a second after the
    // newest, and read the table's cells.
    let path = recording_of_steady_groups("the_apps_page_lists_the_chosen_app_s_groups");
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    assert_eq!(table_rows(&chart), steady_table());
}

#[test]
fn the_apps_page_lists_the_chosen_app_s_process_groups_where_its_charts_read_spans() {
    // Goal: the Apps page lists the chosen App's process groups at the newest second from the
    // files where its charts read spans rather than seconds, as over the 15 minutes of history
    // (TASK-224.6 scenario 17).
    // Method: append ticks 0 to 5 of Steady's main process, its helper and Surge's process,
    // choose Steady, read the Apps page over its 15 minutes of history on a plot 90 pixels wide,
    // which draws ten-second spans, a second after the newest, and read the table's cells.
    let path = recording_of_steady_groups("the_apps_page_lists_the_chosen_app_s_groups_spans");
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 90;

    chart
        .read(
            "apps",
            Laid::Newest(Range::History),
            wall_second(MORNING + 6),
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    assert_eq!(table_rows(&chart), steady_table());
}

#[test]
fn a_process_group_counts_its_processes_and_marks_a_reading_some_of_them_lack() {
    // Goal: a process group of the table counts each of its processes, and marks a reading as
    // partial where the files did not know it of some of them, as the worker's table does
    // (TASK-224.6 scenario 18).
    // Method: append ticks 0 to 5, each with two of Surge's processes of one executable, at two
    // cores and at one core, the second of which exec'd so the collector withheld its CPU time,
    // choose Surge, read the Apps page's last four seconds a second after the newest, and read
    // the group's processes and CPU cell.
    let processes = [
        (101, 1, 2_000_000_000, Attribution::App),
        (102, 1, 1_000_000_000, Attribution::WithheldAcrossExec),
    ];
    let path = recording_of_processes("a_process_group_counts_its_processes", &processes);
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(Some(&bundle_key(SURGE))),
        )
        .unwrap();

    let cpu: Vec<(String, u32, String)> = chart
        .executables
        .iter()
        .map(|group| {
            (
                group.name.clone(),
                group.instances,
                group.metrics()[0].clone(),
            )
        })
        .collect();
    assert_eq!(cpu, [("surge".to_owned(), 2, "200.0% *".to_owned())]);
}

#[gpui::test]
fn the_apps_page_shows_the_files_process_group_table_where_the_worker_gave_no_reading(
    cx: &mut TestAppContext,
) {
    // Goal: the Apps page shows the process group table from the files whether or not the worker
    // gave the page a reading, as it lists the Apps (TASK-224.6 scenario 19).
    // Method: append ticks 0 to 5 of Steady's main process, its helper and Surge's process, open
    // the Apps page over the files with Steady chosen in a window whose worker reads nothing, and
    // read the name of the group of each row of the table.
    let recording = recording_of_steady_groups("the_apps_page_shows_the_files_process_group");
    let (page, mut context) = window_from_files_after(cx, "apps", recording, MORNING + 6, |page| {
        page.request.app = Some(bundle_key(STEADY));
    });

    let names = table_names(&page, &context);

    assert_eq!(names, ["steady", "steady helper"]);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_process_group_table_s_heading_names_the_app_the_files_drew(cx: &mut TestAppContext) {
    // Goal: the heading of the process group table the files fill names the App whose groups it
    // lists, where the worker gave the page no reading to name it (TASK-224.6 scenario 20).
    // Method: append ticks 0 to 5 of Steady's main process, its helper and Surge's process, open
    // the Apps page over the files with Steady chosen in a window whose worker reads nothing, and
    // read the page's headings of what an App runs.
    let recording = recording_of_steady_groups("the_process_group_table_s_heading_names");
    let (page, mut context) = window_from_files_after(cx, "apps", recording, MORNING + 6, |page| {
        page.request.app = Some(bundle_key(STEADY));
    });

    let headings: Vec<String> = page.read_with(&context, |page, _| {
        let headings = page.rows.iter().filter_map(|row| match row {
            Row::Heading(heading) if heading.starts_with("Inside ") => Some(heading.clone()),
            _ => None,
        });
        headings.collect()
    });

    assert_eq!(headings, ["Inside Steady"]);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_app_picker_counts_the_process_groups_the_files_list_at_their_second(
    cx: &mut TestAppContext,
) {
    // Goal: the line beside the App picker counts the process groups the files list and names
    // their second, where the worker gave the page no reading (TASK-224.6 scenario 34).
    // Method: append ticks 0 to 5 of Steady's main process, its helper and Surge's process, open
    // the Apps page over the files with Steady chosen in a window whose worker reads nothing, and
    // look for the line naming two groups at the newest second.
    let recording = recording_of_steady_groups("the_app_picker_counts_the_files_groups");
    let context_line = format!(
        "app-context:2 process groups at {}",
        crate::live_presentation::clock(MORNING + 5, true)
    );

    let (page, mut context) = window_from_files_after(cx, "apps", recording, MORNING + 6, |page| {
        page.request.app = Some(bundle_key(STEADY));
    });

    let shown = context.debug_bounds(context_line.clone().leak()).is_some();
    assert!(shown, "{context_line}");
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn naming_a_process_group_on_a_page_the_files_draw_leaves_none_of_every_group_s_charts(
    cx: &mut TestAppContext,
) {
    // Goal: naming a process group where the files draw the Apps page draws the group's own
    // charts and leaves none of the charts of every group, as the worker's answer did, though
    // the page now asks the worker nothing (TASK-224.6 scenario 35).
    // Method: append ticks 0 to 5 of Steady's main process, its helper and Surge's process, open
    // the Apps page over the files with Steady chosen in a window whose worker reads nothing,
    // name the helper's group, draw, and count the page's charts of every group and of the
    // named one.
    let recording = recording_of_steady_groups("naming_a_process_group_leaves_none");
    let (page, mut context) = window_from_files_after(cx, "apps", recording, MORNING + 6, |page| {
        page.request.app = Some(bundle_key(STEADY));
    });

    page.update(&mut context, |page, _| {
        page.select_executable(Some(executable_filter(b"steady helper")));
    });
    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();

    let counts = page.read_with(&context, |page, _| {
        let ids = page.panels.iter().map(|panel| panel.id.as_str());
        let every = ids
            .clone()
            .filter(|id| id.starts_with("live-process-groups-"));
        let named = ids.filter(|id| id.starts_with(crate::live_process_history::PANEL_PREFIX));
        (every.count(), named.count())
    });
    assert_eq!(counts, (0, 8));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

/// The name of the group of each row of the process group table `page` shows.
fn table_names(page: &Entity<LiveDashboard>, context: &gpui::VisualTestContext) -> Vec<String> {
    page.read_with(context, |page, _| {
        let groups = page.rows.iter().filter_map(|row| match row {
            Row::Executable(index) => page.reading_executables().get(*index),
            _ => None,
        });
        groups.map(|group| group.name.clone()).collect()
    })
}

/// A recording of ticks 0 to 5 of Steady's main process, its helper and Surge's process.
fn recording_of_steady_groups(label: &str) -> PathBuf {
    let processes = [
        (0, readings(&MAIN_READINGS)),
        (1, readings(&HELPER_READINGS)),
        (2, readings(&SURGE_READINGS)),
    ];
    recording_of_programs(label, steady_groups, &processes)
}

/// The table of Steady's groups at a second of `recording_of_steady_groups`: its main process,
/// then its helper, which uses less CPU.
fn steady_table() -> Vec<TableRow> {
    let main = [
        "50.0%",
        "0.50 GiB",
        "0.25 GiB",
        "500.0 kB/s",
        "500 mW",
        "10.0",
        "8",
    ];
    let helper = [
        "25.0%", "1.00 GiB", "0.50 GiB", "1.0 MB/s", "250 mW", "4.0", "3",
    ];
    vec![
        row("hex:737465616479", "steady", main),
        row(
            &executable_filter(b"steady helper"),
            "steady helper",
            helper,
        ),
    ]
}

/// A row of the table: its group's key, its name, its processes and its cells.
type TableRow = (String, String, u32, [String; COLUMNS.len()]);

/// The table's rows the files gave: each group's key, its name, its processes and its cells.
fn table_rows(chart: &FilesChart) -> Vec<TableRow> {
    chart
        .executables
        .iter()
        .map(|group| {
            (
                group.key.clone(),
                group.name.clone(),
                group.instances,
                group.metrics(),
            )
        })
        .collect()
}

/// The row of the group of one process keyed `key` and named `name`, whose cells are `cells`.
fn row(key: &str, name: &str, cells: [&str; COLUMNS.len()]) -> TableRow {
    (key.to_owned(), name.to_owned(), 1, cells.map(str::to_owned))
}

/// `process`'s readings in the places of a process's readings.
fn readings(process: &ProcessReadings) -> Readings {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = process.user_ns;
    values[RESIDENT_BYTES] = process.resident_bytes;
    values[FOOTPRINT_BYTES] = process.footprint_bytes;
    values[ENERGY_NJ] = process.energy_nj;
    values[DISK_READ_BYTES] = process.disk_read_bytes;
    values[DISK_WRITTEN_BYTES] = process.disk_written_bytes;
    values[IDLE_WAKEUPS] = process.idle_wakeups;
    values[THREADS] = process.threads;
    values
}
