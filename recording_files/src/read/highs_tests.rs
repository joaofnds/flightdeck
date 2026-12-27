use std::ops::Range;
use std::path::{Path, PathBuf};

use super::apps_tests::{CPU, MEMORY, MINUTE, MORNING, Ran, STEADY, SURGE, holds, record_apps};
use super::{By, High, Points, Question, Reader, ReadingName};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, recording_path};
use crate::lifecycle::no_steps;
use crate::names::FileName;
use crate::second::{RESIDENT_BYTES, USER_NS};

const HOUR: u64 = 60 * MINUTE;
/// The recording's first second, two minutes before an hour ends.
const FIRST: u64 = MORNING + 58 * MINUTE;
/// The seconds it holds, which end in the hour after.
const SECONDS: u64 = 200;
/// The run that reads them.
const RUN: [u8; 16] = [7; 16];

/// The key of the App of bundle `path`.
fn bundle(path: &str) -> (KeyKind, Vec<u8>) {
    (KeyKind::Bundle, path.as_bytes().to_vec())
}

/// The name of the reading of second `tick` of the recording, which starts a part each minute.
fn named(tick: u64) -> ReadingName {
    ReadingName {
        wall_second: FIRST + tick,
        run: RUN,
        part: u32::try_from(tick / 60).unwrap(), // floors
        tick,
    }
}

/// A recording under `scratch` across the end of an hour, sealed, so the hour that ended has its
/// file, in which Steady reads `steady` and Surge what `surge` gives for a tick, both of process
/// reading `reading`.
fn recorded(
    scratch: &Scratch,
    (reading, steady): (usize, u64),
    surge: impl Fn(u64) -> u64,
) -> PathBuf {
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(FIRST - MINUTE);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (reading, 0..SECONDS), |tick| {
        [Ran::Using(steady), Ran::Using(surge(tick))]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(holds(&path, |name| matches!(name, FileName::Hour { .. })));
    path
}

/// The highest Surge read under `measure` in the wall seconds `seconds` of the recording at
/// `path`, of a read at `level`.
fn surge_high(path: &Path, seconds: Range<u64>, level: Level, measure: usize) -> Option<High> {
    surge_high_by(&mut Reader::new(), path, seconds, (level, measure))
}

/// The same through `reader`, which may have kept the files of a read before it.
fn surge_high_by(
    reader: &mut Reader,
    path: &Path,
    seconds: Range<u64>,
    (level, measure): (Level, usize),
) -> Option<High> {
    let mut points = Points::with_apps(&[], &[measure]);
    reader
        .read_at(path, seconds.clone(), level, &mut points)
        .unwrap();
    let highs = points.app_highs_in(measure, &[bundle(SURGE)], seconds);
    highs.unwrap()[0].map(|surge| surge.high)
}

#[test]
fn an_app_s_highest_second_is_named_from_an_hour_file_and_the_minutes_beside_it() {
    // Goal: an App's highest second stays findable where a read takes spans, by the tick that read
    // it, whichever file keeps it (docs/recording-format.md, Retention).
    // Method: record Surge at 100 MB but for a second at 800 MB in the hour that ends and one at
    // 700 MB in the hour after, and ask for the first hour, both and the second at each level.
    let scratch = Scratch::new("read-highs-hour");
    let path = recorded(&scratch, (RESIDENT_BYTES, 500 << 20), |tick| match tick {
        76 => 800 << 20,
        150 => 700 << 20,
        _ => 100 << 20,
    });
    let (hour, after) = (MORNING..MORNING + HOUR, MORNING + HOUR..FIRST + SECONDS);
    let both = hour.start..after.end;

    let highs = [hour, both, after].map(|seconds| {
        [Level::Second, Level::TenSeconds, Level::Minute]
            .map(|level| surge_high(&path, seconds.clone(), level, MEMORY))
    });

    let highest = |megabytes: u32, tick| {
        let (value, name) = (f64::from(megabytes << 20), named(tick));
        [Some(High { value, name }); 3]
    };
    assert_eq!(
        highs,
        [highest(800, 76), highest(800, 76), highest(700, 150)]
    );
}

#[test]
fn the_earliest_of_two_seconds_an_app_read_as_much_in_is_its_highest() {
    // Goal: ties break one way in every read, so a page names the same second each time it asks
    // (docs/recording-format.md, What a summary keeps).
    // Method: record Surge on two cores in one second of the hour that ends and one of the hour
    // after, and on half a core in the rest.
    let scratch = Scratch::new("read-highs-tie");
    let path = recorded(&scratch, (USER_NS, 0), |tick| match tick {
        90 | 150 => 2_000_000_000,
        _ => 500_000_000,
    });

    let high = surge_high(&path, MORNING..FIRST + SECONDS, Level::Minute, CPU);

    let (value, name) = (2e9, named(90));
    assert_eq!(high, Some(High { value, name }));
}

#[test]
fn an_hour_kept_from_a_finer_read_still_names_an_app_s_highest_second() {
    // Goal: a page that zooms out reads an hour's file once, and the highest second is named in
    // the wider spans it folds the kept ones into.
    // Method: record one second of Surge above the rest in the hour that ends, and ask one reader
    // at the minute level and then at each wider one.
    let scratch = Scratch::new("read-highs-kept");
    let path = recorded(&scratch, (RESIDENT_BYTES, 0), |tick| {
        if tick == 76 { 800 << 20 } else { 100 << 20 }
    });
    let mut reader = Reader::new();

    let ticks = [Level::Minute, Level::TenMinutes, Level::Hour].map(|level| {
        let high = surge_high_by(&mut reader, &path, MORNING..MORNING + HOUR, (level, MEMORY));
        high.map(|high| high.name)
    });

    assert_eq!(ticks, [Some(named(76)); 3]);
}

#[test]
fn a_program_every_app_may_run_has_no_highest_among_their_sums() {
    // Goal: the highest second of a program is never made of what each App's process group read,
    // whose highest seconds differ, while one App's own group has its own.
    // Method: record both Apps, and ask for the highest of Surge's program over every App and
    // within Surge.
    let scratch = Scratch::new("read-highs-programs");
    let path = recorded(&scratch, (USER_NS, 1_000_000_000), |_| 500_000_000);
    let (seconds, program) = (
        MORNING..FIRST + SECONDS,
        (KeyKind::Executable, b"surge".to_vec()),
    );
    let of_every_app = Question::new(By::Executable, &[CPU]).biggest();
    let of_surge = Question::new(By::Executable, &[CPU]).of_app(bundle(SURGE));

    let known = [&of_every_app, &of_surge].map(|question| {
        let mut points = Points::new(&[]).asking(question.clone());
        let level = Level::TenSeconds;
        Reader::new()
            .read_at(&path, seconds.clone(), level, &mut points)
            .unwrap();
        let owners = [program.clone(), bundle(STEADY)];
        let highs = points.highs_in(question, CPU, &owners, seconds.clone());
        highs.unwrap().into_iter().map(|high| high.is_some())
    });

    assert_eq!(
        known.map(Vec::from_iter),
        [vec![false, false], vec![true, false]]
    );
}
