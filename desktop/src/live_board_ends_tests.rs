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
use crate::live_projection::{BoardApp, measure_index};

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
    let table = chart.board.range.as_ref().unwrap();
    let surge = table.apps.iter().find(|app| app.name == "Surge");
    surge.map_or([None; 2], |app: &BoardApp| {
        [app.processor_percent, app.memory_bytes]
    })
}

/// The same by every second of `seconds` that the recording at `path` holds.
fn read_by_seconds(path: &std::path::Path, seconds: Range<u64>) -> [Option<f64>; 2] {
    let [cpu, memory] = ["cpu_ns", "footprint_bytes"].map(measure_index);
    let mut points = Points::with_apps(&[], &[cpu, memory]);
    let mut reader = Reader::new();
    let level = Level::Second;
    reader.read_at(path, seconds, level, &mut points).unwrap();
    let read = [cpu, memory].map(|measure| {
        let ranked = points.ranked_apps(measure).unwrap();
        let mut apps = ranked.ranked().iter();
        let surge = apps.find(|app| app.key.ends_with(b"Surge.app")).unwrap();
        (ranked.reading(surge), ranked.seconds())
    });
    let [(used, _), (held, read_seconds)] = read;
    let sum = u32::try_from(held.sum >> 20).unwrap();
    let mebibytes = f64::from(sum) / f64::from(u32::try_from(read_seconds).unwrap());
    [
        used.value.map(|value| value / PERCENT_NS),
        Some(mebibytes * f64::from(1 << 20)),
    ]
}

fn assert_close(listed: [Option<f64>; 2], read: [Option<f64>; 2]) {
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
        chart.readers.owners.files_read()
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
    // Method: begin two hours within a minute whose seconds the recording let go of.
    let mut chart = FilesChart::new(recording_let_go("ends-let-go"));
    let shown = FIRST + 20..FIRST + 20 + 2 * HOUR_SECONDS;

    chart
        .read(held(&shown), wall_second(NOW), &newest_chosen())
        .unwrap();

    let end = &chart.ends[0];
    assert_eq!(end.span, FIRST..FIRST + 60);
    assert_eq!(end.points.level(), Level::TenSeconds);
    assert_eq!(end.points.count(), 6);
}
