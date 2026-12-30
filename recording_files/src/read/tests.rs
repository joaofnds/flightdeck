use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::{FileFacts, Gap, NamedLevel, OpenFilesDecoded, Points, Reader, recording_check};
use crate::ReadError;
use crate::bounds::FACTS_BYTES_MAX;
use crate::directory::Directory;
use crate::directory::tests::{Scratch, fifo_make};
use crate::facts::{Facts, Level as PerformanceLevel, facts_encode};
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, files, recording_path, second_at};
use crate::lifecycle::{Crash, Outcome, Recording, Step, no_steps};
use crate::lines::{CpuLevel, Line, SecondReadings, line_value};
use crate::machine::{CORE_STATE_STRIDE, DisksScan, code};
use crate::names::{FileName, date_name};
use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader, OpenTables};
use crate::second::{Label, MachineValue, Second, Series};

#[test]
fn a_measured_zero_and_a_missing_reading_remain_distinct_in_a_subtotal() {
    // Goal: a subtotal keeps the contribution and the reason it is incomplete.
    // Method: add one missing reading to a measured zero, then try a count that cannot fit.
    let mut total = super::Evidence {
        measured: 1,
        ..Default::default()
    };
    let missing = super::Evidence {
        missing: 1,
        ..Default::default()
    };

    assert!(!total.incomplete());
    total.merge(&missing).unwrap();

    assert!(total.incomplete());
    assert_eq!(total.measured, 1);
    assert_eq!(total.missing, 1);
    let excess = super::Evidence {
        measured: 1,
        missing: u64::MAX,
        ..Default::default()
    };
    let before = total;
    assert_eq!(total.merge(&excess), Err(crate::Refusal));
    assert_eq!(total, before);
}

/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;

#[test]
fn the_newest_sixteen_minutes_read_each_second_each_run_held_and_break_at_a_restart() {
    // Goal: a chart of the newest sixteen minutes draws every second each run held, from its
    // minute files and its open files, and breaks its line at a restart (doc-154, First test).
    // Method: record 150 seconds through the appender, seal the ended minutes, drop the process
    // as a crash would, start a second run five seconds later and record 30 seconds across a
    // minute's end, then read the newest sixteen minutes' CPU busy share and compare it with the
    // share of each second written.
    let scratch = Scratch::new("read-restart");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut first = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut first, &mut mac, 0..150, &mut written);
    first.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    drop(first);
    mac.wait(5);
    let mut second = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    record(&mut second, &mut mac, 0..30, &mut written);
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    assert!(
        files(&path)
            .iter()
            .any(|(_, name)| name.ends_with(".minute"))
    );
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn an_open_file_s_second_that_holds_a_series_twice_draws_the_first() {
    // Goal: a second of an open file that holds a series twice draws its first value, as the
    // minute file sealed from it keeps it, so a line does not change as its minute seals.
    // Method: record two seconds and a third that also holds CPU 0's user ticks again, a
    // million ticks higher, after its other readings, and read the CPU busy share of all three.
    let scratch = Scratch::new("read-twice");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..2, &mut written);
    let mut second = Second::new();
    cpu_second_at(&mut second, &mac, 2);
    let machine = machine_sorted(&second);
    let readings = SecondReadings::new(&second.tick, &machine, None, &[]);
    written.push((second.tick.wall_ns, line_value(Line::CpuBusy, &readings)));
    let user = Series {
        reading: code("cpu_user_ticks"),
        instance: 0,
    };
    let first = *second
        .machine
        .iter()
        .find(|one| one.series == user)
        .unwrap();
    second.machine.push(MachineValue {
        value: first.value + 1_000_000,
        ..first
    });
    assert_eq!(process.append(&second), Outcome::Written);
    let newest = second.tick.wall_ns / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn a_minute_file_and_the_open_file_it_replaces_give_each_second_once() {
    // Goal: a seal that renamed its minute file in but stopped before it deleted the open file
    // leaves both listed, and the chart still draws each second once (docs/recording-format.md,
    // Which file a reader takes).
    // Method: record 90 seconds, crash the pass right after it renames the first minute's file
    // in, and read the range.
    let scratch = Scratch::new("read-both");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..90, &mut written);
    let mut crashing = |step: Step| {
        if step == Step::MinuteRenamed {
            Err(Crash)
        } else {
            Ok(())
        }
    };
    let crashed = process.sealer.pass(&mac.reading(), &mut crashing);
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(crashed, Err(Crash));
    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn an_open_file_the_appender_has_made_but_not_begun_holds_no_second() {
    // Goal: a read that lands between the appender making a minute's open file and writing its
    // header, which the watch on the files wakes the chart for, draws what the other files hold
    // rather than fail, as a seal takes such a file to hold nothing.
    // Method: record 90 seconds, make an empty open file of the newest minute for another run,
    // and read the range.
    let scratch = Scratch::new("read-unbegun");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..90, &mut written);
    let unbegun = FileName::Open {
        minute_of_day: (MORNING / 60 + 1) % 1_440,
        run: [2; 16],
        part: 0,
    };
    std::fs::File::create(path.join("open").join(unbegun.name().as_str())).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    let read = Reader::new().read_at(&path, newest - 960..newest, Level::Second, &mut points);

    assert_eq!(read, Ok(()));
    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn an_open_file_a_seal_deleted_after_the_listing_holds_no_second() {
    // Goal: an open file a seal deletes between the read's listing of `open/` and its opening
    // of the file is skipped rather than failing the read, since the seal renamed its minute
    // file in first and the read lists the days after it (docs/recording-format.md, Which file
    // a reader takes).
    // Method: a read cannot be stopped between its listing and its opening, so open a file
    // `open/` does not hold, as the read would after the seal.
    let scratch = Scratch::new("read-gone");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(MORNING);
    let _process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let open = Directory::open(&path.join("open")).unwrap();
    let gone = FileName::Open {
        minute_of_day: MORNING / 60 % 1_440,
        run: [1; 16],
        part: 0,
    };
    let points = Points::new(&[Line::CpuBusy]);

    let mut left = super::open_cache::POINT_BYTES_MAX;
    let mut held = super::open_cache::open_decoder(&mut Vec::new(), gone);
    let read = Reader::new().read_opens_file(&open, (&points, false), &mut held, &mut left, None);

    assert!(matches!(read, Ok(None)), "{:?}", read.err());
}

#[test]
fn a_fifo_named_like_an_open_file_reads_as_a_gap_of_its_minute() {
    // Goal: a FIFO in a crafted recording, named like an open file, is refused and drawn as a
    // gap rather than read as a file that holds nothing (docs/recording-format.md, Every read
    // checks its bytes and bounds).
    // Method: record a second, make a FIFO named as an open file of its minute for another run,
    // and read the range.
    let scratch = Scratch::new("read-fifo");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..1, &mut written);
    let fifo = FileName::Open {
        minute_of_day: MORNING / 60 % 1_440,
        run: [2; 16],
        part: 0,
    };
    fifo_make(&path.join("open").join(fifo.name().as_str()));
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    let read = Reader::new().read_at(&path, newest - 960..newest, Level::Second, &mut points);

    assert_eq!(
        (read, points.count(), points.gaps()),
        (Ok(()), 1, cpu_gap(MORNING..MORNING + 60).as_slice())
    );
}

#[test]
fn a_directory_named_like_a_minute_file_reads_as_a_gap_of_its_minute() {
    // Goal: a directory in a crafted recording, named like a minute file, is refused as bytes
    // that fail their checks and drawn as a gap, rather than reported as a file the reader could
    // not read (docs/recording-format.md, Every read checks its bytes and bounds).
    // Method: record a second, make a directory named as a minute file of its minute for another
    // run, and read the range.
    let scratch = Scratch::new("read-directory");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..1, &mut written);
    let minute = FileName::Minute {
        wall_minute: MORNING / 60,
        run: [2; 16],
        part: 0,
        stamp: MORNING,
    };
    let day = path.join(date_name(MORNING / 86_400).as_str());
    std::fs::create_dir_all(day.join(minute.name().as_str())).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    let read = Reader::new().read_at(&path, newest - 960..newest, Level::Second, &mut points);

    assert_eq!(
        (read, points.count(), points.gaps()),
        (Ok(()), 1, cpu_gap(MORNING..MORNING + 60).as_slice())
    );
}

#[test]
fn a_link_named_like_a_minute_file_reads_as_a_gap_of_its_minute() {
    // Goal: a symbolic link in a crafted recording, named like a minute file, is refused as
    // bytes that fail their checks and drawn as a gap, as a directory there is, rather than fail
    // every chart's read (docs/recording-format.md, Every read checks its bytes and bounds).
    // Method: record a second, make a link named as a minute file of its minute for another run,
    // to a file outside the recording, and read the range.
    let scratch = Scratch::new("read-link");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..1, &mut written);
    let minute = FileName::Minute {
        wall_minute: MORNING / 60,
        run: [2; 16],
        part: 0,
        stamp: MORNING,
    };
    let day = path.join(date_name(MORNING / 86_400).as_str());
    let elsewhere = scratch.0.join("elsewhere");
    std::fs::write(&elsewhere, b"bytes").unwrap();
    std::fs::create_dir_all(&day).unwrap();
    std::os::unix::fs::symlink(&elsewhere, day.join(minute.name().as_str())).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    let read = Reader::new().read_at(&path, newest - 960..newest, Level::Second, &mut points);

    assert_eq!(
        (read, points.count(), points.gaps()),
        (Ok(()), 1, cpu_gap(MORNING..MORNING + 60).as_slice())
    );
}

macro_rules! day_not_a_directory_cases {
    ($($name:ident: $level:expr, $put:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a link or a file in a crafted recording, named like a day directory, is
                // refused as a directory whose files fail their checks and drawn as a gap of the
                // day's seconds in the range, rather than fail every chart's read
                // (docs/recording-format.md, Every read checks its bytes and bounds).
                // Method: record a second, put a link or a file under its day's name, and read
                // the range at the level.
                let scratch = Scratch::new("read-day-not-a-directory");
                let path = recording_path(&scratch.0);
                let mut mac = Mac::booted_at(MORNING);
                let mut written = Vec::new();
                let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
                record(&mut process, &mut mac, 0..1, &mut written);
                let put: fn(&Path, &Path) = $put;
                put(&scratch.0, &path.join(date_name(MORNING / 86_400).as_str()));
                // A range that ends on a span's end gives the same gap at either level.
                let end = (written.last().unwrap().0 / SECOND_NS + 1).next_multiple_of(10);
                let mut points = Points::new(&[Line::CpuBusy]);

                let read = Reader::new().read_at(&path, end - 960..end, $level, &mut points);

                assert_eq!(
                    (read, points.gaps()),
                    (Ok(()), cpu_gap(end - 960..end).as_slice())
                );
            }
        )*
    };
}

day_not_a_directory_cases! {
    a_link_named_like_a_day_reads_as_a_gap_of_its_seconds: Level::Second, day_link_put;
    a_file_named_like_a_day_reads_as_a_gap_of_its_seconds: Level::Second, day_file_put;
    a_link_named_like_a_day_reads_as_a_gap_of_its_spans: Level::TenSeconds, day_link_put;
    a_file_named_like_a_day_reads_as_a_gap_of_its_spans: Level::TenSeconds, day_file_put;
}

/// Puts at `day` a link to a directory of `scratch` outside the recording.
pub(super) fn day_link_put(scratch: &Path, day: &Path) {
    let elsewhere = scratch.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, day).unwrap();
}

/// Puts a regular file at `day`.
fn day_file_put(_scratch: &Path, day: &Path) {
    std::fs::write(day, b"bytes").unwrap();
}

#[test]
fn a_file_whose_facts_fail_their_checks_reads_as_a_gap_of_its_seconds_in_the_range() {
    // Goal: a file whose facts fail their checks is refused and drawn as a gap, as any bytes that
    // fail their checks are, rather than drawn as a chip of no named levels.
    // Method: record a second, write its open file again with bytes that are not encoded facts
    // in its header, which no appender writes, and read the range.
    let scratch = Scratch::new("read-facts-refused");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..1, &mut written);
    open_file_facts_replaced(&path, b"Mac17,8");
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    let read = Reader::new().read_at(&path, newest - 960..newest, Level::Second, &mut points);

    assert_eq!(
        (read, points.count(), points.gaps()),
        (Ok(()), 0, cpu_gap(MORNING + 60..newest).as_slice())
    );
}

#[test]
fn an_open_file_whose_facts_fail_their_checks_reads_as_a_gap_at_a_level_of_summaries() {
    // Goal: at a level of summaries too, an open file whose bytes fail their checks is drawn as a
    // gap of its seconds in the range, not a failed read (TASK-224 AC #9). Method: record a
    // second, write its open file again with bytes that are not encoded facts in its header, and
    // read the range at the ten-second level, whose spans end at 10:01:10.
    let scratch = Scratch::new("read-facts-refused-summaries");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..1, &mut written);
    open_file_facts_replaced(&path, b"Mac17,8");
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    let read = Reader::new().read_at(&path, newest - 960..newest, Level::TenSeconds, &mut points);

    assert_eq!(
        (read, points.count(), points.gaps()),
        (Ok(()), 0, cpu_gap(MORNING + 60..MORNING + 70).as_slice())
    );
}

/// Writes the one open file of the recording at `path` again with the facts `facts` in its
/// header and its records after the header as they were.
pub(super) fn open_file_facts_replaced(path: &Path, facts: &[u8]) {
    let mut entries = std::fs::read_dir(path.join("open")).unwrap();
    let file = entries.next().unwrap().unwrap().path();
    assert!(entries.next().is_none());
    let bytes = std::fs::read(&file).unwrap();
    let mut decoded = DecodedFile::new();
    let recovered = OpenFileReader::new().read(bytes.as_slice(), &mut decoded);
    assert!(recovered.header);
    let header = open_header(&decoded.tables);
    let mut header_written = Vec::new();
    OpenFileWriter::new()
        .begin(&header, &mut header_written)
        .unwrap();
    assert!(bytes.starts_with(&header_written));
    let mut replaced = Vec::new();
    OpenFileWriter::new()
        .begin(&OpenHeader { facts, ..header }, &mut replaced)
        .unwrap();
    replaced.extend_from_slice(&bytes[header_written.len()..]);
    std::fs::write(&file, replaced).unwrap();
}

/// The header of the open file whose tables are `tables`.
pub(super) fn open_header(tables: &OpenTables) -> OpenHeader<'_> {
    OpenHeader {
        run: tables.run,
        part: tables.part,
        wall_minute: tables.wall_minute,
        boot: tables.boot,
        retention_offset_ns: tables.retention_offset_ns,
        facts: &tables.facts,
    }
}

#[test]
fn a_file_whose_level_names_are_not_text_reads_as_a_gap_of_its_seconds_in_the_range() {
    // Goal: a level name that is not UTF-8, which macOS never gives, is refused and drawn as a
    // gap rather than drawn with the bytes it could not read replaced.
    // Method: record a second through a process whose files' facts name a level with bytes that
    // are not UTF-8, and read the range.
    let scratch = Scratch::new("read-level-name");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let facts = Facts {
        levels: Some([
            PerformanceLevel {
                name: b"Super\xff",
                logical_cpus: 1,
            },
            PerformanceLevel {
                name: b"Performance",
                logical_cpus: 2,
            },
        ]),
        ..Facts::default()
    };
    let mut encoded = [0; FACTS_BYTES_MAX];
    let length = facts_encode(&facts, &mut encoded).unwrap();
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &encoded[..length], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..1, &mut written);
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    let read = Reader::new().read_at(&path, newest - 960..newest, Level::Second, &mut points);

    assert_eq!(
        (read, points.count(), points.gaps()),
        (Ok(()), 0, cpu_gap(MORNING + 60..newest).as_slice())
    );
}

macro_rules! text_fact_not_text_cases {
    ($($name:ident, $fact:ident;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a text fact that is not UTF-8, which the collector never writes, is refused
            // and drawn as a gap rather than shown with the bytes it could not read replaced.
            // Method: record a second through a process whose files' facts hold the fact as
            // bytes that are not UTF-8, and read the range.
            let scratch = Scratch::new(concat!("read-fact-", stringify!($fact)));
            let path = recording_path(&scratch.0);
            let mut mac = Mac::booted_at(MORNING);
            let mut written = Vec::new();
            let facts = Facts {
                $fact: Some(b"Mac\xff"),
                ..Facts::default()
            };
            let mut encoded = [0; FACTS_BYTES_MAX];
            let length = facts_encode(&facts, &mut encoded).unwrap();
            let mut process =
                Process::start_with_facts(&path, &mac, [1; 16], &encoded[..length], &mut no_steps)
                    .unwrap();
            record(&mut process, &mut mac, 0..1, &mut written);
            let newest = written.last().unwrap().0 / SECOND_NS + 1;
            let mut points = Points::new(&[Line::CpuBusy]);

            let read =
                Reader::new().read_at(&path, newest - 960..newest, Level::Second, &mut points);

            assert_eq!(
                (read, points.count(), points.gaps()),
                (Ok(()), 0, cpu_gap(MORNING + 60..newest).as_slice())
            );
        }
    )*};
}

text_fact_not_text_cases! {
    a_file_whose_model_is_not_text_reads_as_a_gap_of_its_seconds_in_the_range, model;
    a_file_whose_chip_is_not_text_reads_as_a_gap_of_its_seconds_in_the_range, chip;
    a_file_whose_architecture_is_not_text_reads_as_a_gap_of_its_seconds_in_the_range, architecture;
}

#[test]
fn points_without_a_reading_take_the_facts_of_others() {
    // Goal: a page of an hour nobody recorded still names the Mac, by what another hour tells.
    // Method: read a second of a Mac whose file has facts and one from before the recording, and
    // take the facts of each for the other.
    let scratch = Scratch::new("facts-from");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let facts = levels_facts(b"Super", b"Performance");
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..1, &mut written);
    let newest = written.last().unwrap().0 / SECOND_NS;
    let read = |second| {
        let mut points = Points::new(&[Line::CpuBusy]);
        let seconds = second..second + 1;
        let mut reader = Reader::new();
        reader.read_seconds(&path, seconds, &mut points).unwrap();
        points
    };
    let (mut recorded, mut empty) = (read(newest), read(newest - 600));

    recorded.facts_from(&empty);
    empty.facts_from(&recorded);

    assert_eq!(empty.count(), 0);
    assert_eq!(recorded.levels().unwrap()[0].name, "Super");
    assert_eq!(empty.facts(), recorded.facts());
}

#[test]
fn a_read_gives_the_facts_of_the_mac_that_recorded_its_newest_point() {
    // Goal: a read gives each fact of the Mac that recorded the file of its newest point, so the
    // Computer page shows the Mac the readings came from.
    // Method: record a second through a process whose files' facts name an M5 Pro, read the
    // range, and compare the facts the points give with those recorded.
    let scratch = Scratch::new("read-facts");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let level = |name: &'static [u8], logical_cpus| PerformanceLevel { name, logical_cpus };
    let facts = Facts {
        model: Some(b"Mac17,8"),
        chip: Some(b"Apple M5 Pro"),
        architecture: Some(b"arm64"),
        cpu_cores: Some(18),
        gpu_cores: Some(20),
        memory_bytes: Some(1 << 36),
        levels: Some([level(b"Super", 6), level(b"Performance", 12)]),
        boot_wall_ns: Some(MORNING * SECOND_NS),
    };
    let mut encoded = [0; FACTS_BYTES_MAX];
    let length = facts_encode(&facts, &mut encoded).unwrap();
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &encoded[..length], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..1, &mut written);
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    let named = |name: &str, logical_cpus| NamedLevel {
        name: name.to_owned(),
        logical_cpus,
    };
    let recorded = FileFacts {
        model: Some("Mac17,8".to_owned()),
        chip: Some("Apple M5 Pro".to_owned()),
        architecture: Some("arm64".to_owned()),
        cpu_cores: Some(18),
        gpu_cores: Some(20),
        memory_bytes: Some(1 << 36),
        levels: Some([named("Super", 6), named("Performance", 12)]),
        boot_wall_ns: Some(MORNING * SECOND_NS),
    };
    assert_eq!(points.facts(), Some(&recorded));
}

macro_rules! recording_check_cases {
    ($($name:ident, $label:literal, $made:expr, $expected:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a reader takes a directory for a recording only where it holds `open/`, which
            // opening a recording makes before it writes any file, so a folder of other files and
            // a recording's own `open/` are refused, and a recording that holds no reading yet is
            // taken (TASK-224.8 observation 4).
            // Method: make the directory the row names in a scratch folder, and check it.
            let scratch = Scratch::new(concat!("read-recording-check-", $label));
            let made: fn(&Path) -> PathBuf = $made;
            let path = made(&scratch.0);

            let checked = recording_check(&path);

            assert_eq!(checked, $expected);
        }
    )*};
}

recording_check_cases! {
    an_opened_recording_is_a_recording, "opened", |folder| {
        let recording = recording_path(folder);
        drop(Recording::open(&recording).unwrap());
        recording
    }, Ok(());
    a_folder_holding_only_open_files_is_a_recording, "open-only", |folder| {
        std::fs::create_dir(folder.join("open")).unwrap();
        folder.to_path_buf()
    }, Ok(());
    a_folder_holding_only_a_lock_is_no_recording, "lock-only", |folder| {
        std::fs::write(folder.join("lock"), b"").unwrap();
        folder.to_path_buf()
    }, Err(ReadError::Unreadable(io::ErrorKind::NotFound));
    a_folder_of_other_files_is_no_recording, "other-files", |folder| {
        std::fs::write(folder.join("notes.txt"), b"notes").unwrap();
        folder.to_path_buf()
    }, Err(ReadError::Unreadable(io::ErrorKind::NotFound));
    a_recording_s_own_open_directory_is_no_recording, "open-directory", |folder| {
        let recording = recording_path(folder);
        drop(Recording::open(&recording).unwrap());
        recording.join("open")
    }, Err(ReadError::Unreadable(io::ErrorKind::NotFound));
    a_file_is_no_recording, "file", |folder| {
        std::fs::write(folder.join("notes.txt"), b"notes").unwrap();
        folder.join("notes.txt")
    }, Err(ReadError::Unreadable(io::ErrorKind::NotADirectory));
}

#[test]
fn a_sealed_minute_whose_level_names_are_not_text_reads_as_a_gap_at_a_level_of_summaries() {
    // Goal: at a level of summaries too, a minute file whose facts name a level with bytes that
    // are not UTF-8 is refused and drawn as a gap, so a chart never names a level no Mac gave.
    // Method: record 90 seconds through a process whose files' facts name a level with bytes that
    // are not UTF-8, seal the first minute, and read that minute at the minute level.
    let scratch = Scratch::new("read-level-name-sealed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let facts = levels_facts(b"Super\xff", b"Performance");
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..90, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let minute = MORNING + 60..MORNING + 120;
    let mut points = Points::new(&[Line::CpuBusy]);

    let read = Reader::new().read_at(&path, minute.clone(), Level::Minute, &mut points);

    assert!(
        files(&path)
            .iter()
            .any(|(_, name)| name.ends_with(".minute"))
    );
    assert_eq!(
        (read, points.count(), points.gaps()),
        (Ok(()), 0, cpu_gap(minute).as_slice())
    );
}

#[test]
fn a_second_read_of_the_range_reads_only_the_open_files_again() {
    // Goal: a chart that follows the newest second reads again only what can still change,
    // since a sealed minute file never does, so a read each second costs one open file
    // (TASK-224 AC #5).
    // Method: record 150 seconds and seal the two ended minutes, read the range twice, and count
    // the files the second read opens.
    let scratch = Scratch::new("read-again");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..150, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();
    let before = reader.files_read();

    reader
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(before, 3);
    assert_eq!(reader.files_read() - before, 1);
    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn losing_the_owner_after_listing_stops_the_read_until_a_new_owner_takes_over() {
    // Drop the only owner before opening either sealed minute. A later
    // request must still be interrupted until the reader has a new owner.
    let scratch = Scratch::new("read-cancel");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING - 60);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut written = Vec::new();
    record(&mut process, &mut mac, 0..121, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let owner = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&owner);
    let mut last = Some(owner);
    let mut reader = Reader::watched(move |step| {
        if matches!(step, super::ReadStep::DayListed(_)) {
            drop(last.take());
        }
    });
    reader.cancel_with(weak);
    let range = MORNING..MORNING + 120;
    let mut points = Points::new(&[Line::CpuBusy]);

    let first = reader.read_seconds(&path, range.clone(), &mut points);

    let interrupted = ReadError::Unreadable(io::ErrorKind::Interrupted);
    assert_eq!(first, Err(interrupted));
    assert_eq!(reader.files_read(), 0);
    assert_eq!(reader.newest_second(&path, range.end), Err(interrupted));
    let owner = std::sync::Arc::new(());
    reader.cancel_with(std::sync::Arc::downgrade(&owner));
    reader.read_seconds(&path, range, &mut points).unwrap();
    assert_eq!(drawn(&points, Line::CpuBusy), &written[..120]);
}

#[test]
fn a_read_of_seconds_keeps_only_the_sealed_files_it_read() {
    // Goal: the decoded seconds a reader keeps are bounded by what its last read took, so a page
    // that moves across the recording keeps no more than one range's minute files (TASK-224 AC
    // #5).
    // Method: record six minutes and seal the ended ones, read two whole sealed minutes at the
    // second level, read the two after them, then read the first two again, and count the files
    // the last read opens.
    let scratch = Scratch::new("read-seconds-bound");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..360, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let minute = (written[0].0 / SECOND_NS).div_ceil(60) * 60;
    let first_two = minute..minute + 120;
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader
        .read_at(&path, first_two.clone(), Level::Second, &mut points)
        .unwrap();
    reader
        .read_at(
            &path,
            minute + 120..minute + 240,
            Level::Second,
            &mut points,
        )
        .unwrap();
    let before = reader.files_read();

    reader
        .read_at(&path, first_two, Level::Second, &mut points)
        .unwrap();

    assert_eq!(reader.files_read() - before, 2);
}

#[test]
fn the_chart_bounds_open_decoders_across_restarts() {
    // Each run leaves one part open. Count the retained allocations on the first
    // read, then check every identity again after the decoders have changed hands.
    use crate::lifecycle::{Appender, AppenderStart, Run, Shared};

    let scratch = Scratch::new("chart-many-runs");
    let path = recording_path(&scratch.0);
    let recording = Recording::open(&path).unwrap();
    let mut mac = Mac::booted_at(MORNING - 60);
    let mut second = Second::new();
    let mut facts = [0; FACTS_BYTES_MAX];
    let length = facts_encode(&Facts::default(), &mut facts).unwrap();
    let start = AppenderStart {
        retention_offset_ns: 0,
        facts: &facts[..length],
    };
    for id in 1..=8 {
        let run = Run {
            identity: [id; 16],
            boot: 1,
            shared: Shared::new(),
        };
        let mut writer = Appender::new(&recording, run, &start).unwrap();
        second_at(&mut second, &mac, 0, 1);
        let app = [id; 3_500];
        let written = writer.append(&second, |_| model::programs::Program {
            executable_name: b"tool",
            app_path: Some(&app),
        });
        assert_eq!(written, Outcome::Written);
        writer.close();
        mac.wait(1);
    }
    let mut reader = Reader::new();
    let mut points = Points::with_apps(&[Line::CpuBusy], &[0, 1, 2, 3, 4]);
    let mut read = || {
        reader
            .read_seconds(&path, MORNING..MORNING + 8, &mut points)
            .unwrap();
        assert_eq!(points.count(), 8);
        for id in 1..=8 {
            assert_eq!(points.place(usize::from(id - 1)).name().run, [id; 16]);
        }
    };

    let kept = crate::allocator_count::bytes_kept_by(&mut read);
    read();

    assert!(kept < 122 * 1_024 * 1_024, "{kept}");
    let mut opens = reader.opens.take();
    assert_eq!(opens.len(), 2);
    // A single ranking fits this allowance. Refuse before retaining all five.
    let open = Directory::open(&path.join("open")).unwrap();
    let mut held = opens.pop().unwrap();
    let mut remaining = 10_000;
    let limited = reader.read_opens_file(&open, (&points, false), &mut held, &mut remaining, None);
    assert!(matches!(
        limited,
        Err(ReadError::Unreadable(io::ErrorKind::OutOfMemory))
    ));
    assert!(remaining < 6_500);
    // Even the names alone need 8 runs x 5 measures x 3,500 bytes.
    let mut left = 8 * 5 * 3_500;
    assert_eq!(
        points.charge_open(&mut left),
        Err(ReadError::Unreadable(io::ErrorKind::OutOfMemory))
    );
}

#[test]
fn a_second_read_goes_on_from_the_seconds_it_read_of_the_open_minute() {
    // Goal: a chart that follows the newest second decodes only the seconds the collector
    // appended since its last read, not the open minute again (TASK-224 AC #13).
    // Method: record 30 seconds, read the range, damage the middle of each open file, which a
    // read from the file's start stops at, read the range again on the same reader, and compare
    // it with what was written.
    let scratch = Scratch::new("read-on");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..30, &mut written);
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();
    for entry in std::fs::read_dir(path.join("open")).unwrap() {
        let open = entry.unwrap().path();
        let mut bytes = std::fs::read(&open).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0xFF;
        std::fs::write(&open, bytes).unwrap();
    }

    reader
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn readers_that_share_open_files_keep_the_open_minute_once() {
    // Goal: the readers of one page hold the rows of the open minute once, however many of them
    // read it, since each second they hold counts in the app's memory footprint.
    // Method: record 30 seconds without a seal, read them on one reader and then on one beside it,
    // and compare what each keeps.
    let scratch = Scratch::new("read-beside-kept");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..30, &mut written);
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = [Line::CpuBusy, Line::CpuBusy].map(|line| Points::new(&[line]));
    let opens = OpenFilesDecoded::default();
    let [mut first, mut beside] = [(); 2].map(|()| Reader::sharing(&opens));
    let mut kept =
        [&mut first, &mut beside]
            .into_iter()
            .zip(&mut points)
            .map(|(reader, points)| {
                crate::allocator_count::bytes_kept_by(|| {
                    reader.read_seconds(&path, MORNING..newest, points).unwrap();
                })
            });

    let [alone, second] = [kept.next().unwrap(), kept.next().unwrap()];

    assert!(second * 10 < alone, "{second} of {alone}");
    drop(kept);
    assert_eq!(drawn(&points[1], Line::CpuBusy), written);
}

#[test]
fn readers_that_share_open_files_each_draw_every_second_appended_since_their_own_last_read() {
    // Goal: a second one reader decoded still reaches the points of the reader beside it.
    // Method: read a growing open minute on two readers in turns that skip some of its appends,
    // and compare what each draws with what was written.
    let scratch = Scratch::new("read-beside-turns");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let opens = OpenFilesDecoded::default();
    let [mut first, mut beside] = [(); 2].map(|()| Reader::sharing(&opens));
    let mut points = Points::new(&[Line::CpuBusy]);
    let mut points_beside = Points::new(&[Line::CpuBusy]);
    let read = |reader: &mut Reader, points: &mut Points, written: &[(u64, Option<f64>)]| {
        let newest = written.last().unwrap().0 / SECOND_NS + 1;
        reader
            .read_at(&path, newest - 960..newest, Level::Second, points)
            .unwrap();
        assert_eq!(drawn(points, Line::CpuBusy), written);
    };

    record(&mut process, &mut mac, 0..10, &mut written);
    read(&mut first, &mut points, &written);
    read(&mut beside, &mut points_beside, &written);
    record(&mut process, &mut mac, 10..20, &mut written);
    read(&mut first, &mut points, &written);
    record(&mut process, &mut mac, 20..30, &mut written);

    read(&mut beside, &mut points_beside, &written);
    read(&mut first, &mut points, &written);
}

#[test]
fn a_second_read_opens_only_the_open_file_the_collector_still_appends_to() {
    // Goal: an open file whose run has gone on to a later part never changes again, as a sealed
    // file never does, so a read each second opens one open file though the seal has not yet
    // taken the others, and keeps their points rather than their rows.
    // Method: record 150 seconds without a seal, so three minutes stay open, read the range
    // twice, and count the files the second read opens.
    let scratch = Scratch::new("read-closed-parts");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..150, &mut written);
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();
    let before = reader.files_read();

    reader
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(before, 3);
    assert_eq!(reader.files_read() - before, 1);
    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn a_later_read_draws_each_minute_it_kept_from_that_minute_s_file() {
    // Goal: a read keeps each sealed minute's points under that minute's file, though it decoded
    // the files on several threads, so a later read of part of the range draws each minute it
    // takes from what it kept as that minute's seconds.
    // Method: record 270 seconds and seal the four ended minutes, read the whole range, then read
    // on the same reader the range from the third minute and compare it with what was written.
    let scratch = Scratch::new("read-kept-minutes");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..270, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let third_minute = written[120].0 / SECOND_NS;
    let mut reader = Reader::new();
    reader
        .read_at(
            &path,
            newest - 960..newest,
            Level::Second,
            &mut Points::new(&[Line::CpuBusy]),
        )
        .unwrap();
    let before = reader.files_read();
    let mut points = Points::new(&[Line::CpuBusy]);

    reader
        .read_at(&path, third_minute..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(before, 5);
    assert_eq!(reader.files_read() - before, 1);
    assert_eq!(drawn(&points, Line::CpuBusy), written[120..]);
}

#[test]
fn a_read_of_seconds_reads_each_second_whatever_the_width_of_a_chart() {
    // Goal: a readout of the seconds of a span, such as a summary card of the newest second, reads
    // each second, where a chart of the same range one pixel wide would read summaries.
    // Method: record 150 seconds and seal the two ended minutes, then read the two newest minutes
    // as seconds.
    let scratch = Scratch::new("read-seconds");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..150, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_seconds(&path, newest - 120..newest, &mut points)
        .unwrap();

    assert_eq!(points.level(), Level::Second);
    assert_eq!(drawn(&points, Line::CpuBusy), written[30..]);
}

#[test]
fn a_read_of_the_seconds_of_an_hour_reads_each_of_them() {
    // Goal: a readout of the seconds of the widest span, an hour, as a card of a chart over
    // thirty days reads them, reads every second of it.
    // Method: record 150 seconds and seal the two ended minutes, then read the hour that ends
    // with the newest second as seconds.
    let scratch = Scratch::new("read-seconds-hour");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..150, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_seconds(&path, newest - 3_600..newest, &mut points)
        .unwrap();

    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn a_read_of_a_run_s_seconds_opens_only_that_run_s_files() {
    // Goal: a read of the seconds one run read, as a hold of a reading that names its run reads
    // them, opens only that run's files, though another run read the same minute (GLOSSARY Hold).
    // Method: record two runs into one minute, the second still open, then read ten seconds of
    // the first run's newest minute as that run's and count the files opened.
    let scratch = Scratch::new("read-run-seconds");
    let path = recording_path(&scratch.0);
    let (first, written) = two_runs_in_one_minute(&path, Sealing::LeaveOpen);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);

    reader
        .read_run_seconds(&path, first, [1; 16], &mut points)
        .unwrap();

    assert_eq!(reader.files_read(), 1);
    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn a_read_of_a_run_s_sealed_seconds_opens_only_that_run_s_minute_file() {
    // Goal: as a read of a run's seconds opens only that run's open files, it opens only that
    // run's minute files, once a seal has renamed both runs' minutes in (GLOSSARY Hold).
    // Method: record two runs into one minute and seal the second's too, then read ten seconds
    // of the first run's newest minute as that run's and count the files opened.
    let scratch = Scratch::new("read-run-sealed-seconds");
    let path = recording_path(&scratch.0);
    let (first, written) = two_runs_in_one_minute(&path, Sealing::Seal);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);

    reader
        .read_run_seconds(&path, first, [1; 16], &mut points)
        .unwrap();

    assert_eq!(reader.files_read(), 1);
    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

/// Whether a seal follows the second run of `two_runs_in_one_minute`.
#[derive(Clone, Copy)]
enum Sealing {
    LeaveOpen,
    Seal,
}

/// Records run 1's 150 seconds into the recording at `path`, seals its ended minutes and drops
/// the process as a crash would, then starts run 2 five seconds later and records its 30 seconds
/// into the minute run 1 ended in and the next, sealing run 2's ended minute where `sealing`
/// says. The ten newest wall seconds run 1 read, and what it wrote of them.
fn two_runs_in_one_minute(path: &Path, sealing: Sealing) -> (Range<u64>, Vec<(u64, Option<f64>)>) {
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut first = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut first, &mut mac, 0..150, &mut written);
    first.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    drop(first);
    mac.wait(5);
    let mut second = Process::start(path, &mac, [2; 16], &mut no_steps).unwrap();
    record(&mut second, &mut mac, 0..30, &mut Vec::new());
    match sealing {
        Sealing::LeaveOpen => {}
        Sealing::Seal => second.sealer.pass(&mac.reading(), &mut no_steps).unwrap(),
    }

    let end = written[149].0 / SECOND_NS + 1;
    (end - 10..end, written.split_off(140))
}

#[test]
#[should_panic(expected = "a read of seconds covers at most an hour")]
fn a_read_of_seconds_longer_than_an_hour_is_refused() {
    // Goal: a read of seconds stays within the widest span a summary covers, so a readout never
    // decodes a day of seconds.
    // Method: ask for an hour and a second of a recording that holds none.
    let scratch = Scratch::new("read-seconds-long");
    let path = recording_path(&scratch.0);
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_seconds(&path, MORNING..MORNING + 3_601, &mut points)
        .unwrap();
}

#[test]
fn a_read_of_other_lines_reads_the_sealed_minutes_again() {
    // Goal: a reader asked for other lines draws them from every minute, rather than take the
    // points it kept of the lines it read before.
    // Method: record 150 seconds and seal the two ended minutes, read the CPU busy line, then
    // read the busy line and the fastest level's on the same reader.
    let scratch = Scratch::new("read-other-lines");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..150, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut reader = Reader::new();
    reader
        .read_at(
            &path,
            newest - 960..newest,
            Level::Second,
            &mut Points::new(&[Line::CpuBusy]),
        )
        .unwrap();
    let before = reader.files_read();
    let mut points = Points::new(&[Line::CpuBusy, Line::CpuLevelBusy(CpuLevel::Fastest)]);

    reader
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(reader.files_read() - before, 3);
    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn a_read_across_midnight_checks_one_manifest_and_two_minutes_once() {
    // Goal: check for missing inputs without opening minutes outside the requested range.
    // Reuse the ended hour's manifest on the next read.
    // Method: record from 23:58 to 00:01:30, seal the ended minutes into both days' directories,
    // and read from 23:59:30 to 00:00:30, which the files of 23:59 and 00:00 hold.
    let scratch = Scratch::new("read-midnight");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING + 14 * 3_600 - 180);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..210, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let start = MORNING + 14 * 3_600 - 30;
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);

    reader
        .read_at(&path, start..start + 60, Level::Second, &mut points)
        .unwrap();

    let within: Vec<_> = written
        .into_iter()
        .filter(|(wall_ns, _)| (start..start + 60).contains(&(wall_ns / SECOND_NS)))
        .collect();
    assert_eq!(reader.files_read(), 3);
    assert_eq!(drawn(&points, Line::CpuBusy), within);
    reader
        .read_at(&path, start..start + 60, Level::Second, &mut points)
        .unwrap();
    assert_eq!(reader.files_read(), 3);
    assert_eq!(drawn(&points, Line::CpuBusy), within);
}

#[test]
fn each_level_line_reads_the_cpus_the_file_s_facts_give_that_level() {
    // Goal: the Overview's CPU chart draws each performance level's busy share from the levels
    // the recording's own facts name, so a recording opened on another Mac draws its own chip.
    // Method: record 90 seconds of three CPUs on a chip whose fastest level has one CPU and
    // slower level two, seal the first minute, and read both level lines.
    let scratch = Scratch::new("read-levels");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let facts = levels_facts(b"Super", b"Performance");
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps).unwrap();
    let lines = [
        Line::CpuLevelBusy(CpuLevel::Fastest),
        Line::CpuLevelBusy(CpuLevel::Slower),
    ];
    let mut written = Vec::new();
    let mut second = Second::new();
    for tick in 0..90 {
        cpu_second_at(&mut second, &mac, tick);
        assert_eq!(process.append(&second), Outcome::Written);
        let machine = machine_sorted(&second);
        let readings = SecondReadings::new(&second.tick, &machine, Some([1, 2]), &[]);
        written.push(lines.map(|line| line_value(line, &readings)));
        mac.wait(1);
    }
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = second.tick.wall_ns / SECOND_NS + 1;
    let mut points = Points::new(&lines);

    Reader::new()
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    let drawn: Vec<_> = (0..points.count())
        .map(|index| lines.map(|line| points.value(index, line)))
        .collect();
    assert!(written[1].iter().all(Option::is_some));
    assert_eq!(drawn, written);
    assert_eq!(
        points.levels(),
        Some(&[
            NamedLevel {
                name: "Super".to_owned(),
                logical_cpus: 1,
            },
            NamedLevel {
                name: "Performance".to_owned(),
                logical_cpus: 2,
            },
        ])
    );
}

#[test]
fn each_level_s_frequency_reads_the_clocks_its_seconds_name_out_of_series_order() {
    // Goal: an open file lists its labels in the order its seconds first named them, so the
    // Overview's frequency lines find each core's clock whatever that order is.
    // Method: record 20 seconds of three cores in two states each, every second naming the
    // clocks from the last core's last state to the first core's first, and read both levels'
    // frequency against what each second's lines read with the clocks in order.
    let scratch = Scratch::new("read-clocks");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let facts = levels_facts(b"Super", b"Performance");
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps).unwrap();
    let written = record_clocks(&mut process, &mut mac, 0..20);
    let newest = mac.reading().wall_ns / SECOND_NS;
    let mut points = Points::new(&FREQUENCIES);

    Reader::new()
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert!(written[1].iter().all(Option::is_some));
    assert_eq!(drawn_frequencies(&points), written);
}

#[test]
fn idle_frequency_requires_a_complete_interval_even_after_sealing() {
    // The clock states stay at zero through a missing baseline, a good tick,
    // a capacity loss and an interval with no duration.
    let scratch = Scratch::new("read-idle-clocks");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.reading().wall_ns / SECOND_NS;
    let facts = levels_facts(b"Super", b"Performance");
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps).unwrap();
    let mut second = Second::new();
    for (tick, (elapsed, lost)) in (0..).zip([
        (None, 0),
        (Some(SECOND_NS), 0),
        (Some(SECOND_NS), 1),
        (Some(0), 0),
    ]) {
        clocks_second_at(&mut second, &mac, tick);
        second.tick.elapsed_ns = elapsed;
        for value in &mut second.machine {
            value.value = 0;
        }
        second.machine.push(MachineValue {
            series: Series {
                reading: code("machine_values_left_out"),
                instance: 0,
            },
            value: lost,
        });
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    let mut points = Points::new(&FREQUENCIES);
    process.appender.close();
    mac.wait(60);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    Reader::new()
        .read_at(&path, first..first + 4, Level::Second, &mut points)
        .unwrap();

    assert!(
        files(&path)
            .iter()
            .any(|(_, name)| name.ends_with(".minute"))
    );
    assert_eq!(drawn_frequencies(&points), [[None, None]; 4]);
    for line in FREQUENCIES {
        assert_eq!(
            [0, 1, 2, 3].map(|index| points.idle_at(index, line)),
            [false, true, false, false]
        );
    }
}

#[test]
fn each_level_s_frequency_reads_the_clocks_of_a_sealed_minute() {
    // Goal: a sealed minute file keeps the labels that give each frequency state its clock, so
    // a chart at the second level draws each level's frequency from it as from the open file.
    // Method: record 90 seconds of three cores in two states each, seal the ended minute, and
    // read both levels' frequency against what each second's lines read.
    let scratch = Scratch::new("read-clocks-sealed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let facts = levels_facts(b"Super", b"Performance");
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps).unwrap();
    let written = record_clocks(&mut process, &mut mac, 0..90);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = mac.reading().wall_ns / SECOND_NS;
    let mut points = Points::new(&FREQUENCIES);

    Reader::new()
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert!(
        files(&path)
            .iter()
            .any(|(_, name)| name.ends_with(".minute"))
    );
    assert!(written[1].iter().all(Option::is_some));
    assert_eq!(drawn_frequencies(&points), written);
}

#[test]
fn the_levels_named_are_those_of_the_file_that_holds_the_newest_point() {
    // Goal: the chart names the levels of the Mac as it recorded its newest second, even where
    // the read takes a file of older seconds after it.
    // Method: record a run whose facts name its levels one way and seal its first minute, set
    // the Mac's clock back five minutes, record a run whose facts name them another way, whose
    // open file the read takes after the minute files, and read both runs.
    let scratch = Scratch::new("read-levels-newest");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let newer = levels_facts(b"Newer", b"Slower");
    let mut first = Process::start_with_facts(&path, &mac, [1; 16], &newer, &mut no_steps).unwrap();
    record(&mut first, &mut mac, 0..90, &mut written);
    first.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    drop(first);
    mac.wall_ns -= 300 * SECOND_NS;
    let older = levels_facts(b"Older", b"Slower");
    let mut second =
        Process::start_with_facts(&path, &mac, [2; 16], &older, &mut no_steps).unwrap();
    record(&mut second, &mut mac, 0..30, &mut written);
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(points.count(), 120);
    assert_eq!(
        points.levels().map(|[fastest, _]| fastest.name.as_str()),
        Some("Newer")
    );
}

#[test]
fn the_boot_clock_named_is_that_of_the_file_that_holds_the_newest_point() {
    // Goal: a readout of the newest second gives the uptime of the boot that second was read in,
    // even where the read takes a file of older seconds after it.
    // Method: record a run whose facts name one boot clock and seal its first minute, set the
    // Mac's clock back five minutes, record a run whose facts name another, whose open file the
    // read takes after the minute files, and read both runs.
    const NEWER_BOOT_WALL_NS: u64 = (MORNING - 3_600) * SECOND_NS;
    let scratch = Scratch::new("read-boot-newest");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let newer = boot_facts(NEWER_BOOT_WALL_NS);
    let mut first = Process::start_with_facts(&path, &mac, [1; 16], &newer, &mut no_steps).unwrap();
    record(&mut first, &mut mac, 0..90, &mut written);
    first.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    drop(first);
    mac.wall_ns -= 300 * SECOND_NS;
    let older = boot_facts(NEWER_BOOT_WALL_NS - 7_200 * SECOND_NS);
    let mut second =
        Process::start_with_facts(&path, &mac, [2; 16], &older, &mut no_steps).unwrap();
    record(&mut second, &mut mac, 0..30, &mut written);
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, newest - 960..newest, Level::Second, &mut points)
        .unwrap();

    assert_eq!(points.count(), 120);
    assert_eq!(points.boot_wall_ns(), Some(NEWER_BOOT_WALL_NS));
}

#[test]
fn a_read_of_minutes_names_the_levels_of_the_newest_file_it_takes() {
    // Goal: a chart of a day names the levels of the Mac as it recorded its newest minute, as a
    // chart at the second level does.
    // Method: record 90 seconds of a run whose facts name its levels one way and seal its first
    // minute, start a run five seconds later whose facts name them another way and record 30
    // seconds, and read both runs at the minute level.
    let scratch = Scratch::new("read-levels-minutes");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let older = levels_facts(b"Older", b"Slower");
    let mut first = Process::start_with_facts(&path, &mac, [1; 16], &older, &mut no_steps).unwrap();
    record(&mut first, &mut mac, 0..90, &mut written);
    first.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    drop(first);
    mac.wait(5);
    let newer = levels_facts(b"Newer", b"Slower");
    let mut second =
        Process::start_with_facts(&path, &mac, [2; 16], &newer, &mut no_steps).unwrap();
    record(&mut second, &mut mac, 0..30, &mut written);
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(
            &path,
            MORNING + 60..MORNING + 240,
            Level::Minute,
            &mut points,
        )
        .unwrap();

    assert_eq!(points.count(), 3);
    assert_eq!(
        points.levels().map(|[fastest, _]| fastest.name.as_str()),
        Some("Newer")
    );
}

#[test]
fn a_read_of_sealed_minutes_names_the_levels_their_facts_give() {
    // Goal: a chart of a day names the levels of a recording whose newest minutes are sealed,
    // since a minute file keeps the facts of the open file it replaced.
    // Method: record 90 seconds of a run whose facts name its levels, seal its first minute,
    // and read that minute alone at the minute level.
    let scratch = Scratch::new("read-levels-sealed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let facts = levels_facts(b"Super", b"Performance");
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..90, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(
            &path,
            MORNING + 60..MORNING + 120,
            Level::Minute,
            &mut points,
        )
        .unwrap();

    assert_eq!(points.count(), 1);
    assert_eq!(
        points.levels().map(|[fastest, _]| fastest.name.as_str()),
        Some("Super")
    );
}

#[test]
#[should_panic(expected = "a read covers at most the longest retention period")]
fn a_read_longer_than_the_longest_retention_period_stops_the_program() {
    // Goal: a read's work has a bound, since a recording keeps no reading longer than its
    // retention period and a longer range is a caller's bug.
    // Method: read a range one second longer than ten years' retention.
    let scratch = Scratch::new("read-past-retention");
    let path = recording_path(&scratch.0);

    Reader::new()
        .read_at(
            &path,
            MORNING..MORNING + 10 * 366 * 86_400 + 1,
            Level::Second,
            &mut Points::new(&[Line::CpuBusy]),
        )
        .unwrap();
}

#[test]
#[should_panic(expected = "attempt to subtract with overflow")]
fn a_read_that_ends_before_it_starts_stops_the_program() {
    // Goal: a range that ends before it starts is a caller's bug, stopped at the first value it
    // makes wrong, the length the level is chosen from. Method: read a minute backwards.
    let scratch = Scratch::new("read-backwards");
    let path = recording_path(&scratch.0);

    Reader::new()
        .read(
            &path,
            Range {
                start: MORNING + 60,
                end: MORNING,
            },
            568,
            &mut Points::new(&[Line::CpuBusy]),
        )
        .unwrap();
}

#[test]
#[should_panic(expected = "a read ends by the last day a day directory can be named for")]
fn a_read_past_the_last_day_a_directory_can_be_named_for_stops_the_program() {
    // Goal: a read names the day directory of each day it reaches, so a range past the last day
    // a name holds is a caller's bug, stopped before any of its work. Method: read the minute
    // ending a second past that day.
    let scratch = Scratch::new("read-past-named-days");
    let path = recording_path(&scratch.0);
    let end = crate::names::WALL_DAY_END * 86_400 + 1;

    Reader::new()
        .read_at(
            &path,
            end - 60..end,
            Level::Second,
            &mut Points::new(&[Line::CpuBusy]),
        )
        .unwrap();
}

#[test]
#[should_panic(expected = "the points hold the line")]
fn asking_for_a_line_the_points_do_not_hold_stops_the_program() {
    // Goal: a chart that asks for a line it never read stops at the bug, rather than draw the
    // line as a gap.
    // Method: ask points of the busy line for the fastest level's line.
    let points = Points::new(&[Line::CpuBusy]);

    std::hint::black_box(points.value(0, Line::CpuLevelBusy(CpuLevel::Fastest)));
}

/// The encoded facts of a Mac whose fastest level, named `fastest`, has one CPU and whose slower
/// level, named `slower`, has two.
pub(super) fn levels_facts(fastest: &[u8], slower: &[u8]) -> Vec<u8> {
    let facts = Facts {
        levels: Some([
            PerformanceLevel {
                name: fastest,
                logical_cpus: 1,
            },
            PerformanceLevel {
                name: slower,
                logical_cpus: 2,
            },
        ]),
        ..Facts::default()
    };
    let mut encoded = [0; FACTS_BYTES_MAX];
    let length = facts_encode(&facts, &mut encoded).unwrap();
    encoded[..length].to_vec()
}

/// The encoded facts of a Mac that booted at wall clock `boot_wall_ns` and names no levels.
fn boot_facts(boot_wall_ns: u64) -> Vec<u8> {
    let facts = Facts {
        boot_wall_ns: Some(boot_wall_ns),
        ..Facts::default()
    };
    let mut encoded = [0; FACTS_BYTES_MAX];
    let length = facts_encode(&facts, &mut encoded).unwrap();
    encoded[..length].to_vec()
}

/// Appends a second of each tick of `ticks` to `process`, a second apart, and adds each one's
/// wall clock and CPU busy share to `written`.
fn record(
    process: &mut Process,
    mac: &mut Mac,
    ticks: Range<u64>,
    written: &mut Vec<(u64, Option<f64>)>,
) {
    let mut second = Second::new();
    for tick in ticks {
        cpu_second_at(&mut second, mac, tick);
        assert_eq!(process.append(&second), Outcome::Written);
        let machine = machine_sorted(&second);
        let readings = SecondReadings::new(&second.tick, &machine, None, &[]);
        written.push((second.tick.wall_ns, line_value(Line::CpuBusy, &readings)));
        mac.wait(1);
    }
}

/// The second of tick `tick` read at the Mac's clocks: three CPUs whose ticks change with the
/// tick, so each second's busy share differs from the one before. Each CPU's four readings
/// come together, in the order the collector fills them, which is not the order of their
/// series.
pub(super) fn cpu_second_at(second: &mut Second, mac: &Mac, tick: u64) {
    second_at(second, mac, tick, 0);
    second.machine.clear();
    let readings = [
        "cpu_user_ticks",
        "cpu_system_ticks",
        "cpu_nice_ticks",
        "cpu_idle_ticks",
    ];
    for cpu in 0..3_u64 {
        for (index, reading) in readings.into_iter().enumerate() {
            let user = (tick * 7 + cpu * 13) % 60;
            let system = cpu + 1;
            let nice = tick % 2;
            let ticks = [user, system, nice, 100 - user - system - nice];
            second.machine.push(MachineValue {
                series: Series {
                    reading: code(reading),
                    instance: u32::try_from(cpu).unwrap(),
                },
                value: i64::try_from(ticks[index]).unwrap(),
            });
        }
    }
}

/// The second of tick `tick` read at the Mac's clocks: three cores, each gaining time in two
/// frequency states, the time changing with the tick, the two slower cores' states at 1 and 2
/// GHz and the fastest core's at 3 and 4 GHz, since a level's cores share each state's clock.
/// The clocks' labels come from the last core's last state to the first core's first, against
/// the order of their series.
pub(super) fn clocks_second_at(second: &mut Second, mac: &Mac, tick: u64) {
    second_at(second, mac, tick, 0);
    second.machine.clear();
    second.labels.clear();
    for core in (0..3_u32).rev() {
        for state in (0..2_u32).rev() {
            let series = Series {
                reading: code("core_state_active_ns"),
                instance: core * CORE_STATE_STRIDE + state,
            };
            let gained = (tick * 11 + u64::from(core * 3 + state)) % 50 + 10;
            second.machine.push(MachineValue {
                series,
                value: i64::try_from(gained).unwrap(),
            });
            second.labels.push(Label {
                series,
                number: u64::from(if core < 2 { state + 1 } else { state + 3 }) * 1_000_000,
                text: 0..0,
            });
        }
    }
}

/// Both levels' frequency lines.
pub(super) const FREQUENCIES: [Line; 2] = [
    Line::CpuLevelFrequency(CpuLevel::Fastest),
    Line::CpuLevelFrequency(CpuLevel::Slower),
];

/// Appends a second of `clocks_second_at` of each tick of `ticks` to `process`, a second apart,
/// and returns what each second's frequency lines read, the fastest level's single core first.
fn record_clocks(process: &mut Process, mac: &mut Mac, ticks: Range<u64>) -> Vec<[Option<f64>; 2]> {
    let mut written = Vec::new();
    let mut second = Second::new();
    for tick in ticks {
        clocks_second_at(&mut second, mac, tick);
        assert_eq!(process.append(&second), Outcome::Written);
        let machine = machine_sorted(&second);
        let mut labels = second.labels.clone();
        labels.sort_by_key(|label| label.series);
        let readings = SecondReadings::new(&second.tick, &machine, Some([1, 2]), &labels);
        written.push(FREQUENCIES.map(|line| line_value(line, &readings)));
        mac.wait(1);
    }
    written
}

/// What each point's frequency lines read.
fn drawn_frequencies(points: &Points) -> Vec<[Option<f64>; 2]> {
    (0..points.count())
        .map(|index| FREQUENCIES.map(|line| points.value(index, line)))
        .collect()
}

/// The whole-Mac values of `second` in the order of their series, which a line reads them in.
pub(super) fn machine_sorted(second: &Second) -> Vec<MachineValue> {
    let mut machine = second.machine.clone();
    machine.sort_by_key(|value| value.series);
    machine
}

/// The gap of the CPU busy share over wall seconds `seconds`.
fn cpu_gap(seconds: Range<u64>) -> [Gap; 1] {
    [Gap {
        line: Line::CpuBusy,
        seconds,
    }]
}

/// Each point's wall clock and what `line` reads there.
fn drawn(points: &Points, line: Line) -> Vec<(u64, Option<f64>)> {
    (0..points.count())
        .map(|index| (points.place(index).wall_ns, points.value(index, line)))
        .collect()
}

#[test]
fn ordering_seconds_keeps_each_reading_with_its_evidence_without_copying_the_rows() {
    // Exercise a cycle, a tie and a fixed point. Sorting may allocate indices,
    // but no second table of readings as wide as the original.
    let mut points = Points::new(&[Line::CpuBusy, Line::Power, Line::MemoryUsed, Line::DiskRead]);
    let scans = [
        Some(DisksScan::Failed),
        Some(DisksScan::Complete),
        None,
        Some(DisksScan::Partial),
        Some(DisksScan::Exhausted),
    ];
    for (index, tick) in [3, 1, 2, 2, 4].into_iter().enumerate() {
        points
            .disk_scans
            .push(scans[index].map(|state| (state, false)));
        points.places.push(super::Place {
            wall_ns: SECOND_NS,
            boot: 1,
            run: [1; 16],
            part: 0,
            tick,
        });
        for column in 0..4 {
            let number = u32::try_from(index * 4 + column).unwrap();
            points
                .values
                .push(Some(super::Sample::Value(f64::from(number))));
            points.evidence.push(super::Evidence {
                measured: u64::from(number),
                ..Default::default()
            });
        }
    }

    let largest = crate::allocator_count::largest_allocation_in(|| points.sort());

    for (index, original) in [1, 2, 3, 0, 4].into_iter().enumerate() {
        assert_eq!(points.place(index).tick, [1, 2, 2, 3, 4][index]);
        assert_eq!(points.disk_scan(index).map(|scan| scan.0), scans[original]);
        for (column, line) in points.lines().iter().enumerate() {
            let number = u32::try_from(original * 4 + column).unwrap();
            assert_eq!(points.value(index, *line), Some(f64::from(number)));
            assert_eq!(points.evidence(index, *line).measured, u64::from(number));
        }
    }
    assert!(largest < size_of_val(points.values.as_slice()), "{largest}");
}
