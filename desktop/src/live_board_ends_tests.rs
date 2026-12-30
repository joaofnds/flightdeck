//! What a board's table counts of the spans its range begins and ends in.
use std::ops::Range;
use std::path::PathBuf;

use recording_files::level::Level;
use recording_files::lifecycle::Recording;
use recording_files::read::{Points, Reader};

use super::super::everything_tests::append_tick;
#[cfg(feature = "automation")]
use super::super::let_go_tests::{FIRST, NOW, recording_let_go};
use super::super::tests::{HOUR_SECONDS, MORNING, newest_chosen, wall_second};
use super::super::{FilesChart, Laid};
use crate::chart_axes::TimeWindow;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};
use crate::live_projection::{BoardApp, app_name, measure_index};

/// A processor second of the recorded Mac's two cores is this many nanoseconds for each percent.
const PERCENT_NS: f64 = 2e7;

/// Records the ticks `ticks`, Surge in those that `surged` names.
fn recorded(
    label: &str,
    ticks: impl IntoIterator<Item = u64>,
    surged: impl Fn(u64) -> bool,
) -> PathBuf {
    let path = recording_path(label);
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    for tick in ticks {
        append_tick(&mut appender, tick, surged(tick));
    }
    appender.close();
    path
}

fn held(seconds: &Range<u64>) -> Laid {
    Laid::Held(TimeWindow {
        first: seconds.start,
        span: seconds.end - seconds.start,
    })
}

/// What Surge used of the processor and held of the memory in the table of `chart`.
fn listed(chart: &FilesChart) -> [Option<f64>; 2] {
    listed_of(chart, "Surge")
}

fn listed_of(chart: &FilesChart, name: &str) -> [Option<f64>; 2] {
    let table = chart.board.range.as_ref().unwrap();
    let app = table.apps.iter().find(|app| app.name == name);
    app.map_or([None; 2], |app: &BoardApp| {
        [app.processor_percent, app.memory_bytes]
    })
}

/// The same by every second of `seconds` that the recording at `path` holds.
fn read_by_seconds(path: &std::path::Path, seconds: Range<u64>) -> [Option<f64>; 2] {
    read_by((path, "Surge"), seconds, Level::Second)
}

/// The same of the App `name` by every span of `level` of `seconds`.
fn read_by(
    (path, name): (&std::path::Path, &str),
    seconds: Range<u64>,
    level: Level,
) -> [Option<f64>; 2] {
    let [cpu, memory] = ["cpu_ns", "footprint_bytes"].map(measure_index);
    let mut points = Points::with_apps(&[], &[cpu, memory]);
    let mut reader = Reader::new();
    reader.read_at(path, seconds, level, &mut points).unwrap();
    let read = [cpu, memory].map(|measure| {
        let ranked = points.ranked_apps(measure).unwrap();
        let mut apps = ranked.ranked().iter();
        let app = apps.find(|app| app_name(app.kind, &app.key) == name);
        (ranked.reading(app.unwrap()), ranked.seconds())
    });
    let [(used, _), (held, read_seconds)] = read;
    let sum = u32::try_from(held.sum >> 20).unwrap();
    let mebibytes = f64::from(sum) / f64::from(u32::try_from(read_seconds).unwrap());
    [
        used.value.map(|value| value / PERCENT_NS),
        (held.sum > 0).then_some(mebibytes * f64::from(1 << 20)),
    ]
}

fn assert_close<const COUNT: usize>(listed: [Option<f64>; COUNT], read: [Option<f64>; COUNT]) {
    for (listed, read) in listed.into_iter().zip(read) {
        let (listed, read) = (listed.unwrap(), read.unwrap());
        assert!((listed - read).abs() < read * 1e-9, "{listed} for {read}");
    }
}

#[test]
fn the_table_counts_the_minute_the_range_ends_in() {
    // Goal: an App that works now is in the table of the last hours at once, and with what the
    // graphs beside it say, not once its minute is over.
    // Method: end two hours 36 seconds into a minute in which alone Surge ran, and compare with
    // what every second read.
    let path = recorded("ends-newest", 0..96, |tick| (70..81).contains(&tick));
    let mut chart = FilesChart::new(path.clone());
    let shown = MORNING + 96 - 2 * HOUR_SECONDS..MORNING + 96;

    chart
        .read(held(&shown), wall_second(MORNING + 96), &newest_chosen())
        .unwrap();

    assert_eq!(chart.points.level(), Level::Minute);
    assert_close(listed(&chart), read_by_seconds(&path, shown));
}

#[test]
fn the_table_counts_no_second_past_either_end_of_its_range() {
    // Goal: the table says what the Apps did in the range alone, wherever in a minute it begins
    // and ends. Method: show two hours that begin and end within a minute, with Surge at work in
    // both of those before and after the ends too, and compare with what every second read.
    let end = 2 * HOUR_SECONDS + 15;
    let surges = [10..20, 30..41, end - 10..end - 4, end + 5..end + 16];
    let ticks = (0..100).chain(end - 25..end + 45);
    let path = recorded("ends-past", ticks, |tick| {
        surges.iter().any(|surge| surge.contains(&tick))
    });
    let mut chart = FilesChart::new(path.clone());
    let shown = MORNING + 25..MORNING + end;

    let now = wall_second(MORNING + end + 45);
    chart.read(held(&shown), now, &newest_chosen()).unwrap();

    assert_eq!(chart.points.level(), Level::Minute);
    assert_close(listed(&chart), read_by_seconds(&path, shown));
}

#[test]
fn the_table_counts_the_minutes_a_range_of_hours_is_cut_in() {
    // Goal: an App that worked for less than a minute at either end of half a day is in its table
    // too. Method: show a range read in spans of ten minutes that begins and ends within a minute,
    // with Surge at work in those two minutes alone, and compare with what every second read.
    let end = 13 * HOUR_SECONDS + 470;
    let surges = [30..50, end - 45..end - 5, end + 3..end + 9];
    let ticks = (0..100).chain(end - 100..end + 45);
    let path = recorded("ends-hours", ticks, |tick| {
        surges.iter().any(|surge| surge.contains(&tick))
    });
    let mut chart = FilesChart::new(path.clone());
    let shown = MORNING + 20..MORNING + end;

    let now = wall_second(MORNING + end + 45);
    chart.read(held(&shown), now, &newest_chosen()).unwrap();

    assert_eq!(chart.points.level(), Level::TenMinutes);
    assert_close(listed(&chart), read_by_seconds(&path, shown));
}

#[test]
fn a_range_that_ends_later_in_a_minute_still_recorded_reads_it_again() {
    // Goal: the table of a range picked anew counts what was recorded since the last one.
    // Method: show two hours that end 20 seconds into a minute of which 30 are recorded, record
    // Surge at work, and show two hours that end 25 seconds later.
    let path = recording_path("ends-filling");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    for tick in 0..90 {
        append_tick(&mut appender, tick, false);
    }
    let mut chart = FilesChart::new(path.clone());
    let mut read_to = |end: u64, now: u64| {
        let shown = MORNING + end - 2 * HOUR_SECONDS..MORNING + end;
        let now = wall_second(MORNING + now);
        chart.read(held(&shown), now, &newest_chosen()).unwrap();
        (listed(&chart), shown)
    };
    read_to(80, 90);
    for tick in 90..115 {
        append_tick(&mut appender, tick, true);
    }

    let (listed, shown) = read_to(105, 115);

    assert_close(listed, read_by_seconds(&path, shown));
    appender.close();
}

#[test]
fn a_range_that_moves_on_reads_the_minute_it_begins_in_once() {
    // Goal: the ends cost a read a minute and not one a second. Method: read two hours from within
    // a minute, and again from five seconds later in the same one and from the next.
    let path = recorded("ends-once", 0..200, |tick| (30..41).contains(&tick));
    let mut chart = FilesChart::new(path);
    let mut read_from = |first: u64| {
        let shown = first..first + 2 * HOUR_SECONDS;
        chart
            .read(held(&shown), wall_second(shown.end), &newest_chosen())
            .unwrap();
        chart.readers.ends.files_read()
    };

    let once = read_from(MORNING + 25);

    assert!(once > 0);
    assert_eq!(read_from(MORNING + 30), once);
    assert!(read_from(MORNING + 65) > once);
}

#[cfg(feature = "automation")]
#[test]
fn an_end_whose_seconds_are_gone_is_read_in_spans_of_ten() {
    // Goal: a range of the days past counts its ends too, though their seconds are gone.
    // Method: begin two hours within a minute whose seconds the recording let go of, and compare
    // what its one App used of the processor with what every ten seconds read.
    let path = recording_let_go("ends-let-go");
    let mut chart = FilesChart::new(path.clone());
    let shown = FIRST + 20..FIRST + 20 + 2 * HOUR_SECONDS;

    chart
        .read(held(&shown), wall_second(NOW), &newest_chosen())
        .unwrap();

    let end = &chart.ends[0];
    assert_eq!(end.span, FIRST..FIRST + 60);
    assert_eq!(end.points.level(), Level::TenSeconds);
    assert_eq!(end.points.count(), 6);
    let [listed, _] = listed_of(&chart, "Steady");
    let [read, _] = read_by((&path, "Steady"), shown, Level::TenSeconds);
    assert_close([listed], [read]);
}
