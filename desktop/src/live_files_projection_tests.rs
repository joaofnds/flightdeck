use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::SystemTime;

use model::programs::Program;
use num_traits::ToPrimitive;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::facts::{Facts, Level as PerformanceLevel, facts_encode};
use recording_files::lifecycle::{Appender, AppenderStart, Outcome, Recording, Run, Shared};
use recording_files::machine::{CORE_STATE_STRIDE, DisksScan, Kind, code, machine_reading};
use recording_files::read::{Points, Reader, ReadingName};
use recording_files::second::{
    Attribution, Label, MachineValue, NetworkBytes, NetworkRow, PROCESS_READINGS, ProcessIdentity,
    Second, SecondProcess, Series, Tick, Usage,
};

use super::{OVERVIEW_PLOT_PIXELS, PageOf, Shown, line_of, newest_end, page_lines, page_panels};
use crate::chart_axes::TimeWindow;
use crate::data::{Panel, Peak, Thinning};
use crate::live_graphs::shipped;
use crate::live_projection::{FANS_ID, Specification, SummaryPoints, empty_panels, specifications};
use crate::live_routes::ROUTES;
use recording_files::lines::Line;

const SECOND_NS: u64 = 1_000_000_000;
/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;
/// The wall second the Mac these tests record booted at, before every second they record.
pub(crate) const BOOT_WALL_SECOND: u64 = 1_796_000_000;

#[test]
fn the_overview_s_cpu_chart_draws_each_second_the_files_hold_and_breaks_at_a_restart() {
    // Goal: the Overview's CPU chart draws from a recording whose readings exist only in its
    // files, each level named as the files' facts name it (TASK-224 AC #2).
    // Method: append three seconds of one run and, two seconds later, three of another, of two
    // CPUs on a chip whose facts name one Super and one Performance CPU, read the newest sixteen
    // minutes, and draw the chart.
    let path = recording_path("files-cpu");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING);
    append_run(&recording, [2; 16], MORNING + 5);
    let newest = MORNING + 7;
    let minutes = newest + 1 - 960..newest + 1;
    let mut points = Points::new(&page_lines(page("overview"), Shown::Every));
    Reader::new()
        .read(&path, minutes.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = cpu_panel(&points, minutes);

    let lines: Vec<_> = panel
        .lines
        .iter()
        .map(|line| (line.name.as_str(), line.values.clone()))
        .collect();
    assert_eq!(panel.id, "live-cpu");
    assert_eq!(
        lines,
        [
            ("All cores", ran([15.0, 30.0])),
            ("Performance", ran([10.0, 20.0])),
            ("Super", ran([20.0, 40.0])),
        ]
    );
    assert_eq!(
        panel.window,
        Some(TimeWindow {
            first: newest - 959,
            span: 960
        })
    );
    assert_eq!(
        panel.positions,
        Some(
            [952.0, 953.0, 954.0, 957.0, 958.0, 959.0]
                .map(|second| second / 960.0)
                .to_vec()
        )
    );
    assert_eq!(panel.segments, Some(vec![0, 0, 0, 1, 1, 1]));
    assert_eq!(
        panel.places.as_deref(),
        Some(
            &[
                place(1, 0, 0),
                place(1, 1, 1),
                place(1, 2, 2),
                place(2, 0, 5),
                place(2, 1, 6),
                place(2, 2, 7)
            ][..]
        )
    );
    assert_eq!(panel.selected_index, Some(5));
}

#[test]
fn a_frequency_line_distinguishes_idle_cores_from_missing_clocks_in_the_visible_range() {
    // Read one core at 3 GHz around an idle tick and a tick with no states.
    // Crop off the baseline to check that the idle tick follows its reading.
    let path = recording_path("files-idle-frequency");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for (tick, active) in (0..).zip([Some(0), Some(10), Some(0), None, Some(20)]) {
        tick_at(&mut second, MORNING + tick, tick);
        if let Some(value) = active {
            let series = Series {
                reading: code("core_state_active_ns"),
                instance: CORE_STATE_STRIDE,
            };
            second.machine.push(MachineValue { series, value });
            second.labels.push(Label {
                series,
                number: 3_000_000,
                text: 0..0,
            });
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let mut points = Points::new(&page_lines(page("cpu"), Shown::Every));
    Reader::new()
        .read(
            &path,
            MORNING..MORNING + 5,
            OVERVIEW_PLOT_PIXELS,
            &mut points,
        )
        .unwrap();

    let panels = page_panels(
        page("cpu"),
        &points,
        &[],
        MORNING + 1..MORNING + 5,
        Shown::Every,
        None,
        None,
    )
    .unwrap();
    let panel = panels
        .iter()
        .find(|panel| panel.id == super::super::FREQUENCY_ID)
        .unwrap();
    let line = &panel.lines[1];

    assert_eq!(line.values, [Some(3.0), None, None, Some(3.0)]);
    assert_eq!(
        [0, 1, 2, 3].map(|index| line.idle_at(index)),
        [false, true, false, false]
    );
    assert!(!panel.lines[0].idle_at(1));
}

#[test]
fn the_chart_draws_every_second_of_its_range() {
    // Goal: a chart draws the seconds its range covers, so a range past the sixteen minutes a
    // chart once drew in full detail shows every second read for it.
    // Method: append a run twenty minutes before another, read the hour before the newest
    // second, and draw the chart of that hour.
    let path = recording_path("files-hour");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING - 1200);
    append_run(&recording, [2; 16], MORNING);
    let newest = MORNING + 2;
    let hour = newest + 1 - 3600..newest + 1;
    let mut points = Points::new(&page_lines(page("overview"), Shown::Every));
    Reader::new()
        .read(&path, hour.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = cpu_panel(&points, hour);

    assert_eq!(
        panel.window,
        Some(TimeWindow {
            first: newest + 1 - 3600,
            span: 3600
        })
    );
    assert_eq!(panel.segments, Some(vec![0, 0, 0, 1, 1, 1]));
}

#[test]
fn the_chart_leaves_out_the_points_before_its_first_second() {
    // Goal: a chart that follows the newest point draws the sixteen minutes up to it, whatever
    // older seconds the read gave, since the read ends at the clock and the newest point may
    // stand before it.
    // Method: append a run twenty minutes before another, read the hour before the newest
    // second, and draw the chart of the sixteen minutes up to it.
    let path = recording_path("files-older");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING - 1200);
    append_run(&recording, [2; 16], MORNING);
    let newest = MORNING + 2;
    let mut points = Points::new(&page_lines(page("overview"), Shown::Every));
    Reader::new()
        .read(
            &path,
            newest + 1 - 3600..newest + 1,
            OVERVIEW_PLOT_PIXELS,
            &mut points,
        )
        .unwrap();

    let panel = cpu_panel(&points, newest + 1 - 960..newest + 1);

    assert_eq!(points.count(), 6);
    assert_eq!(
        panel.places.as_deref(),
        Some(&[place(2, 0, 0), place(2, 1, 1), place(2, 2, 2)][..])
    );
}

#[test]
fn a_day_draws_a_point_for_each_minute_the_files_hold() {
    // Goal: a chart of a day draws from the files' minutes, each point standing for the minute
    // it summarizes, since a day has more seconds than its plot has pixels.
    // Method: append a run whose first tick, which has no busy share, is the second before a
    // minute, and another whose first tick is that minute's last second, read the day up to the
    // end of the minute after at the Overview's plot width, which reads minutes, and draw the
    // chart. Each later minute draws the mean of its two shares. Check that the first minute keeps
    // its one tick and has no busy share to draw.
    let path = recording_path("files-day");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING - 1);
    append_run(&recording, [2; 16], MORNING + 59);
    let end = MORNING + 120;
    let day = end - 86_400..end;
    let mut points = Points::new(&page_lines(page("overview"), Shown::Every));
    Reader::new()
        .read(&path, day.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = cpu_panel(&points, day);

    let lines: Vec<_> = panel
        .lines
        .iter()
        .map(|line| (line.name.as_str(), line.values.clone()))
        .collect();
    assert_eq!(points.ticks(0), 1);
    let minute = |busy| [None, Some(busy), Some(busy)].to_vec();
    assert_eq!(
        lines,
        [
            ("All cores", minute(22.5)),
            ("Performance", minute(15.0)),
            ("Super", minute(30.0)),
        ]
    );
    assert_eq!(
        panel.window,
        Some(TimeWindow {
            first: end - 86_400,
            span: 86_400
        })
    );
    assert_eq!(
        panel.positions,
        Some(
            [86_220.0, 86_280.0, 86_340.0]
                .map(|second| second / 86_400.0)
                .to_vec()
        )
    );
    assert_eq!(
        panel.thinning,
        Some(Thinning {
            detail_first: end,
            seconds: 60
        })
    );
    assert_eq!(panel.segments, Some(vec![0, 0, 0]));
    assert_eq!(panel.places, None);
}

#[test]
fn a_chart_of_minutes_that_follows_the_newest_second_ends_with_the_newest_minute() {
    // Goal: a chart that follows the newest second ends where the newest point it draws ends,
    // which at the minute level is its minute's end, since a minute's point stands for all of it.
    // Method: append a run whose ticks end two seconds into a minute, read the day up to the end
    // of the minute after at the Overview's plot width, which reads minutes, and ask where the
    // chart ends.
    let path = recording_path("files-day-end");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING);
    let end = MORNING + 120;
    let mut points = Points::new(&page_lines(page("overview"), Shown::Every));
    Reader::new()
        .read(&path, end - 86_400..end, OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let newest = newest_end(&points);

    assert_eq!(newest, Some(MORNING + 60));
}

#[test]
fn a_range_the_files_hold_no_second_of_draws_the_chart_with_no_readings() {
    // Goal: the chart stays on the page, empty, while the files hold no second of its range, as
    // a page draws its charts before its first reading.
    // Method: read the newest sixteen minutes of a new recording, and draw the chart.
    let path = recording_path("files-empty");
    let _recording = Recording::open(&path).unwrap();
    let minutes = MORNING + 1 - 960..MORNING + 1;
    let mut points = Points::new(&page_lines(page("overview"), Shown::Every));
    Reader::new()
        .read(&path, minutes.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = cpu_panel(&points, minutes);

    let lines: Vec<_> = panel
        .lines
        .iter()
        .map(|line| (line.name.as_str(), line.values.len()))
        .collect();
    assert_eq!(panel.id, "live-cpu");
    assert_eq!(
        lines,
        [("All cores", 0), ("Core level 1", 0), ("Core level 0", 0)]
    );
    assert_eq!(panel.window, None);
}

macro_rules! page_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[test]
        fn $name() {
            // Goal: every chart of a page the files draw draws the readings of a recording that
            // exist only in its files, over the range it is given (TASK-224 AC #2).
            // Method: append a run whose ticks each hold every reading a page draws, read the
            // newest sixteen minutes of the lines the page draws, draw the page's charts, and
            // name each chart that holds no reading.
            let path = recording_path(concat!("files-page-", $route));
            let recording = Recording::open(&path).unwrap();
            append_every_reading(&recording, [1; 16], MORNING);
            let minutes = MORNING + 3 - 960..MORNING + 3;
            let mut points = Points::new(&page_lines(page($route), Shown::Every));
            Reader::new()
                .read(&path, minutes.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
                .unwrap();

            let panels =
                page_panels(page($route), &points, &[], minutes, Shown::Every, None, None).unwrap();

            let drawn: Vec<_> = panels
                .iter()
                .map(|panel| (panel.id.clone(), panel.window))
                .collect();
            let window = Some(TimeWindow {
                first: MORNING + 3 - 960,
                span: 960,
            });
            let charts: Vec<_> = empty_panels($route)
                .unwrap()
                .iter()
                .map(|panel| (panel.id.clone(), window))
                .collect();
            let unread: Vec<_> = panels
                .iter()
                .filter(|panel| {
                    panel.lines.iter().all(|line| line.values.iter().all(Option::is_none))
                })
                .map(|panel| panel.id.as_str())
                .collect();
            assert_eq!(drawn, charts);
            assert_eq!(unread, Vec::<&str>::new());
        }
    )*};
}

page_cases! {
    the_overview_draws_each_of_its_charts_from_the_files, "overview";
    the_cpu_page_draws_each_of_its_charts_from_the_files, "cpu";
    the_memory_page_draws_each_of_its_charts_from_the_files, "memory";
    the_gpu_page_draws_each_of_its_charts_from_the_files, "gpu";
    the_storage_page_draws_each_of_its_charts_from_the_files, "storage";
    the_energy_page_draws_each_of_its_charts_from_the_files, "energy";
    the_network_page_draws_each_of_its_charts_from_the_files, "network";
    the_battery_page_draws_each_of_its_charts_from_the_files, "battery";
}

#[test]
fn the_energy_page_draws_a_line_for_each_fan_the_files_read() {
    // Goal: the Energy page's fan chart draws a line for each fan the files read in its range,
    // since the files keep no count of fans.
    // Method: append a run whose ticks read two fans, but for its second tick, which read only
    // fan 0, read the page's lines and draw it.
    let path = recording_path("files-energy-fans");
    let recording = Recording::open(&path).unwrap();
    append_fans(
        &recording,
        MORNING,
        [&[1_000.5, 1_400.5], &[1_000.5], &[1_000.5, 1_400.5]],
    );
    let minutes = MORNING + 3 - 960..MORNING + 3;
    let mut points = Points::new(&page_lines(page("energy"), Shown::Every));
    Reader::new()
        .read(&path, minutes.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panels = page_panels(
        page("energy"),
        &points,
        &[],
        minutes,
        Shown::Every,
        None,
        None,
    )
    .unwrap();

    let fans = panels.iter().find(|panel| panel.id == FANS_ID).unwrap();
    let names: Vec<_> = fans.lines.iter().map(|line| line.name.as_str()).collect();
    assert_eq!(names, ["Fan 0", "Fan 1"]);
}

/// Appends ticks 0 to 2 of run 1 at each wall second from `first`, each reading the CPUs of
/// `cpu_second_at` and a fan of each speed its entry of `speeds` lists, fan 0 first.
pub(crate) fn append_fans(recording: &Recording, first: u64, speeds: [&[f64]; 3]) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();

    for (tick, speeds) in (0..).zip(speeds) {
        cpu_second_at(&mut second, first + tick, tick);
        for (fan, &speed) in (0..).zip(speeds) {
            second.machine.push(files_value("fan_rpm", fan, speed));
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

#[test]
fn a_pressure_loss_follows_its_minute_past_a_leading_gap() {
    // Goal: a timeline reports partial evidence on the cell that shows the affected state.
    // Method: omit pressure on one tick and read critical on the next. Place their minute
    // between two blank cells in a day of memory pressure.
    let path = recording_path("files-day-partial-state");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..2 {
        cpu_second_at(&mut second, MORNING + tick, tick);
        if tick == 1 {
            second.machine.push(files_value("memory_pressure", 0, 2.0));
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let day = MORNING - 60..MORNING - 60 + 86_400;
    let mut points = Points::new(&page_lines(page("overview"), Shown::Every));
    Reader::new()
        .read(&path, day.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, day, "live-memory-pressure");

    let line = &panel.lines[0];
    assert_eq!(line.values[..3], [None, Some(2.0), None]);
    let evidence = recording_files::read::Evidence {
        measured: 1,
        missing: 1,
        ..Default::default()
    };
    assert_eq!(line.losses, [(1, evidence)]);
}

#[test]
fn a_chart_of_states_over_a_day_draws_a_cell_for_each_minute() {
    // Goal: a chart of states over a day draws a cell for each minute of its range, since a day
    // has more seconds than its plot has pixels, and a cell for each second would hold 86,400.
    // Method: append a run whose three ticks read normal memory pressure, read the day up to the
    // end of the minute after at the Overview's plot width, which reads minutes, and draw the
    // Overview's chart of memory pressure.
    let path = recording_path("files-day-states");
    let recording = Recording::open(&path).unwrap();
    append_states(&recording, MORNING, [0, 0, 0]);
    let end = MORNING + 120;
    let day = end - 86_400..end;
    let mut points = Points::new(&page_lines(page("overview"), Shown::Every));
    Reader::new()
        .read(&path, day.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, day, "live-memory-pressure");

    let cells = &panel.lines[0].values;
    let positions = panel.positions.as_ref().unwrap();
    assert_eq!(cells.len(), 1_440);
    assert_eq!(cells[1_437..], [None, Some(0.0), None]);
    assert_eq!(positions.get(1_438).copied(), Some(1_438.5 / 1_440.0));
}

/// The Overview's CPU chart drawn from `points` over wall seconds `seconds`.
fn cpu_panel(points: &Points, seconds: Range<u64>) -> Rc<Panel> {
    chart(points, seconds, "live-cpu")
}

/// The Overview's chart `id` drawn from `points` over wall seconds `seconds`.
fn chart(points: &Points, seconds: Range<u64>, id: &str) -> Rc<Panel> {
    let panels = page_panels(
        page("overview"),
        points,
        &[],
        seconds,
        Shown::Every,
        None,
        None,
    )
    .unwrap();
    let chart = panels.into_iter().find(|panel| panel.id == id);
    chart.unwrap()
}

/// A new recording in the test process's directory. Two tests given one `label` would append to
/// one recording and lock each other out of it, so a label given twice panics.
pub(crate) fn recording_path(label: &str) -> PathBuf {
    static LABELS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let new = LABELS.lock().unwrap().insert(label.to_owned());
    assert!(new, "two tests share the recording {label:?}");

    scratch::directory().join(format!("{label}-recording"))
}

/// `root` and each file and directory under it, with its length and when it last changed, in
/// order of its path.
pub(crate) fn listing(root: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
    let metadata = std::fs::symlink_metadata(root).unwrap();
    let mut listed = vec![(
        root.to_path_buf(),
        metadata.len(),
        metadata.modified().unwrap(),
    )];
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                directories.push(path.clone());
            }
            listed.push((path, metadata.len(), metadata.modified().unwrap()));
            assert!(
                listed.len() < 10_000,
                "a test's recording holds a few files"
            );
        }
    }
    listed.sort();
    listed
}

/// Appends ticks 0 to 2 of run `run`, the first at wall second `first`, of two CPUs: CPU 0, of
/// the slower level, busy 10% of its ticks a tick, and CPU 1, of the fastest, 20%.
pub(crate) fn append_run(recording: &Recording, run: [u8; 16], first: u64) {
    let mut appender = appender_start(recording, run);
    let mut second = Second::new();

    for tick in 0..3 {
        cpu_second_at(&mut second, first + tick, tick);
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// Appends ticks 0 to 2 of run `run` at each wall second from `first`, each holding every reading
/// of `files_second`, of a chip of six Super and twelve Performance CPUs, and a process of
/// Every.app whose every reading grows a million a tick, so each chart by App draws it.
pub(crate) fn append_every_reading(recording: &Recording, run: [u8; 16], first: u64) {
    append_every_reading_of_apps(recording, run, first, 1);
}

/// The Apps a recording of every reading may hold, each by its executable and its bundle.
const EVERY_READING_APPS: [(&[u8], &[u8]); 9] = [
    (b"every", b"/Applications/Every.app"),
    (b"alpha", b"/Applications/Alpha.app"),
    (b"bravo", b"/Applications/Bravo.app"),
    (b"charlie", b"/Applications/Charlie.app"),
    (b"delta", b"/Applications/Delta.app"),
    (b"echo", b"/Applications/Echo.app"),
    (b"foxtrot", b"/Applications/Foxtrot.app"),
    (b"golf", b"/Applications/Golf.app"),
    (b"hotel", b"/Applications/Hotel.app"),
];

/// Appends ticks 0 to 2 as `append_every_reading` does, in which each of the first `apps` Apps
/// of `EVERY_READING_APPS` runs one process, whose every reading grows a million a tick times
/// one more than the App's place, so the Apps rank in the reverse of their order.
/// Only Alpha has network readings, zero bytes in tick one and partial counts in tick two.
pub(crate) fn append_every_reading_of_apps(
    recording: &Recording,
    run: [u8; 16],
    first: u64,
    apps: usize,
) {
    assert!(apps <= EVERY_READING_APPS.len());
    let mut appender = macbook_appender(recording, run);
    let (_, machine, labels) = files_second();
    let mut second = Second::new();

    for tick in 0..3 {
        second.clear();
        second.tick = Tick {
            tick,
            wall_ns: (first + tick) * SECOND_NS,
            continuous_ns: (tick + 1) * SECOND_NS,
            awake_ns: (tick + 1) * SECOND_NS,
            elapsed_ns: (tick > 0).then_some(SECOND_NS),
            sources: 0,
        };
        second.machine.extend_from_slice(&machine);
        second.labels.extend_from_slice(&labels);
        for program in (0..).take(apps) {
            let reading = i64::try_from(tick + 1).unwrap() * 1_000_000 * i64::from(program + 1);
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid: 100 + i32::try_from(program).unwrap(),
                    unique_id: 100 + u64::from(program),
                    pid_version: 0,
                    start_awake_ns: 0,
                },
                program,
                usage: Usage::read([reading; PROCESS_READINGS]),
                attribution: Attribution::App,
            });
        }
        if apps >= 2 && tick > 0 {
            let bytes = if tick == 1 {
                NetworkBytes::default()
            } else {
                NetworkBytes {
                    loopback_rx: 101,
                    loopback_tx: 202,
                    other_rx: 303,
                    other_tx: 404,
                    unknown_rx: 505,
                    unknown_tx: 606,
                    partial: true,
                }
            };
            second.network.push(NetworkRow { row: 1, bytes });
        }
        let outcome = appender.append(&second, |program| {
            let (executable_name, app_path) = EVERY_READING_APPS[usize::try_from(program).unwrap()];
            Program {
                executable_name,
                app_path: Some(app_path),
            }
        });
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// An appender of run `run` of a chip whose facts name one Super and one Performance CPU.
pub(crate) fn appender_start(recording: &Recording, run: [u8; 16]) -> Appender {
    appender_start_of_levels(recording, run, [1, 1], None)
}

/// The `MacBook` the hardware drawing depicts, with six Super and twelve Performance CPUs.
pub(crate) fn macbook_appender(recording: &Recording, run: [u8; 16]) -> Appender {
    appender_start_of_levels(recording, run, [6, 12], Some(b"Mac17,8"))
}

/// An appender of run `run` of a chip whose facts name `cpus[0]` Super and `cpus[1]` Performance
/// CPUs.
fn appender_start_of_levels(
    recording: &Recording,
    run: [u8; 16],
    cpus: [u32; 2],
    model: Option<&[u8]>,
) -> Appender {
    let facts = Facts {
        model,
        levels: Some([
            PerformanceLevel {
                name: b"Super",
                logical_cpus: cpus[0],
            },
            PerformanceLevel {
                name: b"Performance",
                logical_cpus: cpus[1],
            },
        ]),
        boot_wall_ns: Some(BOOT_WALL_SECOND * SECOND_NS),
        ..Facts::default()
    };
    let mut encoded = [0; FACTS_BYTES_MAX];
    let length = facts_encode(&facts, &mut encoded).unwrap();
    let start = AppenderStart {
        retention_offset_ns: 0,
        facts: &encoded[..length],
    };
    let run = Run {
        identity: run,
        boot: 1,
        shared: Shared::new(),
    };
    Appender::new(recording, run, &start).unwrap()
}

/// Appends a tick of run 1 at each wall second from `first`, each reading the CPUs of
/// `cpu_second_at` and the memory pressure of `pressures`, 0 normal, 1 warning and 2 critical.
fn append_states<const COUNT: usize>(recording: &Recording, first: u64, pressures: [i64; COUNT]) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();

    for (tick, pressure) in (0..).zip(pressures) {
        cpu_second_at(&mut second, first + tick, tick);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("memory_pressure"),
                instance: 0,
            },
            value: pressure,
        });
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// Clears `second` to tick `tick` of a run at wall second `wall_second`, a second after the tick
/// before, which reads nothing yet.
pub(crate) fn tick_at(second: &mut Second, wall_second: u64, tick: u64) {
    second.clear();
    second.tick.tick = tick;
    second.tick.wall_ns = wall_second * SECOND_NS;
    second.tick.continuous_ns = (tick + 1) * SECOND_NS;
    second.tick.awake_ns = second.tick.continuous_ns;
    second.tick.elapsed_ns = (tick > 0).then_some(SECOND_NS);
}

/// Tick `tick` of a run at wall second `wall_second`, which reads the busy ticks of CPU 0 as
/// 10 a tick of its 100, and of CPU 1 as 20. Each CPU's four readings come together, in the
/// order the collector fills them, which is not the order of their series.
pub(crate) fn cpu_second_at(second: &mut Second, wall_second: u64, tick: u64) {
    tick_at(second, wall_second, tick);
    for (cpu, busy) in [(0, 10 * tick), (1, 20 * tick)] {
        let readings = [
            ("cpu_user_ticks", busy),
            ("cpu_system_ticks", 0),
            ("cpu_nice_ticks", 0),
            ("cpu_idle_ticks", 100 - busy),
        ];
        for (reading, value) in readings {
            second.machine.push(MachineValue {
                series: Series {
                    reading: code(reading),
                    instance: cpu,
                },
                value: i64::try_from(value).unwrap(),
            });
        }
    }
}

/// A line's values over the two runs, each of whose first tick has no busy share, since no
/// tick before it gives the share's change.
fn ran(values: [f32; 2]) -> Vec<Option<f32>> {
    let run = [None, Some(values[0]), Some(values[1])];
    run.iter().chain(&run).copied().collect()
}

/// Page `route`, whose board draws what Flightdeck ships.
fn page(route: &str) -> PageOf<'_> {
    (route, &shipped().graphs)
}

/// The route whose charts are an App's, which draw the measures the files keep for each App.
const APP_ROUTE: &str = "apps";

#[test]
fn every_key_a_page_draws_is_a_line_the_files_summarize() {
    // Goal: a chart key that no whole-Mac line of the files draws fails, so no line a page draws
    // goes without its summary series (TASK-224 AC #1).
    // Method: the charts of every route but the App's, on a reading of both performance levels
    // and two fans, each line's key and the key its peaks stand for mapped to a line of the
    // files, which must be a line the files name by its code and instance.
    let charts = whole_mac_charts();

    let unmapped: Vec<_> = charts
        .iter()
        .flat_map(|chart| &chart.lines)
        .flat_map(|line| [Some(line.key.as_ref()), line.reach].map(|key| (line, key)))
        .filter_map(|(line, key)| Some((line.resource, key?, line.channel)))
        .filter(|&(resource, key, channel)| {
            line_of(resource, key, channel)
                .is_none_or(|line| Line::of(line.code(), line.instance()) != Some(line))
        })
        .collect();

    assert_eq!(unmapped, []);
}

/// The second of `store_record` as the collector writes it to the files, a second after the
/// tick before: its tick, its whole-Mac values sorted by series, and the clock of each core
/// state it names.
fn files_second() -> (Tick, Vec<MachineValue>, Vec<Label>) {
    let tick = Tick {
        tick: 2,
        wall_ns: 9_000 * SECOND_NS + 250_000_000,
        continuous_ns: 9_000 * SECOND_NS,
        awake_ns: 9_000 * SECOND_NS,
        elapsed_ns: Some(SECOND_NS),
        sources: 0,
    };
    let complete = f64::from(u32::try_from(DisksScan::Complete.value()).unwrap());
    let mut machine = vec![files_value("disks_scan_state", 0, complete)];
    // The slower level's CPUs come first, as macOS numbers them.
    for cpu in 0..18 {
        let busy = if cpu < 12 { 25.0 } else { 70.0 };
        machine.push(files_value("cpu_user_ticks", cpu, busy));
        machine.push(files_value("cpu_system_ticks", cpu, 0.0));
        machine.push(files_value("cpu_nice_ticks", cpu, 0.0));
        machine.push(files_value("cpu_idle_ticks", cpu, 100.0 - busy));
    }
    for &(instance, active_ns, _) in &FILES_CORE_STATES {
        machine.push(files_value("core_state_active_ns", instance, active_ns));
    }
    for &(name, instance, value) in &FILES_READINGS {
        machine.push(files_value(name, instance, value));
    }
    machine.sort_by_key(|value| value.series);
    let labels = FILES_CORE_STATES
        .map(|(instance, _, kilohertz)| Label {
            series: Series {
                reading: code("core_state_active_ns"),
                instance,
            },
            number: kilohertz,
            text: 0..0,
        })
        .to_vec();

    (tick, machine, labels)
}

/// The time a Performance core spent at 2 GHz, a quarter of its active time, and at 3 GHz, and a
/// Super core at 4.5 GHz: each state's instance, its active nanoseconds and its clock in kHz.
const FILES_CORE_STATES: [(u32, f64, u64); 3] = [
    (0, 1_000.0, 2_000_000),
    (1, 3_000.0, 3_000_000),
    (12 * CORE_STATE_STRIDE, 2_000.0, 4_500_000),
];

/// The readings of `files_second` past the CPUs, each named, with its instance and value. Two
/// interfaces received, two GPU states were active and two fans turned, each line the sum or the
/// mean of its instances. The recording process spent 12.5 ms of CPU time at a 96 MiB footprint.
const FILES_READINGS: [(&str, u32, f64); 61] = [
    ("load_average_1", 0, 2.25),
    ("load_average_5", 0, 3.5),
    ("load_average_15", 0, 4.75),
    ("open_files", 0, 21_000.0),
    ("open_files_limit", 0, 245_760.0),
    ("cpu_celsius", 0, 61.5),
    ("gpu_celsius", 0, 52.25),
    ("soc_celsius", 0, 44.25),
    ("power_watts", 0, 17.5),
    ("gpu_energy_nj", 0, 1_750_000_000.0),
    ("gpu_state_active_ns", 0, 100_000_000.0),
    ("gpu_state_active_ns", 1, 25_000_000.0),
    ("gpu_memory_in_use_bytes", 0, 900_000_000.0),
    ("gpu_memory_allocated_bytes", 0, 1_200_000_000.0),
    ("gpu_device_percent", 0, 42.0),
    ("gpu_renderer_percent", 0, 27.0),
    ("gpu_tiler_percent", 0, 18.0),
    ("gpu_driver_in_use_bytes", 0, 33_554_432.0),
    ("gpu_tiled_scene_bytes", 0, 2_097_152.0),
    ("gpu_allocated_pb_size", 0, 4096.0),
    ("gpu_recovery_count", 0, 0.0),
    ("gpu_last_recovery_time", 0, 16_777_217.0),
    ("memory_total_bytes", 0, 34_359_738_368.0),
    ("memory_wired_bytes", 0, 3_000_000_000.0),
    ("memory_compressed_bytes", 0, 1_500_000_000.0),
    ("memory_anonymous_bytes", 0, 8_500_000_000.0),
    ("memory_purgeable_bytes", 0, 500_000_000.0),
    ("memory_pressure", 0, 2.0),
    ("swap_used_bytes", 0, 700_000_000.0),
    ("swap_total_bytes", 0, 2_147_483_648.0),
    ("swapped_in_bytes", 0, 40_960.0),
    ("swapped_out_bytes", 0, 81_920.0),
    ("memory_pageins", 0, 310.0),
    ("memory_compressions", 0, 220.0),
    ("memory_decompressions", 0, 130.0),
    ("thermal_pressure", 0, 3.0),
    ("fan_rpm", 0, 1_000.5),
    ("fan_rpm", 1, 1_400.5),
    ("disk_failed", 0, 0.0),
    ("disk_read_bytes", 0, 4_100_000.0),
    ("disk_written_bytes", 0, 2_300_000.0),
    ("disk_reads", 0, 610.0),
    ("disk_writes", 0, 540.0),
    ("disk_read_errors", 0, 7.0),
    ("disk_write_errors", 0, 9.0),
    ("disk_read_ns", 0, 152_500_000.0),
    ("disk_write_ns", 0, 405_000_000.0),
    ("interface_received_bytes", 0, 30_000.0),
    ("interface_received_bytes", 1, 22_000.0),
    ("interface_sent_bytes", 0, 31_000.0),
    ("interface_received_packets", 0, 450.0),
    ("interface_sent_packets", 0, 380.0),
    ("interface_receive_errors", 0, 4.0),
    ("interface_send_errors", 0, 5.0),
    ("battery_charge_current", 0, 6_000.0),
    ("battery_charge_maximum", 0, 8_000.0),
    ("battery_charging", 0, 1.0),
    ("battery_voltage_mv", 0, 12_300.0),
    ("battery_current_ma", 0, 1_500.0),
    ("recording_cpu_ns", 0, 12_500_000.0),
    ("recording_footprint_bytes", 0, 100_663_296.0),
];

/// The value of reading `name`'s instance `instance` as a file holds `value`: a float's bits, or
/// a gauge or a counter's change as a whole number.
pub(crate) fn files_value(name: &str, instance: u32, value: f64) -> MachineValue {
    let reading = code(name);
    let value = match machine_reading(reading).unwrap().kind {
        Kind::Float => value.to_bits().cast_signed(),
        Kind::Gauge | Kind::Counter => {
            let whole = value.to_i64().unwrap();
            assert!(
                whole.to_f64().unwrap().total_cmp(&value).is_eq(),
                "{name} is whole"
            );
            whole
        }
    };
    MachineValue {
        series: Series { reading, instance },
        value,
    }
}

#[test]
fn a_fan_channel_past_the_fans_a_file_holds_names_no_line() {
    // Goal: a chart's fan channel maps only to a fan line a file can hold, so no lookup names a
    // line the files never write.
    // Method: the last fan a file holds and the one past it.
    let fans = [9, 10].map(|channel| line_of(None, "fan_rpm", Some(channel)));

    assert_eq!(fans, [Some(Line::FanSpeed(9)), None]);
}

#[test]
fn a_minute_of_states_shows_the_worst_state_its_seconds_reached() {
    // Goal: a chart of states over a day shows each minute in the worst state any of its seconds
    // reached, and names the reading that reached it, since a state has no mean and a short spell
    // of critical memory pressure is what the chart is for.
    // Method: append a run whose second tick reads critical memory pressure between two normal
    // ones, read the day at the Overview's plot width, which reads minutes, and draw the
    // Overview's chart of memory pressure.
    let path = recording_path("files-day-worst-state");
    let recording = Recording::open(&path).unwrap();
    append_states(&recording, MORNING, [0, 2, 0]);
    let end = MORNING + 120;
    let day = end - 86_400..end;
    let mut points = Points::new(&page_lines(page("overview"), Shown::Every));
    Reader::new()
        .read(&path, day.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, day, "live-memory-pressure");

    let line = &panel.lines[0];
    let reach = line.extremes.as_ref().unwrap()[1_438].unwrap();
    assert_eq!(line.values[1_438], Some(2.0));
    assert_eq!(reach.peak.wall_second, MORNING + 1);
}

/// The name of tick `tick` of the run whose identity's bytes are all `run`, read at `second`
/// seconds past `MORNING`.
fn place(run: u8, tick: u64, second: u64) -> Peak {
    ReadingName {
        wall_second: MORNING + second,
        run: [run; 16],
        part: 0,
        tick,
    }
}

/// The charts of every route but the App's, on a reading of both performance levels, six Super
/// and twelve Performance CPUs, and two fans.
fn whole_mac_charts() -> Vec<Specification> {
    let reading = serde_json::json!({
        "performance_levels": [
            {"name": "Super", "logical_cpus": 6},
            {"name": "Performance", "logical_cpus": 12},
        ],
        "fan_rpm": [1_000.0, 2_000.0],
    });
    let points = SummaryPoints {
        readings: std::slice::from_ref(&reading),
    };
    let mut charts = Vec::new();
    for (route, _) in ROUTES.into_iter().filter(|&(route, _)| route != APP_ROUTE) {
        charts.extend(specifications(route, &points).unwrap());
    }
    charts
}

#[test]
fn disk_cards_explain_the_scan_of_the_selected_second() {
    // Goal: a refused disk scan must explain why the rates are unavailable.
    // Method: read five different scans from one file and inspect both pages at each tick.
    let path = recording_path("disk-scan-readout");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..5 {
        tick_at(&mut second, MORNING + tick, tick);
        if tick > 0 {
            second.machine.push(files_value(
                "disks_scan_state",
                0,
                (tick % 4).to_f64().unwrap(),
            ));
        }
        let outcome = appender.append(&second, |_| unreachable!("no processes"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let mut points = Points::new(&super::readout_lines());
    Reader::new()
        .read(
            &path,
            MORNING..MORNING + 5,
            OVERVIEW_PLOT_PIXELS,
            &mut points,
        )
        .unwrap();

    for (index, note) in [
        "Disk scan unavailable",
        "Disk scan failed",
        "Disk scan limit reached",
        "Disk or counters unreadable",
        "No physical disks reported",
    ]
    .into_iter()
    .enumerate()
    {
        let summary = super::readout_summary(&points, index, None);
        let cards = crate::live_views::summary::cards_of_summary("storage", &summary);
        assert_eq!(cards.len(), 4);
        for card in cards {
            assert_eq!(card.reading, "Unavailable");
            assert_eq!(card.note, note);
        }
        let overview = crate::live_views::summary::cards_of_summary("overview", &summary);
        let read = overview
            .iter()
            .find(|card| card.label == "Disk read")
            .unwrap();
        assert_eq!(read.note, note);
    }
}

#[test]
fn the_network_card_explains_a_reset_and_a_partial_zero() {
    // Goal: a user can tell a measured idle second from a reset or a subtotal.
    // Method: read two interfaces that reset together, then recover one at a time
    // without receiving any bytes. Compare the Receive card at each tick.
    let path = recording_path("network-readout");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for measured in 0..=2 {
        let tick = u64::from(measured) + 1;
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("interfaces_seen"),
                instance: 0,
            },
            value: 2,
        });
        for instance in 0..measured {
            second.machine.push(MachineValue {
                series: Series {
                    reading: code("interface_received_bytes"),
                    instance,
                },
                value: 0,
            });
        }
        let outcome = appender.append(&second, |_| unreachable!("no processes"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let mut points = Points::new(&super::readout_lines());
    Reader::new()
        .read(
            &path,
            MORNING..MORNING + 4,
            OVERVIEW_PLOT_PIXELS,
            &mut points,
        )
        .unwrap();
    let receive = |index| {
        let summary = super::readout_summary(&points, index, None);
        let cards = crate::live_views::summary::cards_of_summary("network", &summary);
        cards
            .into_iter()
            .find(|card| card.label == "Receive")
            .unwrap()
    };

    let (reset, partial, idle) = (receive(0), receive(1), receive(2));

    assert_eq!(reset.reading, "Unavailable");
    assert_eq!(reset.note, "2 missing");
    assert_eq!(partial.note, "Subtotal · 1 missing");
    assert_eq!(partial.reading, idle.reading);
    assert_ne!(idle.reading, reset.reading);
    assert_eq!(idle.note, "External interfaces");
}
