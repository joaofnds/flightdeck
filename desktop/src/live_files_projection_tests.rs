use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;

use collector::battery::BatteryReading;
use collector::machine::Pressure;
use collector::ring::{Identity, RunIdentity};
use model::programs::Program;
use num_traits::ToPrimitive;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::facts::{Facts, Level as PerformanceLevel, facts_encode};
use recording_files::lifecycle::{Appender, AppenderStart, Outcome, Recording, Run, Shared};
use recording_files::lines::{SecondReadings, line_value};
use recording_files::machine::{CORE_STATE_STRIDE, DisksScan, Kind, code, machine_reading};
use recording_files::read::{Points, Reader, ReadingName};
use recording_files::second::{
    Attribution, Label, MachineValue, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess,
    Series, Tick, Usage,
};
use viewer::store::{MachineSecond, MachineStretch, MemorySecond, Traffic};

use super::{OVERVIEW_PLOT_PIXELS, Shown, line_of, newest_end, page_lines, page_panels};
use crate::chart_axes::TimeWindow;
use crate::data::{Panel, Peak, Thinning};
use crate::live_projection::held_projection;
use crate::live_projection::{
    FANS_ID, JoinedPoints, RecentPoints, Specification, empty_panels, process_specifications,
    specifications,
};
use crate::live_routes::ROUTES;
use crate::live_store_fixtures::{
    CpuReadings, open_files_percent, reading_at, with_battery_readings, with_cpu_readings,
    with_energy_readings, with_gpu_readings, with_memory_rates, with_network_rates,
    with_storage_rates,
};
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
    let mut points = Points::new(&page_lines("overview", Shown::Every));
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
    let mut points = Points::new(&page_lines("overview", Shown::Every));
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
    let mut points = Points::new(&page_lines("overview", Shown::Every));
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
    // chart of that day, whose minute before holds no reading to draw.
    let path = recording_path("files-day");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING - 1);
    append_run(&recording, [2; 16], MORNING + 59);
    let end = MORNING + 120;
    let day = end - 86_400..end;
    let mut points = Points::new(&page_lines("overview", Shown::Every));
    Reader::new()
        .read(&path, day.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = cpu_panel(&points, day);

    let lines: Vec<_> = panel
        .lines
        .iter()
        .map(|line| (line.name.as_str(), line.values.clone()))
        .collect();
    let minute = |busy| [Some(busy), Some(busy)].to_vec();
    assert_eq!(
        lines,
        [
            ("All cores", minute(15.0)),
            ("Performance", minute(10.0)),
            ("Super", minute(20.0)),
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
            [86_280.0, 86_340.0]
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
    assert_eq!(panel.segments, Some(vec![0, 0]));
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
    let mut points = Points::new(&page_lines("overview", Shown::Every));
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
    let mut points = Points::new(&page_lines("overview", Shown::Every));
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
            let mut points = Points::new(&page_lines($route, Shown::Every));
            Reader::new()
                .read(&path, minutes.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
                .unwrap();

            let panels = page_panels($route, &points, &[], minutes, Shown::Every).unwrap();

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
    // as the worker's draws one for each fan its readings list, since the files keep no count of
    // fans.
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
    let mut points = Points::new(&page_lines("energy", Shown::Every));
    Reader::new()
        .read(&path, minutes.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panels = page_panels("energy", &points, &[], minutes, Shown::Every).unwrap();

    let fans = panels.iter().find(|panel| panel.id == FANS_ID).unwrap();
    let names: Vec<_> = fans.lines.iter().map(|line| line.name.as_str()).collect();
    assert_eq!(names, ["Fan 0", "Fan 1"]);
}

/// Appends ticks 0 to 2 of run 1 at each wall second from `first`, each reading the CPUs of
/// `cpu_second_at` and a fan of each speed its entry of `speeds` lists, fan 0 first.
fn append_fans(recording: &Recording, first: u64, speeds: [&[f64]; 3]) {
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
    let mut points = Points::new(&page_lines("overview", Shown::Every));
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
    let mut points = Points::new(&page_lines("overview", Shown::Every));
    Reader::new()
        .read(&path, day.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, day, "live-memory-pressure");

    let line = &panel.lines[0];
    let reach = line.extremes.as_ref().unwrap()[1_438].unwrap();
    assert_eq!(line.values[1_438], Some(2.0));
    assert_eq!(reach.peak.second(), MORNING + 1);
}

/// The Overview's CPU chart drawn from `points` over wall seconds `seconds`.
fn cpu_panel(points: &Points, seconds: Range<u64>) -> Rc<Panel> {
    chart(points, seconds, "live-cpu")
}

/// The Overview's chart `id` drawn from `points` over wall seconds `seconds`.
fn chart(points: &Points, seconds: Range<u64>, id: &str) -> Rc<Panel> {
    let panels = page_panels("overview", points, &[], seconds, Shown::Every).unwrap();
    let chart = panels.into_iter().find(|panel| panel.id == id);
    chart.unwrap()
}

/// The name of tick `tick` of the run whose identity's bytes are all `run`, read at `second`
/// seconds past `MORNING`.
fn place(run: u8, tick: u64, second: u64) -> Peak {
    Peak::Name(ReadingName {
        wall_second: MORNING + second,
        run: [run; 16],
        part: 0,
        tick,
    })
}

/// A new recording in the test process's directory. Two tests given one `label` would append to
/// one recording and lock each other out of it, so a label given twice panics.
pub(crate) fn recording_path(label: &str) -> PathBuf {
    static LABELS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let new = LABELS.lock().unwrap().insert(label.to_owned());
    assert!(new, "two tests share the recording {label:?}");

    scratch::directory().join(format!("{label}-recording"))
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
pub(crate) fn append_every_reading_of_apps(
    recording: &Recording,
    run: [u8; 16],
    first: u64,
    apps: usize,
) {
    assert!(apps <= EVERY_READING_APPS.len());
    let mut appender = appender_start_of_levels(recording, run, [6, 12]);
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
    appender_start_of_levels(recording, run, [1, 1])
}

/// An appender of run `run` of a chip whose facts name `cpus[0]` Super and `cpus[1]` Performance
/// CPUs.
fn appender_start_of_levels(recording: &Recording, run: [u8; 16], cpus: [u32; 2]) -> Appender {
    let facts = Facts {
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

/// The route whose charts are an App's, which draw the measures the files keep for each App.
const APP_ROUTE: &str = "apps";

/// The keys of the charts of an App or a process group, which the files keep as the measures of
/// `recording_files::summary::MEASURES`, so they draw no whole-Mac line.
const APP_MEASURE_KEYS: [&str; 10] = [
    "cpu_percent_one_core",
    "resident_bytes",
    "footprint_bytes",
    "disk_read_bps",
    "disk_written_bps",
    "disk_io_bps",
    "energy_watts",
    "idle_wakeups_per_second",
    "pageins_per_second",
    "threads",
];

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
        .flat_map(|line| [Some(line.key), line.reach].map(|key| (line, key)))
        .filter_map(|(line, key)| Some((line.resource, key?, line.channel)))
        .filter(|&(resource, key, channel)| {
            line_of(resource, key, channel)
                .is_none_or(|line| Line::of(line.code(), line.instance()) != Some(line))
        })
        .collect();

    assert_eq!(unmapped, []);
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
    let points = JoinedPoints {
        older: &[],
        recent: RecentPoints::Readings(std::slice::from_ref(&reading)),
    };
    let mut charts = Vec::new();
    for (route, _) in ROUTES.into_iter().filter(|&(route, _)| route != APP_ROUTE) {
        charts.extend(specifications(route, &points).unwrap());
    }
    charts
}

#[test]
fn every_key_a_page_draws_reads_from_the_files_what_the_store_reads() {
    // Goal: each whole-Mac key a page draws maps to the line of the files holding the reading
    // the store reads for that key, so swapping the lines of two keys fails, which a key mapped to
    // any line the files summarize does not (TASK-224 AC #1).
    // Method: one second whose every reading a chart draws differs from the others, held by the
    // store as one second for each part of its complete reading and by the files as the
    // collector writes it. Each line's key reads through the store's own lookup of a second, the
    // key its peaks stand for through the store's lookup of a stretch of that one second, and
    // each through line_value of the line line_of names; the two must agree.
    let charts = whole_mac_charts();
    let store = StoreSecond::new();
    let (tick, machine, labels) = files_second();
    let files = SecondReadings::new(&tick, &machine, Some([6, 12]), &labels);

    let mut read = BTreeMap::new();
    for line in charts.iter().flat_map(|chart| &chart.lines) {
        let second = store.holding(line.resource, line.key);
        let value = held_projection::second_value(line, second).unwrap();
        read.insert((line.resource, line.key, line.channel), value);
        if let Some(reach) = line.reach {
            let mut stretch = MachineStretch::default();
            stretch.add(&RUN, store.holding(line.resource, reach));
            let value = held_projection::stretch_reach(line, &stretch).unwrap();
            read.insert(
                (line.resource, reach, line.channel),
                value.map(|reach| reach.high),
            );
        }
    }
    let disagreeing: Vec<_> = read
        .iter()
        .map(|(&(resource, key, channel), &store)| {
            let line = line_of(resource, key, channel);
            let files = line.and_then(|line| line_value(line, &files)?.to_f32());
            (resource, key, channel, store, files)
        })
        .filter(|&(.., store, files)| store.is_none() || store != files)
        .collect();

    let mut values: Vec<f32> = read.values().flatten().copied().collect();
    values.sort_by(f32::total_cmp);
    values.dedup();
    assert_eq!(
        values.len(),
        read.len(),
        "each key reads a value no other key reads"
    );
    assert_eq!(disagreeing, []);
}

const RUN: RunIdentity = RunIdentity {
    recording: Identity([1, 1]),
    run: Identity([2, 2]),
    boot: Identity([3, 3]),
};

/// One second as the store holds it, once for each part of its complete reading, since a
/// complete reading the tests build holds one part: the CPUs, memory, the network, the disks,
/// the GPU, power and cooling, or the battery. Each holds the second's record.
struct StoreSecond {
    cpu: MachineSecond,
    memory: MachineSecond,
    network: MachineSecond,
    storage: MachineSecond,
    gpu: MachineSecond,
    energy: MachineSecond,
    battery: MachineSecond,
}

impl StoreSecond {
    fn new() -> Self {
        let record = store_record();
        let cpu = CpuReadings {
            level_ghz: [Some(4.5), Some(2.75)],
            load_average: Some([2.25, 3.5, 4.75]),
            open_files: Some(21_000),
            open_files_percent: Some(open_files_percent(21_000)),
        };
        let battery = BatteryReading {
            source_continuous_ns: record.continuous_ns.unwrap(),
            charge_current: Some(6_000),
            charge_maximum: Some(8_000),
            full_charge_capacity: Some(4_500),
            design_capacity: Some(5_000),
            cycle_count: Some(321),
            charging: Some(true),
            external_power: Some(true),
            voltage_mv: Some(12_300),
            current_ma: Some(1_500),
            adapter_watts: Some(96),
        };

        Self {
            cpu: with_cpu_readings(record.clone(), cpu),
            memory: with_memory_rates(
                record.clone(),
                [
                    Some(310.0),
                    Some(220.0),
                    Some(130.0),
                    Some(40_960.0),
                    Some(81_920.0),
                ],
            ),
            network: with_network_rates(
                record.clone(),
                [Some(450.0), Some(380.0), Some(4.0), Some(5.0)],
            ),
            storage: with_storage_rates(
                record.clone(),
                [
                    Some(610.0),
                    Some(540.0),
                    Some(7.0),
                    Some(9.0),
                    Some(0.25),
                    Some(0.75),
                ],
            ),
            gpu: with_gpu_readings(
                record.clone(),
                Some(1.75),
                [Some(900_000_000), Some(1_200_000_000)],
            ),
            energy: with_energy_readings(
                record.clone(),
                Some(1.75),
                vec![Some(1_000.5), Some(1_400.5)],
            ),
            battery: with_battery_readings(record, Some(battery)),
        }
    }

    /// The second whose complete reading holds the reading `key` of `resource` names.
    fn holding(&self, resource: Option<&str>, key: &str) -> &MachineSecond {
        match (resource, key) {
            (Some("battery"), _) => &self.battery,
            (Some("storage"), _) => &self.storage,
            (
                None,
                "cpu_level_ghz" | "load_average" | "logical_cpu_count" | "open_files"
                | "open_files_percent",
            ) => &self.cpu,
            (None, "gpu_watts" | "gpu_memory_in_use_bytes" | "gpu_memory_allocated_bytes") => {
                &self.gpu
            }
            (None, "power_remainder_watts" | "fan_rpm") => &self.energy,
            (None, key) if key.starts_with("network_") && key.ends_with("_per_second") => {
                &self.network
            }
            (None, key) if key.ends_with("_per_second") => &self.memory,
            // The record holds every other reading, in each of the seconds.
            _ => &self.cpu,
        }
    }
}

/// The record of the second `StoreSecond` holds: six Super CPUs 70% busy and twelve Performance
/// CPUs 25% busy, and every other reading a value of its own.
fn store_record() -> MachineSecond {
    let mut second = reading_at(9_000, 0);
    second.cpu_percent = Some(40.0);
    second.cpu_level_percent = [Some(70.0), Some(25.0)];
    second.gpu_active_percent = Some(12.5);
    second.memory = Some(MemorySecond {
        total_bytes: 34_359_738_368,
        app_bytes: Some(8_000_000_000),
        wired_bytes: 3_000_000_000,
        compressed_bytes: 1_500_000_000,
        pressure: Pressure::Critical,
        swap_used_bytes: 700_000_000,
        swap_total_bytes: 2_147_483_648,
    });
    second.network = Some(Traffic {
        received_bps: 52_000.0,
        sent_bps: 31_000.0,
    });
    second.disk_read_bps = Some(4_100_000.0);
    second.disk_written_bps = Some(2_300_000.0);
    second.power_watts = Some(17.5);
    second.soc_celsius = Some(44.25);
    second.cpu_celsius = Some(61.5);
    second.gpu_celsius = Some(52.25);
    second.fan_mean_rpm = Some(1_200.5);
    second.thermal_pressure = Some(3);
    second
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
const FILES_READINGS: [(&str, u32, f64); 53] = [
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
fn every_key_an_app_s_charts_draw_is_a_measure_the_files_keep() {
    // Goal: the charts of an App or a process group draw only the measures the files keep for
    // each App, since no whole-Mac line holds them.
    // Method: each line's key and the key its peaks stand for, of the App route's charts and of
    // a process group's.
    let points = JoinedPoints {
        older: &[],
        recent: RecentPoints::Readings(&[]),
    };
    let mut charts = specifications(APP_ROUTE, &points).unwrap();
    charts.extend(process_specifications());

    let unkept: Vec<_> = charts
        .iter()
        .flat_map(|chart| &chart.lines)
        .flat_map(|line| [Some(line.key), line.reach])
        .flatten()
        .filter(|key| !APP_MEASURE_KEYS.contains(key))
        .collect();

    assert_eq!(unkept, Vec::<&str>::new());
}

#[test]
fn a_fan_channel_past_the_fans_a_file_holds_names_no_line() {
    // Goal: a chart's fan channel maps only to a fan line a file can hold, so no lookup names a
    // line the files never write.
    // Method: the last fan a file holds and the one past it.
    let fans = [9, 10].map(|channel| line_of(None, "fan_rpm", Some(channel)));

    assert_eq!(fans, [Some(Line::FanSpeed(9)), None]);
}
