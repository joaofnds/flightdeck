use std::path::PathBuf;

use gpui::TestAppContext;
use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Attribution, DISK_READ_BYTES, ENERGY_NJ, MachineValue, PROCESS_READINGS, ProcessIdentity,
    RESIDENT_BYTES, Second, SecondProcess, USER_NS, Usage,
};
use serde_json::json;

use super::super::LiveDashboard;
use super::FilesChart;
use super::tests::{MORNING, SECOND_NS, now_second, page_from_files, wall_second};
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_projection::{APPS_POWER_KEY, OVERVIEW_PLOT_PIXELS};
use crate::time_range::Range;

const STEADY: &str = "/Applications/Steady.app";
const SURGE: &str = "/Applications/Surge.app";

macro_rules! chart_by_app_cases {
    ($($name:ident, $route:literal, $id:literal, $reading:expr, [$steady:expr, $surge:expr],
        [$steady_drawn:expr, $surge_drawn:expr];)*) => {$(
        #[test]
        fn $name() {
            // Goal: the page's chart by App draws from the files the Apps that led its range on
            // lines of their own, after Other and highest first, each in the chart's unit
            // (TASK-224.6 scenario 7).
            // Method: append ticks 0 to 5 of one run, Steady's process at one reading each tick
            // and Surge's at four times it in ticks 4 and 5 alone, and read the last four seconds
            // a second after the newest, where Surge's mean, and its highest, rank it above
            // Steady.
            let path = recording_of_apps((stringify!($name), 6), $reading, [$steady, $surge]);
            let mut chart = FilesChart::new(path);

            let read = chart.read($route, Range::Last(4), wall_second(MORNING + 6));

            assert_eq!(read, Ok(true));
            assert_eq!(
                app_lines(&chart, $id),
                Some(vec![
                    ("Other".into(), vec![None; 4]),
                    ("Surge".into(), vec![None, None, Some($surge_drawn), Some($surge_drawn)]),
                    ("Steady".into(), vec![Some($steady_drawn); 4]),
                ])
            );
        }
    )*};
}

chart_by_app_cases! {
    the_cpu_page_draws_its_chart_by_app_from_the_files, "cpu", "live-cpu-apps", USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS], [50.0, 200.0];
    the_storage_page_draws_its_chart_by_app_from_the_files, "storage", "live-disk-apps",
        DISK_READ_BYTES, [500_000, 2_000_000], [0.5, 2.0];
    the_energy_page_draws_its_chart_by_app_from_the_files, "energy", "live-power-apps",
        ENERGY_NJ, [500_000_000, 2_000_000_000], [0.5, 2.0];
    the_memory_page_draws_its_chart_by_app_from_the_files, "memory",
        "live-memory-app-resident", RESIDENT_BYTES, [1 << 29, 1 << 31], [0.5, 2.0];
    the_overview_draws_its_cpu_chart_by_app_from_the_files, "overview", "live-cpu-apps",
        USER_NS, [SECOND_NS / 2, 2 * SECOND_NS], [50.0, 200.0];
    the_overview_draws_its_memory_chart_by_app_from_the_files, "overview",
        "live-memory-app-resident", RESIDENT_BYTES, [1 << 29, 1 << 31], [0.5, 2.0];
    the_overview_draws_its_disk_chart_by_app_from_the_files, "overview", "live-disk-apps",
        DISK_READ_BYTES, [500_000, 2_000_000], [0.5, 2.0];
    the_overview_draws_its_energy_chart_by_app_from_the_files, "overview", "live-power-apps",
        ENERGY_NJ, [500_000_000, 2_000_000_000], [0.5, 2.0];
}

macro_rules! whole_mac_total_cases {
    ($($name:ident, $route:literal, $id:literal, $expected:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the CPU and Disk I/O charts by App draw from the files the whole Mac's total
            // as a dashed line beside the Apps, on the Apps' scale, and the other charts by App
            // draw none (TASK-224.6 scenario 7).
            // Method: append ticks 0 to 5, each with two CPUs at 50% and 25% busy and a disk
            // reading 1 MB and writing 2 MB, and read the last four seconds a second after the
            // newest.
            let path = recording_of_apps((stringify!($name), 6), USER_NS, [1, 1]);
            let mut chart = FilesChart::new(path);

            chart.read($route, Range::Last(4), wall_second(MORNING + 6)).unwrap();

            let expected: Vec<(&str, f32)> = $expected;
            assert_eq!(
                dashed_lines(&chart, $id),
                Some(
                    expected
                        .into_iter()
                        .map(|(name, value)| (name.to_owned(), vec![Some(value); 4]))
                        .collect()
                )
            );
        }
    )*};
}

whole_mac_total_cases! {
    the_cpu_chart_by_app_draws_every_cpu_s_busy_share_added_up, "cpu", "live-cpu-apps",
        vec![("All CPU", 75.0)];
    the_disk_chart_by_app_draws_the_bytes_every_disk_read_and_wrote, "storage",
        "live-disk-apps", vec![("All disk I/O", 3.0)];
    the_power_chart_by_app_draws_no_whole_mac_total, "energy", "live-power-apps", vec![];
    the_memory_chart_by_app_draws_no_whole_mac_total, "memory", "live-memory-app-resident",
        vec![];
}

macro_rules! app_chart_reading_cases {
    ($($name:ident, $route:literal, $id:literal, $reading:expr, $values:expr, $expected:expr;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: the reading of a chart by App the files draw names every App added up at the
            // newest second, from the files' own lines, and the whole Mac's total beside it where
            // the chart draws one (TASK-224.6 scenario 7).
            // Method: append six ticks ending a second ago, Steady's process at one reading each
            // tick and Surge's at four times it in the last two, open the page over the files,
            // tick it, and read the end of the chart's accessibility reading, after the second it names.
            let first = now_second() - 6;
            let recording = recording_of_apps_from((stringify!($name), 6), first, $reading, $values);
            let page = page_from_files(cx, $route, recording);

            page.update(cx, LiveDashboard::tick);

            let reading = page.read_with(cx, |page, _| {
                let panel = page.panels.iter().find(|panel| panel.id == $id).unwrap();
                page.chart_accessibility_reading(panel).1
            });
            let expected: &[&str] = &$expected;
            let parts: Vec<&str> = reading.split("; ").collect();
            assert_eq!(parts[parts.len().saturating_sub(expected.len())..], *expected);
        }
    )*};
}

app_chart_reading_cases! {
    the_cpu_chart_by_app_reads_every_app_and_all_cpu_from_the_files, "cpu", "live-cpu-apps",
        USER_NS, [SECOND_NS / 2, 2 * SECOND_NS], ["250% all Apps", "All CPU: 75%"];
    the_disk_chart_by_app_reads_every_app_and_all_disk_io_from_the_files, "storage",
        "live-disk-apps", DISK_READ_BYTES, [500_000, 2_000_000],
        ["2.5 MB/s all Apps", "All disk I/O: 3 MB/s"];
    the_power_chart_by_app_reads_every_app_from_the_files, "energy", "live-power-apps",
        ENERGY_NJ, [500_000_000, 2_000_000_000], ["2.5 W all Apps"];
    the_memory_chart_by_app_reads_every_app_from_the_files, "memory",
        "live-memory-app-resident", RESIDENT_BYTES, [1 << 29, 1 << 31], ["2.5 GiB all Apps"];
}

macro_rules! process_power_cases {
    ($($name:ident, $ticks:literal, $range:expr, $plot_pixels:expr, $shown:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the Energy page's Process power card reads from the files the power every App
            // spent at the second the readouts read, the newest, whatever the charts read
            // (TASK-224.6 scenario 7).
            // Method: append `$ticks` ticks, Steady's process spending half a joule each second
            // and Surge's two joules in the last two, and read the page with the charts `$shown`
            // names in view, or every chart where it names none, on a plot `$plot_pixels` wide over
            // `$range` a second after the newest, whose readouts read the last tick.
            let path = recording_of_apps(
                (stringify!($name), $ticks),
                ENERGY_NJ,
                [500_000_000, 2_000_000_000],
            );
            let mut chart = FilesChart::new(path);
            chart.plot_pixels = $plot_pixels;
            let shown: Option<&[&str]> = $shown;
            chart.shown = shown.map(|ids| ids.iter().map(|id| (*id).to_owned()).collect());

            chart.read("energy", $range, wall_second(MORNING + $ticks)).unwrap();

            assert_eq!(
                chart.summary.as_ref().map(|summary| &summary[APPS_POWER_KEY]),
                Some(&json!(2.5))
            );
        }
    )*};
}

process_power_cases! {
    the_energy_page_reads_the_power_every_app_spent_at_its_newest_second, 6, Range::Last(4),
        OVERVIEW_PLOT_PIXELS, None;
    // Ninety pixels draw 15 minutes in ten-second spans, of which 30 ticks fill three.
    the_energy_page_reads_the_power_every_app_spent_where_its_charts_read_spans, 30,
        Range::History, 90, None;
    the_energy_page_reads_the_power_every_app_spent_with_its_chart_by_app_out_of_view, 6,
        Range::Last(4), OVERVIEW_PLOT_PIXELS, Some(&["live-power"]);
}

/// A recording of ticks 0 up to `ticks` of one run, a second apart from `MORNING`, as
/// `recording_of_apps_from` appends them.
fn recording_of_apps(label_and_ticks: (&str, u64), reading: usize, values: [u64; 2]) -> PathBuf {
    recording_of_apps_from(label_and_ticks, MORNING, reading, values)
}

/// A recording of ticks 0 up to `ticks` of one run, a second apart from wall second `first`, each
/// reading the Mac's power, two CPUs at 50% and 25% busy and one disk reading 1 MB and writing
/// 2 MB, in which Steady's process reads `steady` in process reading `reading` each tick, and
/// Surge's reads `surge` in the last two ticks alone.
fn recording_of_apps_from(
    (label, ticks): (&str, u64),
    first: u64,
    reading: usize,
    [steady, surge]: [u64; 2],
) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..ticks {
        tick_at(&mut second, first + tick, tick);
        second.machine.push(files_value("power_watts", 0, 17.5));
        second.machine.extend(whole_mac_busy_and_disk());
        let surging = (tick + 2 >= ticks).then_some(surge);
        for (program, value) in (0_u32..).zip([Some(steady), surging]) {
            let Some(value) = value else {
                continue;
            };
            let mut values = [0; PROCESS_READINGS];
            values[reading] = i64::try_from(value).unwrap();
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid: 100 + i32::try_from(program).unwrap(),
                    unique_id: 100 + u64::from(program),
                    pid_version: 0,
                    start_awake_ns: 0,
                },
                program,
                usage: Usage::read(values),
                attribution: Attribution::App,
            });
        }
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// The readings of a second of two CPUs at 50% and 25% busy and one disk, of a complete scan,
/// reading 1 MB and writing 2 MB.
fn whole_mac_busy_and_disk() -> Vec<MachineValue> {
    let mut machine = Vec::new();
    for (cpu, busy) in [(0, 50.0), (1, 25.0)] {
        machine.push(files_value("cpu_user_ticks", cpu, busy));
        machine.push(files_value("cpu_system_ticks", cpu, 0.0));
        machine.push(files_value("cpu_nice_ticks", cpu, 0.0));
        machine.push(files_value("cpu_idle_ticks", cpu, 100.0 - busy));
    }
    machine.extend([
        files_value("disks_scan_state", 0, 0.0),
        files_value("disk_failed", 0, 0.0),
        files_value("disk_read_bytes", 0, 1_000_000.0),
        files_value("disk_written_bytes", 0, 2_000_000.0),
    ]);
    machine
}

/// Program 0 runs from Steady's bundle and program 1 from Surge's.
fn two_apps(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (b"steady".as_slice(), STEADY.as_bytes()),
        _ => (b"surge".as_slice(), SURGE.as_bytes()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}

/// The name and values of each dashed line of `chart`'s chart `id`, none where it drew no such
/// chart.
fn dashed_lines(chart: &FilesChart, id: &str) -> Option<Vec<(String, Vec<Option<f32>>)>> {
    let panel = chart.panels.iter().find(|panel| panel.id == id)?;
    let lines = panel.lines.iter().filter(|line| line.dashed == Some(true));
    Some(
        lines
            .map(|line| (line.name.clone(), line.values.clone()))
            .collect(),
    )
}

/// The name and values of each line of `chart`'s chart `id` but its dashed reference, none where
/// it drew no such chart.
fn app_lines(chart: &FilesChart, id: &str) -> Option<Vec<(String, Vec<Option<f32>>)>> {
    let panel = chart.panels.iter().find(|panel| panel.id == id)?;
    let lines = panel.lines.iter().filter(|line| line.dashed != Some(true));
    Some(
        lines
            .map(|line| (line.name.clone(), line.values.clone()))
            .collect(),
    )
}
