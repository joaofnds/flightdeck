use std::path::{Path, PathBuf};

use super::Reader;
use super::retention_tests::retention_saved;
use super::tests::{cpu_second_at, day_link_put, open_file_facts_replaced};
use crate::directory::tests::{Scratch, fifo_make};
use crate::lifecycle::harness::{Mac, Process, files, open_listing, recording_path};
use crate::lifecycle::{Outcome, Recording, no_steps};
use crate::names::{FileName, date_name};
use crate::open_file::{OpenFileReader, OpenFileWriter, OpenHeader, OpenTables};
use crate::second::Second;

/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;
/// 2026-12-02 at 00:00 UTC.
const MIDNIGHT: u64 = 1_796_169_600;
const DAY: u64 = 86_400;
/// A clock a day after every reading the tests record.
const CLOCK: u64 = MIDNIGHT + DAY;
const SECOND_NS: u64 = 1_000_000_000;

#[test]
fn the_newest_second_of_a_recording_still_written_is_that_of_its_newest_open_reading() {
    // Goal: a chart whose range the clock has passed ends at the recording's newest reading, so
    // a reader finds it where the run still writes it, in an open file newer than the minute
    // files (TASK-224.8 observation 4, the range ends at the directory's newest reading).
    // Method: record 150 seconds, seal the ended minutes, and ask for the newest second.
    let scratch = Scratch::new("read-newest-open");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut process, &mut mac, 150);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(
        files(&path)
            .iter()
            .any(|(_, name)| name.ends_with(".minute"))
    );

    let found = Reader::new().newest_second(&path, CLOCK);

    assert_eq!(found, Ok(Some(newest)));
}

#[test]
fn the_newest_second_of_a_stopped_recording_is_that_of_its_newest_sealed_reading() {
    // Goal: once a run stops, its newest reading is in a minute file, which a reader finds in
    // the newest day directory (TASK-224.8 observation 4).
    // Method: record 150 seconds from a minute before midnight, so two day directories hold
    // minutes, close the run's files and seal them all, so `open/` holds none, and ask for the
    // newest second.
    let scratch = Scratch::new("read-newest-sealed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MIDNIGHT - 120);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut process, &mut mac, 150);
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(open_listing(&path).is_empty());
    assert!(path.join(date_name(MIDNIGHT / DAY - 1).as_str()).is_dir());

    let found = Reader::new().newest_second(&path, CLOCK);

    assert_eq!(found, Ok(Some(newest)));
}

#[test]
fn the_newest_second_is_the_newest_reading_of_the_open_and_the_minute_files() {
    // Goal: the open files are not always the newest, since a wall clock set back makes a new
    // run write minutes older than the sealed ones, so a reader takes the newest of both
    // (docs/recording-format.md, Which file a reader takes).
    // Method: record 150 seconds through run 1, seal its ended minutes and stop it as a crash
    // would. Set the wall clock ten minutes back, start run 2, which seals run 1's open minute,
    // record 30 seconds through it and seal nothing, and ask for the newest second.
    let scratch = Scratch::new("read-newest-clock-back");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut first = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut first, &mut mac, 150);
    first.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    drop(first);
    mac.step_wall(-600);
    let mut second = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    record(&mut second, &mut mac, 30);
    assert!(
        open_listing(&path)
            .iter()
            .all(|(_, _, run, _)| *run == [2; 16])
    );

    let found = Reader::new().newest_second(&path, CLOCK);

    assert_eq!(found, Ok(Some(newest)));
}

#[test]
fn the_newest_second_of_a_minute_that_fails_its_checks_is_its_last() {
    // Goal: where the newest minute's file fails its checks, a chart ending at its last second
    // draws it as a gap, as a read draws any such file, rather than end where the clock is and
    // draw nothing (TASK-224 AC #9).
    // Method: record a second, write its open file again with bytes that are not encoded facts
    // in its header, and ask for the newest second.
    let scratch = Scratch::new("read-newest-refused");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut process, &mut mac, 1);
    open_file_facts_replaced(&path, b"Mac17,8");

    let found = Reader::new().newest_second(&path, CLOCK);

    assert_eq!(found, Ok(Some(newest / 60 * 60 + 59)));
}

macro_rules! no_newest_second_cases {
    ($($name:ident, $label:literal, $made:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: before a run's first reading, nothing places the range, so a chart's range
            // ends at the clock, as it does before the recording's directory exists.
            // Method: make the directory the row names in a scratch folder, and ask for its
            // newest second.
            let scratch = Scratch::new(concat!("read-newest-none-", $label));
            let made: fn(&Path) -> PathBuf = $made;
            let path = made(&scratch.0);

            let found = Reader::new().newest_second(&path, CLOCK);

            assert_eq!(found, Ok(None));
        }
    )*};
}

no_newest_second_cases! {
    a_recording_that_holds_no_reading_has_no_newest_second, "empty", |folder| {
        let recording = recording_path(folder);
        drop(Recording::open(&recording).unwrap());
        recording
    };
    a_directory_that_does_not_exist_has_no_newest_second, "absent", |folder| folder.join("absent");
}

#[test]
fn a_recording_whose_period_keeps_no_minute_has_no_newest_second() {
    // Goal: a reader leaves out each minute file the period no longer keeps, so a range does not
    // end at a minute a read of it draws nothing of (docs/recording-format.md, Which file a
    // reader takes).
    // Method: record 150 seconds, close the run's files and seal them all, save a period of a
    // minute and a clock a day past them, and ask for the newest second.
    let scratch = Scratch::new("read-newest-expired");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut process, &mut mac, 150);
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    retention_saved(&path, b"60", newest + DAY);

    let found = Reader::new().newest_second(&path, CLOCK);

    assert_eq!(found, Ok(None));
}

#[test]
fn an_open_file_that_fails_its_checks_leaves_the_newest_second_to_the_others() {
    // Goal: a FIFO in a crafted recording, named like an open file, names no day, so the newest
    // second is that of the files that pass their checks, as a read draws them (TASK-224 AC
    // #9).
    // Method: record a second, make a FIFO named as an open file of a later minute for another
    // run, and ask for the newest second.
    let scratch = Scratch::new("read-newest-fifo");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut process, &mut mac, 1);
    let fifo = FileName::Open {
        minute_of_day: newest / 60 % 1_440 + 1,
        run: [2; 16],
        part: 0,
    };
    fifo_make(&path.join("open").join(fifo.name().as_str()));

    let found = Reader::new().newest_second(&path, CLOCK);

    assert_eq!(found, Ok(Some(newest)));
}

#[test]
fn an_open_file_whose_header_names_another_minute_than_its_name_leaves_the_newest_second_alone() {
    // Goal: an open file's name and header name one minute, so a file whose header names a later
    // minute than its name, as in a crafted recording, is refused as a read refuses it, rather
    // than move the newest second to a minute no file holds (TASK-224 AC #9).
    // Method: record a second, put beside its open file a header alone, named for the same
    // minute and run, whose header names the hour after it, and ask for the newest second.
    let scratch = Scratch::new("read-newest-open-renamed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut process, &mut mac, 1);
    open_header_beside(&path, newest / 60 + 60);

    let found = Reader::new().newest_second(&path, CLOCK);

    assert_eq!(found, Ok(Some(newest)));
}

#[test]
fn a_minute_after_the_clock_leaves_the_newest_second_to_the_readings_before_it() {
    // Goal: a chart never ends after the clock, so a minute a recording names after it, as one
    // from a Mac whose clock ran ahead or a crafted open file, leaves the newest second to the
    // readings before the clock, rather than end every range at a minute that holds none of them
    // (TASK-224.8 documentation review finding 2).
    // Method: record a second, put beside its open file a header alone named for the same minute
    // of the next day, and ask for the newest second before a clock an hour after the reading.
    let scratch = Scratch::new("read-newest-after-clock");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut process, &mut mac, 1);
    open_header_beside(&path, newest / 60 + DAY / 60);

    let found = Reader::new().newest_second(&path, newest + 3_600);

    assert_eq!(found, Ok(Some(newest)));
}

#[test]
fn the_newest_second_before_a_clock_set_back_is_the_reading_before_it() {
    // Goal: a chart never ends after the clock, so where the clock was set back since a stopped
    // recording took its readings, the newest second is the newest reading before the clock,
    // within its own minute too (TASK-224.8 documentation review finding 2).
    // Method: record 150 seconds, a reading each second from the minute after `MORNING`, close
    // the run's files and seal them all, and ask for the newest second before a clock ten
    // seconds into the third minute.
    let scratch = Scratch::new("read-newest-clock-set-back");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 150);
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let clock = MORNING + 2 * 60 + 10;

    let found = Reader::new().newest_second(&path, clock);

    assert_eq!(found, Ok(Some(clock - 1)));
}

#[test]
fn a_newer_day_that_holds_no_minute_leaves_the_newest_second_to_the_days_before_it() {
    // Goal: the newest minute is in the newest day directory that holds one, which need not be
    // the newest day directory, as one retention emptied or a crafted recording holds
    // (TASK-224.8 testing review finding 8).
    // Method: record 150 seconds, close the run's files and seal them all, make an empty
    // directory for the next day, and ask for the newest second.
    let scratch = Scratch::new("read-newest-day-empty");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut process, &mut mac, 150);
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    std::fs::create_dir(path.join(date_name(newest / DAY + 1).as_str())).unwrap();

    let found = Reader::new().newest_second(&path, CLOCK);

    assert_eq!(found, Ok(Some(newest)));
}

#[test]
fn a_link_named_like_a_newer_day_leaves_the_newest_second_to_the_others() {
    // Goal: a symbolic link in a crafted recording, named like a day directory, is refused as a
    // read refuses it, so the newest second is that of the days that pass their checks
    // (TASK-224 AC #9).
    // Method: record 150 seconds, close the run's files and seal them all, put a link under the
    // next day's name, and ask for the newest second.
    let scratch = Scratch::new("read-newest-day-link");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let newest = record(&mut process, &mut mac, 150);
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    day_link_put(&scratch.0, &path.join(date_name(newest / DAY + 1).as_str()));

    let found = Reader::new().newest_second(&path, CLOCK);

    assert_eq!(found, Ok(Some(newest)));
}

/// Puts beside the one open file of the recording at `path` a file of a header alone, named as
/// the next part of the same minute and run, whose header names that part and `wall_minute`.
fn open_header_beside(path: &Path, wall_minute: u64) {
    let listed = open_listing(path);
    let [(name, minute_of_day, run, part)] = listed.as_slice() else {
        unreachable!("the recording holds one open file");
    };
    let bytes = std::fs::read(path.join("open").join(name)).unwrap();
    let mut tables = OpenTables::new();
    let read = OpenFileReader::new().read_header(bytes.as_slice(), &mut tables);
    assert_eq!(read, Ok(true));
    let header = OpenHeader {
        run: tables.run,
        part: part + 1,
        wall_minute,
        boot: tables.boot,
        retention_offset_ns: tables.retention_offset_ns,
        facts: &tables.facts,
    };
    let mut written = Vec::new();
    OpenFileWriter::new().begin(&header, &mut written).unwrap();

    let beside = FileName::Open {
        minute_of_day: *minute_of_day,
        run: *run,
        part: part + 1,
    };
    std::fs::write(path.join("open").join(beside.name().as_str()), written).unwrap();
}

/// Appends `ticks` seconds of `cpu_second_at` to `process`, a second apart, and returns the
/// wall second of the last.
fn record(process: &mut Process, mac: &mut Mac, ticks: u64) -> u64 {
    let mut second = Second::new();
    for tick in 0..ticks {
        cpu_second_at(&mut second, mac, tick);
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    second.tick.wall_ns / SECOND_NS
}
