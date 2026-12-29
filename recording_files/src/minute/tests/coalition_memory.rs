//! The memory of a coalition whose processes macOS refuses, which counts for its program's App, and
//! the files Flightdeck 0.8.20 wrote, which hold none of it.
use super::super::ids;
use super::super::ids::Column;
use super::groups::group_seconds_of;
use super::{DecodedFile, MinuteFile, OpenFileReader, open_minute_with, sealed};
use crate::minute::{MINUTE_MAGIC, RowKind};
use crate::second::{
    Absence, COALITION_CPU_NS, COALITION_FASTEST_NS, COALITION_FOOTPRINT_BYTES, FOOTPRINT_BYTES,
};
use crate::steps::MEMORY_STEP_BYTES;
use crate::summary::{AppSecond, measure_named};
use crate::test_files::{COALITIONS_OPEN, columns_of, columns_written};

/// The program of the coalition below, which no process of the minute runs, as an App and as the
/// executable of a process group.
const DAEMON: (&[u8], &[u8]) = (b"tool-5", b"tool-5");
const DAEMON_PROGRAM: u32 = 5;

/// Six seconds of three processes and of a coalition of program 5 that holds a page more memory
/// each second, whose memory nobody read in the last.
fn open_minute_of_a_daemon() -> DecodedFile {
    open_minute_with(6, 3, |offset, second| {
        let coalition = &mut second.coalitions[0];
        coalition.program = DAEMON_PROGRAM;
        let pages = i64::try_from(offset + 1).unwrap();
        coalition.usage.values[COALITION_FOOTPRINT_BYTES] = pages * MEMORY_STEP_BYTES;
        if offset == 5 {
            (coalition.usage).withhold(COALITION_FOOTPRINT_BYTES, Absence::Refused);
        }
        for process in &mut second.processes {
            process.usage.values[FOOTPRINT_BYTES] = 10 * MEMORY_STEP_BYTES;
        }
    })
}

/// That minute as Flightdeck 0.8.20 sealed it, whose sums hold nothing of the coalition's memory
/// and whose rows say nothing of it.
fn sealed_before() -> Vec<u8> {
    let mut open = open_minute_of_a_daemon();
    for row in &mut open.coalition_rows {
        row.usage.values[COALITION_FOOTPRINT_BYTES] = 0;
        row.usage.absences[COALITION_FOOTPRINT_BYTES] = None;
        row.usage.present |= 1 << COALITION_FOOTPRINT_BYTES;
    }
    let mut columns = columns_of(&sealed(&open), MINUTE_MAGIC);
    let kept = columns.0.len();
    columns.0.retain(|column| {
        ids::column_of(column.id)
            != Some(Column::RowValues(
                RowKind::Coalition,
                COALITION_FOOTPRINT_BYTES,
            ))
    });
    assert_eq!(columns.0.len(), kept - 1);
    columns_written(&columns, MINUTE_MAGIC).unwrap()
}

fn footprint() -> usize {
    measure_named("footprint_bytes").unwrap()
}

#[test]
fn an_app_macos_refuses_holds_the_memory_of_its_coalition() {
    // Goal: a program such as `fseventsd`, whose processes macOS refuses, is drawn and listed with
    // the memory it holds, and with none where nobody read it.
    // Method: seal a minute whose one coalition holds a page more each second, and read what its
    // program's App held.
    let bytes = sealed(&open_minute_of_a_daemon());

    let seconds = group_seconds_of(&bytes, DAEMON, footprint());

    let mut expected: Vec<_> = (0..5)
        .map(|second| {
            let held = AppSecond {
                known_sum: i64::try_from(second + 1).unwrap() * MEMORY_STEP_BYTES,
                known: 1,
                unknown: 0,
            };
            (second, held)
        })
        .collect();
    let unread = AppSecond {
        known_sum: 0,
        known: 0,
        unknown: 1,
    };
    expected.push((5, unread));
    assert_eq!(seconds, expected);
}

#[test]
fn a_minute_of_an_older_version_gives_such_an_app_no_memory_rather_than_none_held() {
    // Goal: an update never makes the time before it read as a program that held no memory.
    // Method: read the memory and the CPU time of the App of a coalition from a minute as 0.8.20
    // sealed it.
    let bytes = sealed_before();

    let memory = group_seconds_of(&bytes, DAEMON, footprint());
    let cpu = group_seconds_of(&bytes, DAEMON, measure_named("cpu_ns").unwrap());

    assert_eq!(memory, []);
    assert_eq!(cpu.len(), 6);
}

#[test]
fn a_minute_of_an_older_version_keeps_every_other_reading_of_a_coalition() {
    // Goal: an update loses nothing of the recording it finds.
    // Method: read a minute whole as it is sealed now and as 0.8.20 sealed it, and compare the
    // coalitions' rows, those of the first without their memory.
    let whole = |bytes: &[u8]| {
        let mut file = DecodedFile::new();
        let mut minute = MinuteFile::read(bytes).unwrap();
        minute.decode_whole(bytes, &mut file).unwrap();
        file
    };
    let before = whole(&sealed_before());
    let mut now = whole(&sealed(&open_minute_of_a_daemon()));
    for row in &mut now.coalition_rows {
        (row.usage).withhold(COALITION_FOOTPRINT_BYTES, Absence::NoBaseline);
    }

    assert_eq!(before.coalition_rows.len(), 6);
    assert!(before.coalition_rows.iter().eq(now.coalition_rows.iter()));
}

#[test]
fn an_open_file_of_an_older_version_keeps_its_coalitions_and_holds_no_memory_of_them() {
    // Goal: the minute an update finds half written is kept.
    // Method: read an open file Flightdeck 0.8.20 wrote, six seconds of a coalition that spent 7 ns
    // more each second, 3 of them on the fastest cores.
    let mut file = DecodedFile::new();

    let read = OpenFileReader::new().read(COALITIONS_OPEN, &mut file);

    assert!(!read.stopped_early);
    let spent: Vec<_> = (file.coalition_rows.iter())
        .map(|row| {
            assert_eq!(
                row.usage.absences[COALITION_FOOTPRINT_BYTES],
                Some(Absence::NoBaseline)
            );
            [COALITION_CPU_NS, COALITION_FASTEST_NS].map(|reading| row.usage.values[reading])
        })
        .collect();
    assert_eq!(
        spent,
        [[0, 0], [7, 3], [14, 6], [21, 9], [28, 12], [35, 15]]
    );
}
