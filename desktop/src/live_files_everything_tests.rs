use std::fmt::Write as _;
use std::path::PathBuf;

use recording_files::lifecycle::{Appender, Outcome, Recording};
use recording_files::second::{FOOTPRINT_BYTES, PROCESS_READINGS, Second, USER_NS};

use super::recordings::{STEADY, app_process, two_apps};
use super::tests::{MORNING, SECOND_NS, newest_chosen, wall_second};
use super::{Chosen, FilesChart, Laid};
use crate::chart_axes::TimeWindow;
use crate::charts::board::BoardForm;
use crate::data::Panel;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_projection::{OwnersDrawn, page_panels};
use crate::time_range::Range;

/// A recording of ticks 0 to 5 of one run, a second apart from `MORNING`, tick 3 missed, of a
/// Mac whose two CPUs are 50% and 25% busy. Steady keeps a quarter of a core busy and holds
/// 1 GiB in each, and Surge half a core and 2 GiB in tick 5 alone.
pub(super) fn recording(label: &str) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in [0, 1, 2, 4, 5] {
        append_tick(&mut appender, tick, tick == 5);
    }
    appender.close();
    path
}

/// Appends tick `tick` of the board's recording, with Surge in it where it `surges`.
pub(super) fn append_tick(appender: &mut Appender, tick: u64, surges: bool) {
    append_tick_holding(appender, tick, surges.then_some(2 << 30));
}

/// Appends the same tick with Surge holding `surge` bytes where it ran, none where it had exited by
/// the time macOS was asked.
pub(super) fn append_tick_holding(appender: &mut Appender, tick: u64, surge: Option<i64>) {
    let mut second = Second::new();
    tick_at(&mut second, MORNING + tick, tick);
    for (cpu, busy) in [(0, 50.0), (1, 25.0)] {
        second.machine.extend([
            files_value("cpu_user_ticks", cpu, busy),
            files_value("cpu_system_ticks", cpu, 0.0),
            files_value("cpu_nice_ticks", cpu, 0.0),
            files_value("cpu_idle_ticks", cpu, 100.0 - busy),
        ]);
    }
    second.processes.push(process(0, SECOND_NS / 4, 1 << 30));
    if let Some(footprint) = surge {
        second.processes.push(process(1, SECOND_NS / 2, footprint));
    }
    assert_eq!(appender.append(&second, two_apps), Outcome::Written);
}

pub(super) fn process(
    program: u32,
    cpu_ns: u64,
    footprint: i64,
) -> recording_files::second::SecondProcess {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = i64::try_from(cpu_ns).unwrap();
    values[FOOTPRINT_BYTES] = footprint;
    app_process(program, values)
}

/// The board over ticks 1 to 5 of `recording`, at the reading of wall second `second` where one is
/// given.
fn board(label: &str, second: Option<u64>) -> FilesChart {
    let mut chart = FilesChart::new(recording(label));
    let chosen = Chosen {
        second,
        ..newest_chosen()
    };
    let laid = Laid::Newest(Range::Last(5));
    let now = wall_second(MORNING + 6);
    chart.read(laid, now, &chosen).unwrap();
    chart
}

fn panel<'a>(chart: &'a FilesChart, id: &str) -> &'a Panel {
    chart.panels.iter().find(|panel| panel.id == id).unwrap()
}

fn values(panel: &Panel, name: &str) -> Vec<Option<f32>> {
    let line = panel.lines.iter().find(|line| line.name == name);
    line.unwrap().values.to_vec()
}

#[test]
fn a_board_s_processor_chart_accounts_for_the_whole_mac() {
    // Goal: every core in use has a layer, an App's or no App's, and a missed tick has none.
    // Method: read a Mac at three quarters of a core of which Steady takes a quarter, and Surge
    // the rest in the last tick alone.
    let chart = board("board-processor", None);

    let cpu = panel(&chart, "board-cpu");

    let names: Vec<_> = cpu.lines.iter().map(|line| line.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Steady",
            "Surge",
            "Other apps",
            "Rest of the Mac",
            "Whole Mac"
        ]
    );
    assert_eq!(values(cpu, "Steady"), [Some(12.5); 4]);
    assert_eq!(
        values(cpu, "Surge"),
        [Some(0.0), Some(0.0), Some(0.0), Some(25.0)]
    );
    assert_eq!(values(cpu, "Other apps"), [Some(0.0); 4]);
    assert_eq!(
        values(cpu, "Rest of the Mac"),
        [Some(25.0), Some(25.0), Some(25.0), Some(0.0)]
    );
    assert_eq!(values(cpu, "Whole Mac"), [Some(37.5); 4]);
}

#[test]
fn a_chart_by_app_cut_from_its_reach_is_the_chart_drawn_of_the_range_alone() {
    // Goal: a chart by App reads the same whether it was cut from the longer stretch its plot
    // glides over or drawn of its range alone.
    // Method: record two minutes with a tick missed before, in and after the twenty seconds shown,
    // and an App that starts and stops among them, and draw every chart both ways.
    let path = recording_path("board-cut");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    for tick in (0..120).filter(|tick| ![45, 55, 75].contains(tick)) {
        append_tick(&mut appender, tick, (52..=80).contains(&tick));
    }
    appender.close();
    let mut chart = FilesChart::new(path);
    let shown = MORNING + 50..MORNING + 70;
    let laid = Laid::Held(TimeWindow {
        first: shown.start,
        span: shown.end - shown.start,
    });
    chart
        .read(laid, wall_second(MORNING + 121), &newest_chosen())
        .unwrap();
    assert!(chart.reach_seconds.start < MORNING + 45);
    assert!(MORNING + 75 < chart.reach_seconds.end);

    let mut apps = chart
        .read_board(&chart.range_paced(laid, shown.clone()))
        .unwrap()
        .drawn;
    let alone = page_panels(
        &chart.graphs,
        chart.graphed(),
        &mut apps,
        (&shown, None),
        chart.read_charts(),
        None,
    );

    let alone = alone.unwrap();
    assert_eq!(chart.panels.len(), alone.len());
    for (cut, alone) in chart.panels.iter().zip(&alone) {
        let cut = Panel {
            reach: None,
            ..(**cut).clone()
        };
        assert_eq!(cut, **alone);
    }
    let surge = values(panel(&chart, "board-cpu"), "Surge");
    assert_eq!(surge[..3], [Some(0.0), Some(0.0), Some(25.0)]);
}

/// The first second that the range `shown` of a recording of the two minutes from `MORNING` reads.
fn first_read(label: &str, shown: std::ops::Range<u64>) -> u64 {
    let path = recording_path(label);
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    for tick in 0..120 {
        append_tick(&mut appender, tick, true);
    }
    appender.close();
    let mut chart = FilesChart::new(path);
    let laid = Laid::Held(TimeWindow {
        first: shown.start,
        span: shown.end - shown.start,
    });
    let now = wall_second(MORNING + 121);
    chart.read(laid, now, &newest_chosen()).unwrap();

    chart.range_paced(laid, shown).first_read
}

#[test]
fn a_range_older_than_its_recording_reads_from_where_the_recording_begins() {
    // Goal: a range that grows over a young recording is known to hold the readings it held.
    // Method: read ten minutes that end with the two recorded.
    let shown = MORNING - 480..MORNING + 120;

    assert_eq!(first_read("board-first-read-young", shown), MORNING);
}

#[test]
fn a_range_within_its_recording_reads_from_its_own_first_second() {
    // Goal: the seconds a chart reads around its range are none of the range's readings.
    // Method: read the last minute of the two recorded.
    let shown = MORNING + 60..MORNING + 120;

    assert_eq!(first_read("board-first-read-within", shown), MORNING + 60);
}

#[test]
fn a_chart_by_app_drawn_over_spans_holds_no_table_of_its_apps() {
    // Goal: a page of a long range holds nothing of what the Apps of its charts read once they are
    // drawn, and one of seconds keeps it for the table that lists the highest of each line.
    // Method: draw two minutes as seconds and as a part of two hours, and look at what is left.
    let path = recording_path("board-let-go");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    for tick in 0..120 {
        append_tick(&mut appender, tick, true);
    }
    appender.close();
    let mut chart = FilesChart::new(path);
    let held = [120, 7_200].map(|span| {
        let shown = MORNING..MORNING + span;
        let laid = Laid::Held(TimeWindow {
            first: shown.start,
            span,
        });
        let now = wall_second(MORNING + 121);
        chart.read(laid, now, &newest_chosen()).unwrap();
        let mut apps = chart
            .read_board(&chart.range_paced(laid, shown.clone()))
            .unwrap()
            .drawn;
        assert!(apps.iter().any(OwnersDrawn::holds_points_test));

        let charts = chart.read_charts();
        let range = (&shown, None);
        page_panels(&chart.graphs, &chart.points, &mut apps, range, charts, None).unwrap();

        apps.iter().any(OwnersDrawn::holds_points_test)
    });

    assert_eq!(held, [true, false]);
}

#[test]
fn a_graph_of_states_leaves_a_missed_tick_and_a_missing_reading_empty() {
    // Goal: a second nobody read never looks calm. Method: record a memory pressure that rises
    // and falls around a missed tick, on a Mac that says nothing of its battery.
    let path = recording_path("board-states");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    for (tick, pressure) in [(1, 0.0), (2, 1.0), (4, 2.0), (5, 0.0)] {
        let mut second = Second::new();
        tick_at(&mut second, MORNING + tick, tick);
        second
            .machine
            .push(files_value("memory_pressure", 0, pressure));
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    let mut chart = FilesChart::new(path);
    let laid = Laid::Newest(Range::Last(5));
    let now = wall_second(MORNING + 6);

    chart.read(laid, now, &newest_chosen()).unwrap();

    let states = panel(&chart, "board-states");
    assert_eq!(
        values(states, "Memory pressure"),
        [Some(0.0), Some(1.0), None, Some(2.0), Some(0.0)]
    );
    assert_eq!(values(states, "Battery"), [None; 5]);
}

#[test]
fn a_graph_of_cores_has_a_row_for_each_core_the_mac_has() {
    // Goal: every core is accounted for and none is made up, and a missed tick has no reading.
    // Method: read a Mac with a core of each performance level, whose slower one macOS numbers
    // first and is the busier.
    let chart = board("board-cores", None);

    let cores = panel(&chart, "board-cores");

    assert!(matches!(cores.board.form, BoardForm::Cores(_)));
    let names: Vec<_> = cores.lines.iter().map(|line| line.name.as_str()).collect();
    assert_eq!(names, ["Super 1", "Performance 0"]);
    assert_eq!(values(cores, "Super 1"), [Some(25.0); 4]);
    assert_eq!(values(cores, "Performance 0"), [Some(50.0); 4]);
}

#[test]
fn an_app_that_ran_fewer_processes_was_read_as_often() {
    // Goal: a stretch in which an App worked with one process can be the busiest of its point,
    // whatever number of them it ran later.
    // Method: have Alpha run one process for three seconds and three for the next two, and look for
    // points its line holds too few seconds of.
    let mut stated = format!("cpus 1 1\nsecond {MORNING}\n");
    for second in 1..6 {
        let processes = if second < 4 { 100..101 } else { 100..103 };
        writeln!(stated, "second {}", MORNING + second).unwrap();
        for process in processes {
            write!(
                stated,
                "process {process} alpha /Applications/Alpha.app\nusage user_ns 100000000\n"
            )
            .unwrap();
        }
    }
    let recording = recording_path("everything-fewer-processes");
    recording_files::stated::write(&stated, &recording).unwrap();
    let mut chart = FilesChart::new(recording);

    let laid = Laid::Newest(Range::Last(5));
    let now = wall_second(MORNING + 6);
    chart.read(laid, now, &newest_chosen()).unwrap();

    let lines = &panel(&chart, "board-cpu").lines;
    let alpha = lines.iter().find(|line| line.name == "Alpha").unwrap();
    assert_eq!(alpha.values.iter().flatten().count(), 5);
    assert!(alpha.scant.is_empty(), "{:?}", alpha.scant);
}

#[test]
fn the_first_second_of_a_run_has_no_rate_and_not_a_zero() {
    // Goal: a rate takes two ticks, so the second a collector starts in never looks idle, while
    // the memory held then is read. Method: chart the recording from its first tick.
    let mut chart = FilesChart::new(recording("board-first-tick"));
    let laid = Laid::Newest(Range::Last(6));
    let now = wall_second(MORNING + 6);
    chart.read(laid, now, &newest_chosen()).unwrap();

    let first = |id, name| values(panel(&chart, id), name)[0];

    assert_eq!(first("board-cpu", "Steady"), None);
    assert_eq!(first("board-cpu", "Other apps"), None);
    assert_eq!(first("board-memory", "Steady"), Some(1.0));
    assert_eq!(first("board-memory", "Surge"), Some(0.0));
}

#[test]
fn a_reading_the_mac_does_not_have_leaves_its_apps_and_no_total() {
    // Goal: a Mac without a memory reading shows the Apps' memory and guesses no total.
    // Method: the recording holds no memory reading of the whole Mac.
    let chart = board("board-memory-missing", None);

    let memory = panel(&chart, "board-memory");

    assert_eq!(values(memory, "Steady"), [Some(1.0); 4]);
    assert_eq!(values(memory, "Rest of the Mac"), [None; 4]);
    assert_eq!(values(memory, "Whole Mac"), [None; 4]);
}

#[test]
fn an_app_has_one_color_on_the_whole_board() {
    // Goal: a color learned in one chart names the same App in the others and in the table.
    // Method: Surge leads the memory and Steady the processor, and both keep their color.
    let chart = board("board-colors", None);
    let color = |id: &str, name: &str| {
        let panel = panel(&chart, id);
        let line = panel.lines.iter().find(|line| line.name == name);
        line.unwrap().color.clone()
    };

    let table = chart.board.range.as_ref().unwrap();

    assert_ne!(color("board-cpu", "Steady"), color("board-cpu", "Surge"));
    for app in &table.apps {
        assert_eq!(app.color, Some(color("board-cpu", &app.name).as_str()));
        assert_eq!(app.color, Some(color("board-memory", &app.name).as_str()));
    }
}

#[test]
fn a_board_s_table_averages_the_range_and_reads_the_second_shown() {
    // Goal: the table says what each App used over the range, and at a second only what ran.
    // Method: read the range, then the second before Surge started.
    let range = board("board-table-range", None);
    let second = board("board-table-second", Some(MORNING + 4));

    let table = range.board.range.as_ref().unwrap();
    let surge = table.apps.iter().find(|app| app.name == "Surge").unwrap();
    assert_eq!(table.second, None);
    assert_eq!(surge.processor_percent, Some(6.25));
    assert_eq!(surge.memory_bytes, Some(2.0_f64.powi(29)));
    assert_eq!(surge.processes, Some(0.25));
    let table = second.board.second.as_ref().unwrap();
    let names: Vec<_> = table.apps.iter().map(|app| app.name.as_str()).collect();
    assert_eq!(table.second, Some(MORNING + 4));
    assert_eq!(names, ["Steady"]);
    assert_eq!(table.apps[0].processor_percent, Some(12.5));
    assert_eq!(table.apps[0].key.1, STEADY.as_bytes());
}

#[test]
fn a_missed_second_lists_no_app() {
    // Goal: a second the recording missed lists no App at zero.
    // Method: show the missed tick.
    let chart = board("board-table-missed", Some(MORNING + 3));

    let table = chart.board.second.as_ref().unwrap();

    assert_eq!(table.second, Some(MORNING + 3));
    assert_eq!(table.apps, []);
}
