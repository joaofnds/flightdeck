use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::facts::{Facts, Level as PerformanceLevel, facts_encode};
use recording_files::lifecycle::{Appender, AppenderStart, Outcome, Recording, Run, Shared};
use recording_files::machine::code;
use recording_files::read::{Points, Reader};
use recording_files::second::{MachineValue, Second, Series};

use super::{OVERVIEW_PLOT_PIXELS, Shown, line_of, newest_end, page_lines, page_panels};
use crate::chart_axes::TimeWindow;
use crate::data::{MachinePlace, Panel, Thinning};
use crate::live_projection::{
    JoinedPoints, RecentPoints, empty_panels, process_specifications, specifications,
};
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
            // Goal: every chart of a page the files draw draws from a recording whose readings
            // exist only in its files, over the range it is given (TASK-224 AC #2).
            // Method: append a run, read the newest sixteen minutes of the lines the page draws,
            // and draw the page's charts.
            let path = recording_path(concat!("files-page-", $route));
            let recording = Recording::open(&path).unwrap();
            append_run(&recording, [1; 16], MORNING);
            let minutes = MORNING + 3 - 960..MORNING + 3;
            let mut points = Points::new(&page_lines($route, Shown::Every));
            Reader::new()
                .read(&path, minutes.clone(), OVERVIEW_PLOT_PIXELS, &mut points)
                .unwrap();

            let panels = page_panels($route, &points, minutes, Shown::Every).unwrap();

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
            assert_eq!(drawn, charts);
        }
    )*};
}

page_cases! {
    the_overview_draws_each_of_its_charts_from_the_files, "overview";
    the_cpu_page_draws_each_of_its_charts_from_the_files, "cpu";
    the_memory_page_draws_each_of_its_charts_from_the_files, "memory";
    the_gpu_page_draws_each_of_its_charts_from_the_files, "gpu";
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
    let panels = page_panels("overview", points, seconds, Shown::Every).unwrap();
    let chart = panels.into_iter().find(|panel| panel.id == id);
    chart.unwrap()
}

/// The place of tick `tick` of the run whose identity's bytes are all `run`, read at `second`
/// seconds past `MORNING` in the Mac's first boot.
fn place(run: u8, tick: u64, second: u64) -> MachinePlace {
    let word = u64::from_be_bytes([run; 8]);
    MachinePlace {
        boot: [0, 1],
        run: [word, word],
        publication: tick,
        wall_ns: (MORNING + second) * SECOND_NS,
    }
}

/// A new recording in the test process's directory.
pub(crate) fn recording_path(label: &str) -> PathBuf {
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

/// An appender of run `run` of a chip whose facts name one Super and one Performance CPU.
pub(crate) fn appender_start(recording: &Recording, run: [u8; 16]) -> Appender {
    let facts = Facts {
        levels: Some([
            PerformanceLevel {
                name: b"Super",
                logical_cpus: 1,
            },
            PerformanceLevel {
                name: b"Performance",
                logical_cpus: 1,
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

/// Tick `tick` of a run at wall second `wall_second`, which reads the busy ticks of CPU 0 as
/// 10 a tick of its 100, and of CPU 1 as 20. Each CPU's four readings come together, in the
/// order the collector fills them, which is not the order of their series.
pub(crate) fn cpu_second_at(second: &mut Second, wall_second: u64, tick: u64) {
    second.clear();
    second.tick.tick = tick;
    second.tick.wall_ns = wall_second * SECOND_NS;
    second.tick.continuous_ns = (tick + 1) * SECOND_NS;
    second.tick.awake_ns = second.tick.continuous_ns;
    second.tick.elapsed_ns = (tick > 0).then_some(SECOND_NS);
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
