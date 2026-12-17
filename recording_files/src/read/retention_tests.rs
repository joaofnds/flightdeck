use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::gaps_tests::{RANGE, minute_file_of, recorded, values_per_minute};
use super::{Points, Reader, kept_seconds};
use crate::ReadError;
use crate::directory::Directory;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lines::Line;
use crate::names::{FileName, name_parse};
use crate::retention::{Clock, ClockReading, RetentionPeriod};

const MINUTE: u64 = 60;
const SECOND_NS: u64 = 1_000_000_000;

#[test]
fn a_retention_cut_while_zoomed_in_cannot_restore_expired_seconds() {
    // Let retention cut the hidden middle minute. Only the last minute
    // can still be reused, even before the older files leave the disk.
    let scratch = Scratch::new("recent-cut");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_recent(&path, RANGE, &mut points).unwrap();
    retention_saved(&path, b"60", middle_stamp(&path) + MINUTE);

    reader
        .read_recent(&path, RANGE.end - MINUTE..RANGE.end, &mut points)
        .unwrap();
    assert_eq!(reader.sealed.len(), 1);
    reader.read_recent(&path, RANGE, &mut points).unwrap();

    assert_eq!(values_per_minute(&points, Line::CpuBusy), [0, 1, 60]);
}

#[test]
fn a_shorter_period_releases_saved_minutes_and_rechecks_the_cut_minute() {
    // Shorten the period while viewing other lines. Only the last whole minute
    // can still be reused, and the cut minute must show just its final second.
    let scratch = Scratch::new("saved-cut");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_seconds(&path, RANGE, &mut points).unwrap();
    reader.save_sealed_minutes();
    retention_saved(&path, b"60", middle_stamp(&path) + MINUTE);

    reader
        .read_seconds(&path, RANGE, &mut Points::new(&[Line::NetworkReceived]))
        .unwrap();
    assert_eq!(reader.saved.len(), 1);
    reader.restore_sealed_minutes();
    reader.read_seconds(&path, RANGE, &mut points).unwrap();

    assert_eq!(values_per_minute(&points, Line::CpuBusy), [0, 1, 60]);
}

#[test]
fn a_minute_file_whose_stamp_the_period_no_longer_keeps_draws_nothing() {
    // Goal: a reader takes the recording's own period and its clock as saved, so a shorter
    // period shows at once, before retention deletes what it no longer keeps (TASK-224 AC #10;
    // docs/recording-format.md, Retention). Method: record and seal three minutes, save a
    // period of a minute and a clock a minute past the stamp of the middle minute's file, and
    // read the three minutes.
    let scratch = Scratch::new("read-retention");
    let path = recorded(&scratch.0);
    retention_saved(&path, b"60", middle_stamp(&path) + MINUTE);
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, RANGE, Level::Second, &mut points)
        .unwrap();

    assert_eq!(
        (points.gaps(), values_per_minute(&points, Line::CpuBusy)),
        ([].as_slice(), [0, 1, 60])
    );
}

#[test]
fn a_warm_read_drops_expired_ticks_of_the_sealed_and_open_minutes() {
    // Goal: shortening the period takes effect before another seal, even on a warm read.
    // Method: read 190 seconds, cut into the last sealed minute, then into the open one.
    let scratch = Scratch::new("warm-cut");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::MemoryWired]);
    let range = RANGE.start..RANGE.end + 10;
    reader
        .read_seconds(&path, range.clone(), &mut points)
        .unwrap();
    assert_eq!(points.count(), 190);

    for retained in [45, 5] {
        let first = range.end - retained;
        retention_saved(&path, b"60", first + MINUTE);
        reader
            .read_seconds(&path, range.clone(), &mut points)
            .unwrap();

        assert_eq!(points.wall_second(0), first);
        assert_eq!(points.count(), usize::try_from(retained).unwrap());
    }
}

#[test]
fn expired_open_ticks_cannot_choose_the_live_range() {
    // Goal: expiry of the last open part leaves no point for a hold.
    // Method: move the saved clock just past every reading and ask for the newest.
    let scratch = Scratch::new("open-range");
    let path = recorded(&scratch.0);
    retention_saved(&path, b"60", RANGE.end + 10 + MINUTE);

    let newest = Reader::new()
        .newest_second(&path, RANGE.end + MINUTE)
        .unwrap();

    assert_eq!(newest, None);
}

#[test]
fn every_file_draws_where_the_period_does_not_read() {
    // Goal: a period that does not read says nothing of how long the user meant, so the reader
    // keeps every file, as the process then deletes none (docs/recording-format.md, Retention).
    // Method: record and seal three minutes, save a period that is not a number and the clock
    // of the test above, and read the three minutes.
    let scratch = Scratch::new("read-retention-period-damaged");
    let path = recorded(&scratch.0);
    retention_saved(&path, b"a minute", middle_stamp(&path) + MINUTE);
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, RANGE, Level::Second, &mut points)
        .unwrap();

    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 60, 60]);
}

#[test]
fn every_file_draws_where_the_clock_is_lost() {
    // Goal: a reader cannot advance a lost clock without the Mac's clocks, so it keeps every file
    // until the process saves a clock at its next seal (docs/recording-format.md, Retention).
    // Method: record and seal three minutes, save a period of a minute, delete the clock, and
    // read the three minutes.
    let scratch = Scratch::new("read-retention-clock-lost");
    let path = recorded(&scratch.0);
    retention_saved(&path, b"60", middle_stamp(&path) + MINUTE);
    std::fs::remove_file(path.join("clock")).unwrap();
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, RANGE, Level::Second, &mut points)
        .unwrap();

    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 60, 60]);
}

#[test]
fn every_file_draws_where_the_clock_is_a_directory() {
    // Goal: a crafted recording whose clock is a directory reads as a lost clock, as damaged
    // bytes do, rather than fail every chart's read (docs/recording-format.md, Every read checks
    // its bytes and bounds). Method: record and seal three minutes, save a period of a minute,
    // put a directory where the clock was, and read the three minutes.
    let scratch = Scratch::new("read-retention-clock-directory");
    let path = recorded(&scratch.0);
    retention_saved(&path, b"60", middle_stamp(&path) + MINUTE);
    std::fs::remove_file(path.join("clock")).unwrap();
    std::fs::create_dir(path.join("clock")).unwrap();
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, RANGE, Level::Second, &mut points)
        .unwrap();

    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 60, 60]);
}

#[test]
fn every_file_draws_where_the_clock_is_a_link() {
    // Goal: a crafted recording whose clock is a symbolic link reads as a lost clock, as a
    // directory there does, rather than fail every chart's read (docs/recording-format.md,
    // Retention). Method: record and seal three minutes, save a period of a minute, put a link
    // to the saved clock where the clock was, and read the three minutes.
    let scratch = Scratch::new("read-retention-clock-link");
    let path = recorded(&scratch.0);
    retention_saved(&path, b"60", middle_stamp(&path) + MINUTE);
    std::fs::rename(path.join("clock"), scratch.0.join("clock")).unwrap();
    std::os::unix::fs::symlink(scratch.0.join("clock"), path.join("clock")).unwrap();
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, RANGE, Level::Second, &mut points)
        .unwrap();

    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 60, 60]);
}

macro_rules! retention_unopened_cases {
    ($($name:ident: $file:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a period or a clock that fails to open keeps every file, as the process
                // then deletes none or takes a lost clock, rather than fail every chart's read
                // (docs/recording-format.md, Retention). Method: record and seal three minutes,
                // save a period of a minute and the clock of the first test, make the file
                // unreadable to its owner, and read the three minutes.
                let scratch = Scratch::new("read-retention-unopened");
                let path = recorded(&scratch.0);
                retention_saved(&path, b"60", middle_stamp(&path) + MINUTE);
                let file = path.join($file);
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
                let mut points = Points::new(&[Line::CpuBusy]);

                let read = Reader::new().read_at(&path, RANGE, Level::Second, &mut points);

                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
                assert_eq!(
                    (read, values_per_minute(&points, Line::CpuBusy)),
                    (Ok(()), [59, 60, 60])
                );
            }
        )*
    };
}

retention_unopened_cases! {
    every_file_draws_where_the_period_does_not_open: "period";
    every_file_draws_where_the_clock_does_not_open: "clock";
}

#[test]
fn a_recording_keeps_the_seconds_of_its_period_and_every_second_where_it_does_not_read() {
    // Goal: the seconds a chart may reach back are those a reader keeps, so a period that does
    // not read reaches as far back as a recording may keep, where the reader keeps every file,
    // and a recording with no directory yet keeps none, while one whose directory does not open
    // for another reason says why (docs/recording-format.md, Retention).
    // Method: ask what a missing recording keeps, a recording that is a file, then one with no
    // period, one of a week and one whose period is not a number.
    let scratch = Scratch::new("read-retention-kept-seconds");
    let path = scratch.0.join("recording");
    let missing = kept_seconds(&path);
    std::fs::write(scratch.0.join("file"), b"").unwrap();
    let file = kept_seconds(&scratch.0.join("file"));
    std::fs::create_dir(&path).unwrap();
    let unsaved = kept_seconds(&path);
    std::fs::write(path.join("period"), b"604800").unwrap();
    let week = kept_seconds(&path);
    std::fs::write(path.join("period"), b"a week").unwrap();
    let damaged = kept_seconds(&path);

    assert_eq!(
        [missing, file, unsaved, week, damaged],
        [
            Ok(None),
            Err(ReadError::Unreadable(io::ErrorKind::NotADirectory)),
            Ok(Some(RetentionPeriod::DEFAULT.seconds())),
            Ok(Some(604_800)),
            Ok(Some(RetentionPeriod::SECONDS_MAX)),
        ]
    );
}

/// Saves `period` as the period of the recording at `path`, and a clock at `clock_seconds`.
pub(super) fn retention_saved(path: &Path, period: &[u8], clock_seconds: u64) {
    std::fs::write(path.join("period"), period).unwrap();
    // A reset continuous clock belongs to another boot. It advances the cutoff
    // without changing where the original boot's open ticks stand.
    let now = ClockReading {
        boot: 2,
        continuous_ns: 0,
        wall_ns: clock_seconds * SECOND_NS,
    };
    Clock::started_at(&now)
        .write(&Directory::open(path).unwrap())
        .unwrap();
}

/// The stamp of the minute file of 10:01 in the recording at `path`.
fn middle_stamp(path: &Path) -> u64 {
    let file = minute_file_of(path, RANGE.start / MINUTE + 1);
    let directory = file
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    match name_parse(directory, file.file_name().unwrap().to_str().unwrap()).unwrap() {
        FileName::Minute { stamp, .. } => stamp,
        _ => unreachable!("the file named is a minute file"),
    }
}
