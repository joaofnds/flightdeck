//! The reads a page's read of one minute file makes of the disk, each of which waits on the disk
//! once the file has left the cache.
use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use model::programs::Program;

use super::apps_tests::{MORNING, Ran, record_programs};
use super::decode_budget::DecodeBudget;
use super::decoder::FileDecoder;
use super::gaps_tests::minute_file_of;
use super::plan::Plan;
use super::question::Asked;
use super::summaries::Spans;
use super::{By, Line, Points, Question};
use crate::apps::KeyKind;
use crate::bounds::FIRST_READ_BYTES;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path};
use crate::lifecycle::no_steps;
use crate::minute::{MinuteFile, ids};
use crate::names::{FileName, name_parse};
use crate::second::{RESIDENT_BYTES, USER_NS};
use crate::summary::MEASURES;
use crate::test_files::ReadsCounted;

#[test]
fn a_read_of_the_apps_seconds_takes_their_columns_in_one_read() {
    // Goal: a page of charts by App reads a minute file the disk no longer caches in a fixed
    // count of reads, however many of the Apps' columns it reads: the file's first and one for the
    // Apps' columns.
    // Method: record many Apps whose CPU time and memory change every second for a minute and
    // a half, seal the ended minute, and count the reads a read of the Apps' seconds under the
    // Overview's four measures, summed from their groups' seconds, makes of its file.
    let scratch = Scratch::new("read-decoder-apps");
    let (bytes, name) = minute_of_many_apps(&scratch);
    let group_seconds = |id| OVERVIEW_MEASURES.map(ids::group_sums).contains(&id);
    assert!(past_first_read(&bytes, group_seconds) > 1);
    let source = ReadsCounted {
        bytes: &bytes,
        reads: Cell::new(0),
    };
    let points = Points::with_apps(&[], &OVERVIEW_MEASURES);

    FileDecoder::new()
        .read_sealed_minute(&source, &name, &points, &points.readings())
        .unwrap();

    assert_eq!(source.reads.get(), 2);
}

#[test]
fn a_read_of_an_app_s_process_groups_takes_their_seconds_in_one_read() {
    // Goal: the Apps page's charts of an App by process read a minute file the disk no longer
    // caches in a fixed count of reads, however many measures they take, as the charts by App
    // do, since both read the groups' seconds.
    // Method: record many Apps whose CPU time and memory change every second for a minute and
    // a half, seal the ended minute, and count the reads a read of the Apps' seconds and of one
    // App's process groups under every measure makes of its file.
    let scratch = Scratch::new("read-decoder-groups");
    let (bytes, name) = minute_of_many_apps(&scratch);
    assert!(past_first_read(&bytes, |_| true) > 1);
    let source = ReadsCounted {
        bytes: &bytes,
        reads: Cell::new(0),
    };
    let every_measure: Vec<usize> = (0..MEASURES.len()).collect();
    let app = (KeyKind::Executable, b"app-7".to_vec());
    let points = Points::with_apps(&[], &OVERVIEW_MEASURES).with_groups(app, &every_measure);

    FileDecoder::new()
        .read_sealed_minute(&source, &name, &points, &points.readings())
        .unwrap();

    assert_eq!(source.reads.get(), 2);
}

#[test]
fn a_ten_second_read_takes_what_it_draws_in_one_read() {
    // Goal: a chart reaching back past sixteen minutes reads a minute file the disk no longer
    // caches in a fixed count of reads, however many lines, Apps and process groups it draws:
    // the file's first, and one for what its groups and the whole Mac read in its seconds.
    // Method: record many Apps whose CPU time and memory change every second for a minute and
    // a half, seal the ended minute, and count the reads a ten-second read of the Mac's CPU, the
    // Apps under the Overview's four measures and one App's process groups under every measure
    // makes of its file.
    let scratch = Scratch::new("read-decoder-summaries");
    let (bytes, name) = minute_of_many_apps(&scratch);
    let FileName::Minute { wall_minute, .. } = name else {
        unreachable!("the recording's first file is a minute file");
    };
    let summaries = |id| {
        matches!(
            ids::column_of(id),
            Some(ids::Column::GroupSums(_) | ids::Column::Machine(_))
        )
    };
    assert!(past_first_read(&bytes, summaries) > 1);
    let source = ReadsCounted {
        bytes: &bytes,
        reads: Cell::new(0),
    };
    let every_measure: Vec<usize> = (0..MEASURES.len()).collect();
    let app = (KeyKind::Executable, b"app-7".to_vec());
    let points =
        Points::with_apps(&[Line::CpuBusy], &OVERVIEW_MEASURES).with_groups(app, &every_measure);
    let seconds = wall_minute * 60..(wall_minute + 1) * 60;
    let mut spans = Spans::new(&Plan::new(&seconds, Level::TenSeconds, 0), &points);

    FileDecoder::new()
        .read_summaries_minute(&source, (&name, Level::TenSeconds), &mut spans)
        .unwrap();

    assert_eq!(source.reads.get(), 2);
}

#[test]
fn a_thread_keeps_what_a_quiet_minute_took_and_lets_go_of_what_a_build_took() {
    // Goal: a thread between two minutes, which has no part of its read's budget, holds only what
    // most minutes take, and does not pay for new memory at each of them.
    // Method: read the rows of a minute of many Apps through one decoder, first for the one
    // reading resident memory takes and then for every measure, which takes several times the
    // bytes, and look for the processes it decoded.
    let scratch = Scratch::new("read-decoder-release");
    let (bytes, name) = minute_of_many_apps(&scratch);
    let budget = DecodeBudget::new(usize::MAX);
    let mut decoder = FileDecoder::new();
    let mut processes_kept = |measures: &[usize]| {
        let questions = [Arc::new(Question::new(By::Process, measures))];
        let asked = Asked {
            lines: &[],
            questions: &questions,
        };
        let asked = (&name, asked, Level::Minute);
        decoder.read_rows_spans(&bytes[..], asked, &budget).unwrap();
        decoder.decoded.tables.processes.len()
    };

    assert_eq!(processes_kept(&[OVERVIEW_MEASURES[1]]), PROGRAMS);
    let every_measure: Vec<usize> = (0..MEASURES.len()).collect();
    assert_eq!(processes_kept(&every_measure), 0);
}

/// The measures the Overview charts by App: CPU, resident memory, disk and power.
const OVERVIEW_MEASURES: [usize; 4] = [0, 1, 2, 3];

/// The programs of a recording of many Apps.
const PROGRAMS: usize = 2_000;

/// The bytes and name of the first minute file of a recording in `scratch` of `PROGRAMS`
/// programs, each an App of its own, whose CPU time and resident memory read a value of their
/// own every second for 90 seconds, sealed but for its open minute.
fn minute_of_many_apps(scratch: &Scratch) -> (Vec<u8>, FileName) {
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let wall_minute = mac.wall_ns / SECOND_NS / 60;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS, RESIDENT_BYTES], 0..90, own_app),
        |tick| {
            std::array::from_fn::<_, PROGRAMS, _>(|program| {
                let program = u64::try_from(program).unwrap();
                // One value tells nothing of the next, so no compression shortens them.
                let value = (tick * 2_000 + program).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                Ran::Using((value >> 32) % 1_000_000_007)
            })
        },
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let file = minute_file_of(&path, wall_minute);
    (std::fs::read(&file).unwrap(), name_of(&file))
}

/// Program `program` runs an executable of its own, `app-program`, outside any bundle, so it
/// is an App of its own.
fn own_app(program: u32) -> Program<'static> {
    static NAMES: LazyLock<Vec<Vec<u8>>> = LazyLock::new(|| {
        (0..PROGRAMS)
            .map(|program| format!("app-{program}").into_bytes())
            .collect()
    });
    Program {
        executable_name: &NAMES[usize::try_from(program).unwrap()],
        app_path: None,
    }
}

/// The name of the recording's file at `file`, parsed from its day directory's name and its own.
fn name_of(file: &Path) -> FileName {
    let directory = file.parent().and_then(Path::file_name).unwrap();
    let name = file.file_name().unwrap();
    name_parse(directory.to_str().unwrap(), name.to_str().unwrap()).unwrap()
}

/// The columns of the minute file `bytes` that `wanted` takes by id and its first read does not
/// hold.
fn past_first_read(bytes: &[u8], wanted: impl Fn(u64) -> bool) -> usize {
    let first_read = u64::try_from(FIRST_READ_BYTES).unwrap();
    MinuteFile::read(bytes)
        .unwrap()
        .columns()
        .entries()
        .iter()
        .filter(|entry| wanted(entry.id) && u64::from(entry.offset) >= first_read)
        .count()
}
