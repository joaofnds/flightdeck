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

use super::{PLOT_PIXELS, Shown, line_of, newest_end, page_lines, page_panels};
use crate::chart_axes::TimeWindow;
use crate::data::{Panel, Peak, Thinning};
use crate::live_graphs::{Drawing, shipped};
use recording_files::level::Level;
use recording_files::lines::Line;

const SECOND_NS: u64 = 1_000_000_000;
/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;
/// The wall second the Mac these tests record booted at, before every second they record.
pub(crate) const BOOT_WALL_SECOND: u64 = 1_796_000_000;

#[test]
fn a_graph_draws_each_second_the_files_hold_and_breaks_at_a_restart() {
    // Goal: a graph of the kinds of core draws from a recording whose readings exist only in its
    // files, each kind named as the files' facts name it.
    // Method: append three seconds of one run and, two seconds later, three of another, of two
    // CPUs on a chip whose facts name one Super and one Performance CPU, read the newest sixteen
    // minutes, and draw the chart.
    let path = recording_path("files-cpu");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING);
    append_run(&recording, [2; 16], MORNING + 5);
    let newest = MORNING + 7;
    let minutes = newest + 1 - 960..newest + 1;
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, minutes.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = core_kinds(&points, minutes);

    let lines: Vec<_> = panel
        .lines
        .iter()
        .map(|line| (line.name.as_str(), line.values.to_vec()))
        .collect();
    assert_eq!(panel.id, "board-core-kinds");
    assert_eq!(
        lines,
        [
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
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, MORNING..MORNING + 5, PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, MORNING + 1..MORNING + 5, "board-clock");
    let line = &panel.lines[1];

    assert_eq!(line.values, [Some(3.0), None, None, Some(3.0)]);
    assert_eq!(
        [0, 1, 2, 3].map(|index| line.idle_at(index)),
        [false, true, false, false]
    );
    assert!(!panel.lines[0].idle_at(1));
}

#[test]
fn a_disk_response_line_over_two_hours_marks_ten_seconds_without_a_read_as_idle() {
    // Goal: the line of a disk's response runs on over ten seconds in which the disk served no
    // read, and breaks at ten of which macOS did not count the reads of one or of all, or in one
    // of which another disk was left out, since only the first surely has no response because
    // nothing was read.
    // Method: append a run that serves a read a second for ten seconds, none for ten, counts no
    // read for ten, then none in nine and leaves one uncounted, then none in ten with a disk left
    // out of one, and serves one a second for ten more. Draw two hours that end with it, which a
    // small plot reads by ten seconds.
    let path = recording_path("files-idle-disk");
    let recording = Recording::open(&path).unwrap();
    let (one, none) = (Reads::Served(1), Reads::Served(0));
    let mut served = [one, none, Reads::Uncounted, none, none, one].map(|reads| [reads; 10]);
    served[3][4] = Reads::Uncounted;
    served[4][4] = Reads::BesideLeftOut;
    append_reads(&recording, MORNING, served.as_flattened());
    let end = MORNING + 60;
    let hours = end - 7_200..end;
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, hours.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, hours, "board-disk-response");

    let line = &panel.lines[1];
    assert_eq!(line.name, "Read");
    assert_eq!(points.level(), Level::TenSeconds);
    assert_eq!(line.values, [Some(2.0), None, None, None, None, Some(2.0)]);
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(|index| line.idle_at(index)),
        [false, true, false, false, false, false]
    );
}

#[test]
fn a_disk_response_line_over_two_hours_marks_no_ten_seconds_as_idle_that_lost_some() {
    // Goal: the line of a disk's response breaks at ten seconds of which a damaged file gives some
    // alone, since the disk may have served a read in the others.
    // Method: append ten seconds without a read, damage the middle of their file, and draw two
    // hours that end with them, which a small plot reads by ten seconds.
    let path = recording_path("files-idle-disk-damaged");
    append_reads(
        &Recording::open(&path).unwrap(),
        MORNING,
        &[Reads::Served(0); 10],
    );
    open_file_damage(&path);
    let hours = MORNING + 10 - 7_200..MORNING + 10;
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, hours.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, hours, "board-disk-response");

    assert_eq!(points.count(), 1);
    assert!((1..10).contains(&points.ticks(0)));
    assert!(!panel.lines[1].idle_at(0));
}

#[test]
fn a_second_that_counts_no_cores_leaves_the_rows_of_the_cores_as_they_were() {
    // Goal: the first second after a missed one, which has no change of any CPU's ticks to count
    // the CPUs by, does not lay the graph of the cores out again. Method: chart three seconds of
    // a Mac of two CPUs, then those and one after a missed second.
    let path = recording_path("files-cores-uncounted");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..4 {
        cpu_second_at(&mut second, MORNING + tick, tick);
        if tick == 3 {
            second.tick.elapsed_ns = None;
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let form = |seconds: Range<u64>| {
        let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
        Reader::new()
            .read(&path, seconds.clone(), PLOT_PIXELS, &mut points)
            .unwrap();
        chart(&points, seconds, "board-cores").board.form.clone()
    };

    let counted = form(MORNING..MORNING + 3);

    let cores = counted.core_levels().iter().map(|level| level.cores);
    assert_eq!(cores.sum::<usize>(), 2);
    assert_eq!(form(MORNING..MORNING + 4), counted);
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
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, hour.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = core_kinds(&points, hour);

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
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(
            &path,
            newest + 1 - 3600..newest + 1,
            PLOT_PIXELS,
            &mut points,
        )
        .unwrap();

    let panel = core_kinds(&points, newest + 1 - 960..newest + 1);

    assert_eq!(points.count(), 6);
    assert_eq!(
        panel.places.as_deref(),
        Some(&[place(2, 0, 0), place(2, 1, 1), place(2, 2, 2)][..])
    );
}

#[test]
fn the_pointer_finds_each_run_of_a_repeated_second_inside_a_shorter_view() {
    // Look up two runs at the same second in a window that cuts off their first tick.
    // Without a name the later run wins. Neither run fills the gap before the third.
    let path = recording_path("files-point-repeated");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING);
    append_run(&recording, [2; 16], MORNING);
    append_run(&recording, [3; 16], MORNING + 5);
    let mut points = Points::new(&[]);
    Reader::new()
        .read_seconds(&path, MORNING..MORNING + 8, &mut points)
        .unwrap();
    let view = MORNING + 1..MORNING + 6;
    let lookup = |offset, name| super::files_point_index(&points, &view, MORNING + offset, name);

    assert_eq!(lookup(0, None), None);
    assert_eq!(lookup(1, Some(place(1, 1, 1))), Some(0));
    assert_eq!(lookup(1, Some(place(2, 1, 1))), Some(1));
    assert_eq!(lookup(1, None), Some(1));
    assert_eq!(lookup(1, Some(place(3, 1, 1))), None);
    assert_eq!(lookup(4, None), None);
    assert_eq!(lookup(5, None), Some(4));
    assert_eq!(lookup(6, None), None);
}

#[test]
fn a_day_draws_a_point_for_each_minute_the_files_hold() {
    // Goal: a chart of a day draws from the files' minutes, each point standing for the minute
    // it summarizes, since a day has more seconds than its plot has pixels.
    // Method: append a run whose first tick, which has no busy share, is the second before a
    // minute, and another whose first tick is that minute's last second, read the day up to the
    // end of the minute after at the width of a small plot, which reads minutes, and draw the
    // chart. Each later minute draws the mean of its two shares. Check that the first minute keeps
    // its one tick and has no busy share to draw.
    let path = recording_path("files-day");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING - 1);
    append_run(&recording, [2; 16], MORNING + 59);
    let end = MORNING + 120;
    let day = end - 86_400..end;
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, day.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = core_kinds(&points, day);

    let lines: Vec<_> = panel
        .lines
        .iter()
        .map(|line| (line.name.as_str(), line.values.to_vec()))
        .collect();
    assert_eq!(points.ticks(0), 1);
    let minute = |busy| [None, Some(busy), Some(busy)].to_vec();
    assert_eq!(
        lines,
        [("Performance", minute(15.0)), ("Super", minute(30.0)),]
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
    // of the minute after at the width of a small plot, which reads minutes, and ask where the
    // chart ends.
    let path = recording_path("files-day-end");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING);
    let end = MORNING + 120;
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, end - 86_400..end, PLOT_PIXELS, &mut points)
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
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, minutes.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = core_kinds(&points, minutes);

    let lines: Vec<_> = panel
        .lines
        .iter()
        .map(|line| (line.name.as_str(), line.values.len()))
        .collect();
    assert_eq!(panel.id, "board-core-kinds");
    assert_eq!(lines, [("Core level 1", 0), ("Core level 0", 0)]);
    assert_eq!(panel.window, None);
}

#[test]
fn every_shipped_graph_of_the_whole_mac_draws_its_readings_from_the_files() {
    // Goal: no graph a user can place shows the readings the files hold as missing, over the range
    // it is given.
    // Method: append a run whose ticks each hold every reading a graph draws, read the newest
    // sixteen minutes of the lines the graphs draw, draw them, and name each that holds no
    // reading. A graph by App draws none here, since it reads its owners apart.
    let path = recording_path("files-every-graph");
    let recording = Recording::open(&path).unwrap();
    append_every_reading(&recording, [1; 16], MORNING);
    let minutes = MORNING + 3 - 960..MORNING + 3;
    let graphs = &shipped().graphs;
    let mut points = Points::new(&page_lines(graphs, Shown::Every));
    Reader::new()
        .read(&path, minutes.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panels = page_panels(
        graphs,
        &points,
        &mut [],
        (&minutes, None),
        Shown::Every,
        None,
    )
    .unwrap();

    let whole_mac = graphs
        .iter()
        .filter(|graph| !matches!(graph.drawing, Drawing::Split(_)));
    let whole_mac: BTreeSet<_> = whole_mac.map(|graph| graph.id.as_str()).collect();
    let unread: Vec<_> = panels
        .iter()
        .filter(|panel| whole_mac.contains(panel.id.as_str()))
        .filter(|panel| {
            let mut values = panel.lines.iter().flat_map(|line| &line.values);
            values.all(Option::is_none)
        })
        .map(|panel| panel.id.as_str())
        .collect();
    assert!(!whole_mac.is_empty());
    assert_eq!(unread, Vec::<&str>::new());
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
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, day.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, day, "board-states");

    let line = &panel.lines[0];
    assert_eq!(line.values[..3], [None, Some(2.0), None]);
    assert_eq!(line.partial, [1]);
}

#[test]
fn a_chart_of_states_over_a_day_draws_a_cell_for_each_minute() {
    // Goal: a chart of states over a day draws a cell for each minute of its range, since a day
    // has more seconds than its plot has pixels, and a cell for each second would hold 86,400.
    // Method: append a run whose three ticks read normal memory pressure, read the day up to the
    // end of the minute after at the width of a small plot, which reads minutes, and draw the
    // graph of states.
    let path = recording_path("files-day-states");
    let recording = Recording::open(&path).unwrap();
    append_states(&recording, MORNING, [0, 0, 0]);
    let end = MORNING + 120;
    let day = end - 86_400..end;
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, day.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, day, "board-states");

    let cells = &panel.lines[0].values;
    let positions = panel.positions.as_ref().unwrap();
    assert_eq!(cells.len(), 1_440);
    assert_eq!(cells[1_437..], [None, Some(0.0), None]);
    assert_eq!(positions.get(1_438).copied(), Some(1_438.5 / 1_440.0));
}

/// The graph of how busy each kind of core was, drawn from `points` over wall seconds `seconds`.
fn core_kinds(points: &Points, seconds: Range<u64>) -> Rc<Panel> {
    chart(points, seconds, "board-core-kinds")
}

/// The shipped graph `id` drawn from `points` over wall seconds `seconds`.
fn chart(points: &Points, seconds: Range<u64>, id: &str) -> Rc<Panel> {
    let panels = page_panels(
        &shipped().graphs,
        points,
        &mut [],
        (&seconds, None),
        Shown::Every,
        None,
    );
    let chart = panels.unwrap().into_iter().find(|panel| panel.id == id);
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
    append_every_reading_of_apps_by(recording, run, (first, 1_000_000), apps);
}

/// As `append_every_reading_of_apps`, where the first App reads `unit` in the first second.
pub(crate) fn append_every_reading_of_apps_by(
    recording: &Recording,
    run: [u8; 16],
    (first, unit): (u64, i64),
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
            let reading = i64::try_from(tick + 1).unwrap() * unit * i64::from(program + 1);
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

/// An appender of run `run` of a `MacBook` with six Super and twelve Performance CPUs.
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

/// What one second reads of the disks.
#[derive(Clone, Copy)]
enum Reads {
    /// The disk served this many reads, each in 2 ms.
    Served(i64),
    /// macOS gave no count of the disk's reads.
    Uncounted,
    /// The disk served none, and the collector left another disk out.
    BesideLeftOut,
}

/// Appends a tick of run 1 at each wall second from `first`, each reading `reads` of the disks.
fn append_reads(recording: &Recording, first: u64, reads: &[Reads]) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();

    for (tick, reads) in (0..).zip(reads) {
        tick_at(&mut second, first + tick, tick);
        let scanned = i64::try_from(DisksScan::Complete.value()).unwrap();
        let (served, left_out) = match *reads {
            Reads::Served(count) => (Some(count), 0),
            Reads::Uncounted => (None, 0),
            Reads::BesideLeftOut => (Some(0), 1),
        };
        let readings = [
            ("disk_reads", served),
            ("disk_read_ns", served.map(|count| count * 2_000_000)),
            ("disk_failed", Some(0)),
            ("disks_scan_state", Some(scanned)),
            ("disks_left_out", Some(left_out)),
        ];
        for (name, value) in readings {
            let series = Series {
                reading: code(name),
                instance: 0,
            };
            let value = value.map(|value| MachineValue { series, value });
            second.machine.extend(value);
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// Damages the middle of the one open file of `recording`, which a read from its start stops at
/// and one that goes on from what it decoded does not.
pub(crate) fn open_file_damage(recording: &Path) {
    let open = open_file_of(recording);
    let mut bytes = std::fs::read(&open).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xFF;
    std::fs::write(&open, bytes).unwrap();
}

/// The one open file of `recording`, the one its run appends to.
pub(crate) fn open_file_of(recording: &Path) -> PathBuf {
    let open = std::fs::read_dir(recording.join("open")).unwrap();
    let mut paths: Vec<PathBuf> = open.map(|entry| entry.unwrap().path()).collect();
    assert_eq!(paths.len(), 1);
    paths.remove(0)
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

#[test]
fn every_line_a_graph_draws_is_a_line_the_files_summarize() {
    // Goal: a graph whose line the files do not summarize fails, so none goes without its series
    // over a long range.
    // Method: read back each line of the shipped graphs from the code and instance the files name
    // it by.
    let lines = page_lines(&shipped().graphs, Shown::Every);

    let unmapped: Vec<_> = lines
        .iter()
        .filter(|line| Line::of(line.code(), line.instance()) != Some(**line))
        .collect();

    assert!(!lines.is_empty());
    assert_eq!(unmapped, Vec::<&Line>::new());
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
const FILES_READINGS: [(&str, u32, f64); 62] = [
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
    ("gpu_split_scene_count", 0, 3.0),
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
    // ones, read the day at the width of a small plot, which reads minutes, and draw the
    // graph of states.
    let path = recording_path("files-day-worst-state");
    let recording = Recording::open(&path).unwrap();
    append_states(&recording, MORNING, [0, 2, 0]);
    let end = MORNING + 120;
    let day = end - 86_400..end;
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, day.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, day, "board-states");

    let line = &panel.lines[0];
    let reach = line.extremes.as_ref().unwrap().at(1_438).unwrap();
    assert_eq!(line.values[1_438], Some(2.0));
    assert_eq!(reach.peak.wall_second, MORNING + 1);
}

#[test]
fn a_minute_of_states_shows_the_fans_at_their_mean_speed() {
    // Goal: the fans are not called fast for twelve hours because of one second in every few
    // minutes, while the graph of their speed draws them slow. Method: a minute at 1,200 rpm but
    // for a second at 5,600, and one at 2,600 but for a second at 1,200, drawn by the minute.
    let path = recording_path("files-day-fans-state");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let mut second = Second::new();
    for tick in 0..120 {
        let speed = match tick {
            30 => 5_600.0,
            0..60 | 90 => 1_200.0,
            _ => 2_600.0,
        };
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.push(files_value("fan_rpm", 0, speed));
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let end = MORNING + 120;
    let day = end - 86_400..end;
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, day.clone(), PLOT_PIXELS, &mut points)
        .unwrap();

    let panel = chart(&points, day, "board-states");

    let fans = panel.lines.iter().find(|line| line.name == "Fans").unwrap();
    let words = fans.values[1_438..].iter().map(|state| {
        let (word, _) = crate::charts::states::StateRow::Fans.shown(*state)?;
        Some(word)
    });
    assert_eq!(words.collect::<Vec<_>>(), [Some("Slow"), Some("Fast")]);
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

#[test]
fn a_network_graph_tells_an_idle_second_from_a_reset() {
    // Goal: a user can tell a measured idle second from one whose counters were reset.
    // Method: read two interfaces that reset together, then recover one at a time without
    // receiving any bytes, and draw what the Mac received at each tick.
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
    let mut points = Points::new(&page_lines(&shipped().graphs, Shown::Every));
    Reader::new()
        .read(&path, MORNING..MORNING + 4, PLOT_PIXELS, &mut points)
        .unwrap();

    let network = chart(
        &points,
        MORNING + 1..MORNING + 4,
        "board-network-directions",
    );

    let received = &network.lines[0];
    assert_eq!(received.name, "In");
    assert_eq!(received.values, [None, Some(0.0), Some(0.0)]);
}
