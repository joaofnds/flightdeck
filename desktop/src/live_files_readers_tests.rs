use std::path::Path;
use std::time::Duration;

use recording_files::level::Level;
use recording_files::lines::Line;
use recording_files::read::Points;

use super::super::tests::{
    HOUR_SECONDS, MORNING, newest_chosen, recording_each_minute_sealed, wall_second,
};
use super::super::{FilesChart, Laid};
use super::{LEFT_KEPT, Reader, Readers};
use crate::chart_axes::TimeWindow;

/// The minutes of the recordings here, each in a file of its own.
const MINUTES: u64 = 3;

#[test]
fn a_page_keeps_the_files_of_a_range_it_left_for_half_a_minute() {
    // Goal: a range the user comes back to soon is not decoded again, and one left behind frees
    // its files, so what a page holds follows the range it shows and not those it showed before.
    // Method: read a range at two levels, have the page draw the longer spans alone, begin a read
    // each second until the time, and ask at each which of the two it still holds.
    let path = recording_each_minute_sealed("page-readers-left", MINUTES);
    let mut readers = Readers::new();
    range_read(readers.levels.get(Level::Second), &path);
    range_read(readers.levels.get(Level::Minute), &path);

    let began = wall_second(MORNING);
    let mut kept = Vec::new();
    for second in 0..=LEFT_KEPT.as_secs() {
        let now = began + Duration::from_secs(second);
        readers = readers.lend(now, &[Level::Minute]);
        kept.push(readers.levels.keeps(Level::Second));
    }

    assert_eq!(kept.pop(), Some(false));
    assert_eq!(kept, vec![true; kept.len()]);
    assert_eq!(readers.levels.files_read(), MINUTES);
}

#[test]
fn a_page_that_reads_none_of_its_range_for_an_hour_keeps_its_files() {
    // Goal: the charts of a long range, which read it once in minutes, and those of a window that
    // was hidden find what was decoded for them.
    // Method: read a range, then begin reads an hour apart that read nothing at its level.
    let path = recording_each_minute_sealed("page-readers-resting", MINUTES);
    let mut readers = Readers::new();
    range_read(readers.levels.get(Level::Minute), &path);

    for hour in 0..3 {
        let now = wall_second(MORNING) + Duration::from_hours(hour);
        readers = readers.lend(now, &[Level::Minute, Level::TenSeconds]);
    }

    range_read(readers.levels.get(Level::Minute), &path);
    assert_eq!(readers.levels.files_read(), MINUTES);
}

#[test]
fn a_level_each_read_goes_through_keeps_its_files() {
    // Goal: dragging an old range decodes its seconds once, although its charts draw spans of ten
    // since the seconds of the first of it are gone.
    // Method: begin a read every ten seconds for a minute, each reading the seconds and drawing
    // spans of ten, and ask at each whether it still holds what the one before decoded.
    let path = recording_each_minute_sealed("page-readers-through", MINUTES);
    let mut readers = Readers::new();
    range_read(readers.levels.get(Level::Second), &path);

    let mut kept = Vec::new();
    for tens in 0..6 {
        let now = wall_second(MORNING) + Duration::from_secs(tens * 10);
        readers = readers.lend(now, &[Level::TenSeconds]);
        kept.push(readers.levels.keeps(Level::Second));
        range_read(readers.levels.get(Level::Second), &path);
    }

    assert_eq!(kept, [true; 6]);
}

#[test]
fn a_range_come_back_to_is_kept_as_long_when_it_is_left_again() {
    // Goal: how long a range is kept counts from when it was left last.
    // Method: leave a range twice, just short of the time each, and come back to it in between.
    let path = recording_each_minute_sealed("page-readers-back", MINUTES);
    let mut readers = Readers::new();
    range_read(readers.levels.get(Level::Second), &path);
    let nearly = LEFT_KEPT.checked_sub(Duration::from_secs(1)).unwrap();

    let mut now = wall_second(MORNING);
    for drawn in [Level::Minute, Level::Minute, Level::Second, Level::Minute] {
        readers = readers.lend(now, &[drawn]);
        now += nearly;
    }

    assert!(readers.levels.keeps(Level::Second));
}

#[test]
fn a_clock_set_back_lets_the_files_of_a_range_left_go() {
    // Goal: a clock set back by a day does not keep files for a day more.
    // Method: leave a range, and begin the next read a day earlier.
    let path = recording_each_minute_sealed("page-readers-clock", MINUTES);
    let mut readers = Readers::new();
    range_read(readers.levels.get(Level::Second), &path);
    let left = wall_second(MORNING);
    readers = readers.lend(left, &[Level::Minute]);
    assert!(readers.levels.keeps(Level::Second));

    readers = readers.lend(left - Duration::from_hours(24), &[Level::Minute]);

    assert!(!readers.levels.keeps(Level::Second));
}

#[test]
fn a_window_closed_soon_after_its_range_changed_keeps_the_last_range_alone() {
    // Goal: an app whose window stays closed for days holds no range the user left just before.
    // Method: read a quarter of an hour and then a day, close the window, and ask which of the
    // levels each drew are still held.
    let path = recording_each_minute_sealed("page-readers-closed", MINUTES);
    let mut chart = FilesChart::new(path);
    let end = MORNING + MINUTES * 60;
    let mut drawn = Vec::new();
    for span in [HOUR_SECONDS / 4, 24 * HOUR_SECONDS] {
        let first = end - span;
        let range = Laid::Held(TimeWindow { first, span });
        let read = chart.read(range, wall_second(end), &newest_chosen());
        assert_eq!(read, Ok(true));
        drawn.push(chart.levels_drawn()[0]);
    }

    let closed = chart.closed();

    let kept = drawn
        .iter()
        .map(|level| closed.readers.levels.keeps(*level));
    assert_eq!(kept.collect::<Vec<_>>(), [false, true]);
}

/// Reads the CPU of every minute of the recording at `path` on `reader`.
fn range_read(reader: &mut Reader, path: &Path) {
    let mut points = Points::new(&[Line::CpuBusy]);
    let range = MORNING..MORNING + MINUTES * 60;
    reader.read_seconds(path, range, &mut points).unwrap();
    assert!(points.count() > 0);
}
