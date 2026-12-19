use recording_files::lifecycle::{Outcome, Recording};
use recording_files::read::{Points, Reader};
use recording_files::second::Second;

use super::{CoreRead, cores_lines};
use crate::live_cpu_history::{CPUHistory, PAGE_CPUS};
use crate::live_hover::Target;
use crate::live_projection::files_projection::tests::{
    appender_start, cpu_second_at, recording_path,
};

const SECOND_NS: u64 = 1_000_000_000;
/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;

#[test]
fn two_runs_of_one_wall_second_stand_in_the_order_of_their_clocks() {
    // Goal: a heatmap draws two collector runs whose ticks share a wall second, which the files
    // order by run, in the order their clocks took them.
    // Method: append three ticks of run 1 half a second into each second, then three of run 2
    // a tenth of a second into each second from the third, so run 2's first tick comes before run
    // 1's last within one wall second, and read the heatmap of CPU 0.
    let path = recording_path("history-files-two-runs");
    let recording = Recording::open(&path).unwrap();
    append_ticks(
        &recording,
        [1; 16],
        &[(MORNING, 500), (MORNING + 1, 500), (MORNING + 2, 500)],
    );
    append_ticks(
        &recording,
        [2; 16],
        &[(MORNING + 2, 100), (MORNING + 3, 100), (MORNING + 4, 100)],
    );

    let rows = heatmap_rows(&path, MORNING + 4);

    assert_eq!(
        rows[0],
        [None, Some(10.0), None, Some(20.0), Some(10.0), Some(20.0)]
    );
}

#[test]
fn a_second_held_alone_inspects_the_reading_of_it_a_page_the_files_draw_shows() {
    // Goal: where two runs read a second held alone, the heatmap inspects the reading of it that
    // a page the files draw shows, the newest the files name, rather than the one whose clock
    // came last (GLOSSARY Hold).
    // Method: append three ticks of run 1 half a second into each second, then three of run 2 a
    // tenth of a second into each second from the third, so run 1's last tick comes after run
    // 2's first within one wall second, inspect that second held alone, and read the run of the
    // reading the inspection names.
    let path = recording_path("history-files-held-second");
    let recording = Recording::open(&path).unwrap();
    append_ticks(
        &recording,
        [1; 16],
        &[(MORNING, 500), (MORNING + 1, 500), (MORNING + 2, 500)],
    );
    append_ticks(
        &recording,
        [2; 16],
        &[(MORNING + 2, 100), (MORNING + 3, 100), (MORNING + 4, 100)],
    );
    let history = heatmap(&path, MORNING + 4);
    let held = Target::of_second(MORNING + 2);

    let inspection = history.target_inspection(&held, 0).unwrap();

    let target = history.target(inspection).unwrap();
    assert_eq!(target.name().map(|name| name.run), Some([2; 16]));
}

#[test]
fn a_reading_whose_tick_before_lies_two_seconds_back_has_no_busy_share() {
    // Goal: a reading whose interval spans a second no reading stands in shows no busy share,
    // since the heatmap draws an interval within the seconds of its two readings, and the
    // heatmap still draws the readings around it.
    // Method: append three ticks of one run, the second a moment past the start of the second
    // after the one past the first, and read the heatmap of CPU 0.
    let path = recording_path("history-files-late-tick");
    let recording = Recording::open(&path).unwrap();
    append_ticks(
        &recording,
        [1; 16],
        &[(MORNING, 990), (MORNING + 2, 10), (MORNING + 3, 0)],
    );

    let rows = heatmap_rows(&path, MORNING + 3);

    assert_eq!(rows[0], [None, None, Some(20.0)]);
}

#[test]
fn the_first_reading_runs_from_a_reading_before_the_heatmap_s_seconds() {
    // Goal: the heatmap's 900 seconds leave out the second before them, whose reading the first
    // of them still runs from, and a reading whose tick before the files do not hold has no busy
    // share.
    // Method: append ticks 0 and 1 of one run, 900 and 899 seconds before the newest, and tick 5
    // at the newest, and read the heatmap of CPU 0.
    let path = recording_path("history-files-lead-in");
    let recording = Recording::open(&path).unwrap();
    let newest = MORNING + 900;
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for (wall_second, tick) in [(MORNING, 0), (MORNING + 1, 1), (newest, 5)] {
        cpu_second_at(&mut second, wall_second, tick);
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();

    let rows = heatmap_rows(&path, newest);

    assert_eq!(rows[0], [Some(10.0), None]);
}

#[test]
fn a_heatmap_whose_newest_reading_is_a_run_s_first_draws_the_readings_before_it() {
    // Goal: in the second after the collector restarts, the heatmap still draws its CPUs, whose
    // count the new run's first reading does not name, since the files keep a CPU's ticks as
    // their change since the tick before, and that reading draws as a gap.
    // Method: append three ticks of run 1, then run 2's first tick two seconds later, and read
    // the heatmap.
    let path = recording_path("history-files-restart");
    let recording = Recording::open(&path).unwrap();
    append_ticks(
        &recording,
        [1; 16],
        &[(MORNING, 500), (MORNING + 1, 500), (MORNING + 2, 500)],
    );
    append_ticks(&recording, [2; 16], &[(MORNING + 4, 500)]);

    let rows = heatmap_rows(&path, MORNING + 4);

    assert_eq!(
        rows,
        [
            [None, Some(10.0), Some(20.0), None],
            [None, Some(20.0), Some(40.0), None]
        ]
    );
}

/// Appends ticks 0 onward of run `run`, each at the milliseconds into the wall second `ticks`
/// gives it.
fn append_ticks(recording: &Recording, run: [u8; 16], ticks: &[(u64, u64)]) {
    let mut appender = appender_start(recording, run);
    let mut second = Second::new();
    for (tick, &(wall_second, milliseconds)) in (0..).zip(ticks) {
        cpu_second_at(&mut second, wall_second, tick);
        second.tick.wall_ns += milliseconds * SECOND_NS / 1000;
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// The busy share of each CPU in each reading of the heatmap the files of `path` give up to
/// wall second `now_second`.
fn heatmap_rows(path: &std::path::Path, now_second: u64) -> Vec<Vec<Option<f64>>> {
    heatmap(path, now_second)
        .cpus()
        .iter()
        .map(|row| row.busy_percent().to_vec())
        .collect()
}

/// The heatmap the files of `path` give up to wall second `now_second`.
fn heatmap(path: &std::path::Path, now_second: u64) -> CPUHistory {
    let mut points = Points::new(&cores_lines(PAGE_CPUS));
    let end = now_second + 1;
    let window = end.saturating_sub(crate::time_range::HISTORY_SECONDS)..end;
    Reader::new()
        .read_seconds(path, window.start.saturating_sub(1)..end, &mut points)
        .unwrap();
    let CoreRead::Shown(Some(history)) =
        CPUHistory::from_files(&points, &window, PAGE_CPUS).unwrap()
    else {
        panic!("the recording holds readings for a page of cores");
    };
    history
}

#[test]
fn ticks_whose_cpus_were_not_read_draw_as_a_gap_in_the_heatmap() {
    // Goal: readings that name no logical CPU, as a damaged column or a read of no CPU leaves
    // them, draw no busy share, and the heatmap still draws the readings around them rather than
    // refusing an interval from a reading of no CPU to one of two.
    // Method: append six ticks of one run whose third and fourth read no CPU, and read the
    // heatmap of CPU 0.
    let path = recording_path("history-files-unread-cpus");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..6 {
        cpu_second_at(&mut second, MORNING + tick, tick);
        if (2..4).contains(&tick) {
            second.machine.clear();
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();

    let rows = heatmap_rows(&path, MORNING + 5);

    assert_eq!(
        rows[0],
        [None, Some(10.0), None, None, Some(40.0), Some(50.0)]
    );
}
