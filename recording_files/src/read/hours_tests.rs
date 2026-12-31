use std::ops::Range;
use std::path::Path;

use model::programs::Program;

use super::apps_tests::{
    CPU, MEMORY, MINUTE, MORNING, Ran, STEADY, SURGE, holds, programs_run, two_apps,
};
use super::gaps_tests::{column_damaged, file_named, minute_file_of, seal_retaining_opens};
use super::open_cache::POINT_BYTES_MAX;
use super::plan::Plan;
use super::retention_tests::retention_saved;
use super::{
    By, Evidence, High, OwnerHigh, OwnerLine, OwnerReading, Points, Question, RankedOwners, Reader,
    Stretch,
};
use crate::ReadError;
use crate::apps::KeyKind;
use crate::directory::Directory;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::lines::Line;
use crate::machine::code;
use crate::minute::{MINUTE_MAGIC, ids};
use crate::names::FileName;
use crate::period::{Period, ids as period_ids};
use crate::second::{RESIDENT_BYTES, Second, USER_NS};

const HOUR: u64 = 60 * MINUTE;
const LINE: Line = Line::MemoryWired;
/// The hour the tests record and the one after it, which a read of both does not end with.
const RANGE: Range<u64> = MORNING..MORNING + 2 * HOUR;
/// A range that ends with that hour.
const LAST: Range<u64> = MORNING..MORNING + HOUR;
/// The run that reads the hour's first minutes, whose name sorts after that of the run after it.
const FIRST_RUN: [u8; 16] = [7; 16];
const SECOND_RUN: [u8; 16] = [2; 16];

/// Appends the seconds of `ticks`, each of `programs`, which read CPU time and memory, and of the
/// Mac's wired memory, which climbs with the tick.
pub(super) fn record<const PROGRAMS: usize>(
    process: &mut Process,
    mac: &mut Mac,
    (ticks, program): (Range<u64>, fn(u32) -> Program<'static>),
    ran: impl Fn(u64) -> [Ran; PROGRAMS],
) {
    let mut second = Second::new();
    for tick in ticks {
        second_at(&mut second, mac, tick, 0);
        second.machine[0].series.reading = code("memory_wired_bytes");
        second.machine[0].value = i64::try_from(tick % 700).unwrap();
        programs_run(&mut second, &[USER_NS, RESIDENT_BYTES], ran(tick));
        assert_eq!(process.appender.append(&second, program), Outcome::Written);
        mac.wait(1);
    }
}

/// Records twenty minutes of the hour that starts at `hour` at `path`, over three spans of ten
/// minutes and two runs, whose Surge runs in a third of the seconds, and seals them. Both runs
/// read Surge's highest.
pub(super) fn twenty_minutes_recorded(path: &Path, hour: u64) {
    let mut mac = Mac::booted_at(hour + 3 * MINUTE);
    for run in [FIRST_RUN, SECOND_RUN] {
        let mut process = Process::start(path, &mac, run, &mut no_steps).unwrap();
        record(
            &mut process,
            &mut mac,
            (0..10 * MINUTE, two_apps),
            steady_and_surge,
        );
        process.appender.close();
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        mac.wait(5);
    }
}

/// What Steady and Surge do in second `tick` of a run.
fn steady_and_surge(tick: u64) -> [Ran; 2] {
    let surge = match tick {
        401 => Ran::Using(SECOND_NS),
        _ if tick.is_multiple_of(3) => Ran::Using(tick * 1_000_000),
        _ => Ran::Not,
    };
    [Ran::Using(300_000_000), surge]
}

/// Records one more minute into the hour at `path`, twenty minutes after the others.
fn late_minute_recorded(path: &Path) {
    minute_recorded(path, 40);
}

/// Records minute `minute` of the hour at `path`, by a run of its own.
fn minute_recorded(path: &Path, minute: u8) {
    let mut mac = Mac::booted_at(MORNING + u64::from(minute) * MINUTE);
    let mut process = Process::start(path, &mac, [minute; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, (0..MINUTE, two_apps), |_| {
        [Ran::Using(1), Ran::Not]
    });
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
}

/// Writes the file of the hour the recording at `path` holds the minutes of.
pub(super) fn hour_built(path: &Path) {
    let mac = Mac::booted_at(MORNING + 2 * HOUR);
    let mut process = Process::start(path, &mac, [9; 16], &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(holds(path, |name| matches!(name, FileName::Hour { .. })));
}

/// The one hour file at `path`.
pub(super) fn hour_file(path: &Path) -> std::path::PathBuf {
    file_named(path, |name| matches!(name, FileName::Hour { .. }))
}

fn read(reader: &mut Reader, path: &Path, level: Level) -> Points {
    let mut points = Points::with_apps(&[LINE], &[CPU, MEMORY]);
    reader.read_at(path, RANGE, level, &mut points).unwrap();
    points
}

/// The bundles of Steady and Surge.
fn bundles() -> [(KeyKind, Vec<u8>); 2] {
    [STEADY, SURGE].map(|path| (KeyKind::Bundle, path.as_bytes().to_vec()))
}

/// What a chart draws of the Mac in each point.
type Drawn = Vec<(Option<f64>, Option<High>, Evidence, u64)>;
/// What a page says of the Apps under a measure: what each read, the most first, its highest
/// second, and what they read together in each point.
type Apps = (
    Vec<(Vec<u8>, OwnerReading)>,
    [Evidence; 2],
    Vec<Option<OwnerHigh>>,
    Vec<Evidence>,
);

/// All that `points` tell.
fn told(points: &Points) -> (Drawn, Vec<Apps>) {
    let drawn = (0..points.count()).map(|index| {
        (
            points.value(index, LINE),
            points.high(index, LINE),
            points.evidence(index, LINE),
            points.ticks(index),
        )
    });
    let apps = [CPU, MEMORY].map(|measure| {
        let ranked = points.ranked_apps(measure).unwrap();
        let others = points.app_points(measure, &bundles()[..1]).unwrap();
        let owners = ranked.ranked().iter();
        (
            owners
                .map(|owner| (owner.key.clone(), ranked.reading(owner)))
                .collect(),
            [ranked.evidence(), ranked.losses()],
            points.app_highs_in(measure, &bundles(), RANGE).unwrap(),
            (0..points.count())
                .map(|index| others.evidence(index, OwnerLine::Other))
                .collect(),
        )
    });
    (drawn.collect(), apps.into())
}

/// What each App read under each measure.
fn app_readings(points: &Points) -> Vec<Vec<(Vec<u8>, OwnerReading)>> {
    let apps = told(points).1.into_iter();
    apps.map(|(readings, ..)| readings).collect()
}

/// How many readings of CPU time the processes of the recording at `path` have, asked beside the
/// Apps under `measures`.
fn processes_measured(reader: &mut Reader, path: &Path, level: Level, measures: &[usize]) -> u64 {
    let processes = Question::new(By::Process, &[CPU]);
    let apps = match measures {
        [] => Points::new(&[]),
        _ => Points::with_apps(&[], measures),
    };
    let mut points = apps.asking(processes.clone());
    reader.read_at(path, RANGE, level, &mut points).unwrap();
    let ranked = points.ranked(&processes, CPU).unwrap();
    let read = ranked.ranked().iter().map(|owner| ranked.reading(owner));
    read.map(|reading| reading.evidence.measured).sum()
}

#[test]
fn a_range_of_whole_minutes_and_the_seconds_at_its_ends_ranks_as_its_seconds_do() {
    // Goal: a table of a long range, which is read in minutes, says the same as every second of it
    // would, though the range begins and ends within a minute.
    // Method: rank the minutes and the ends of a range together, and the range read in seconds.
    let scratch = Scratch::new("hours-ends");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let range = MORNING + 4 * MINUTE + 25..MORNING + 17 * MINUTE + 10;
    let whole = MORNING + 5 * MINUTE..MORNING + 17 * MINUTE;
    let mut reader = Reader::new();
    let minutes = read(&mut reader, &path, Level::Minute);
    let ends = [range.start..whole.start, whole.end..range.end].map(|seconds| {
        let mut points = minutes.asking_alike();
        reader.read_seconds(&path, seconds, &mut points).unwrap();
        points
    });
    let mut seconds = minutes.asking_alike();
    reader
        .read_seconds(&path, range.clone(), &mut seconds)
        .unwrap();

    for measure in [CPU, MEMORY] {
        let apps = minutes.question(By::App).unwrap();
        let mut stretches = vec![Stretch {
            points: &minutes,
            seconds: whole.clone(),
        }];
        stretches.extend(ends.iter().map(|points| Stretch {
            points,
            seconds: range.clone(),
        }));
        let together = RankedOwners::over(apps, measure, &stretches).unwrap();
        let exact = seconds.ranked_apps(measure).unwrap();

        assert_eq!(together.seconds(), exact.seconds());
        assert_eq!(together.elapsed_ns(), exact.elapsed_ns());
        let read = |ranked: &RankedOwners| -> Vec<_> {
            let owners = ranked.ranked().iter();
            let read = owners.map(|owner| (owner.key.clone(), ranked.reading(owner)));
            read.collect()
        };
        assert_eq!(read(&together), read(&exact));
        assert_eq!(read(&together).len(), 2);
    }
}

#[test]
fn the_minutes_of_an_hour_without_a_file_read_as_its_file_does() {
    // Goal: a long range says the same of an hour before its file is written as after, such as in
    // the minutes after an update, which writes every hour's file again.
    // Method: read twenty minutes of two runs by ten minutes and by the hour, twice by one reader,
    // then write the hour's file and compare.
    let scratch = Scratch::new("hours-same");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let levels = [Level::TenMinutes, Level::Hour];
    let mut reader = Reader::new();
    let before = levels.map(|level| told(&read(&mut reader, &path, level)));
    let opened = reader.files_read();
    let again = levels.map(|level| told(&read(&mut reader, &path, level)));

    hour_built(&path);
    let after = levels.map(|level| told(&read(&mut Reader::new(), &path, level)));

    assert_eq!(before[0].0.len(), 3);
    assert_eq!(before, after);
    assert_eq!(again, after);
    // Reading by the hour took what the read by ten minutes kept, and only a finer one after it
    // had to read the minutes again.
    assert_eq!((opened, reader.files_read()), (21, 42));
}

#[test]
fn an_hours_measures_read_the_same_on_several_threads_as_on_one() {
    // Goal: which thread decodes a measure never changes what a page says of it, and an hour whose
    // file lost one measure still reads from its minutes.
    // Method: read an hour's file under two measures on one thread and on two, then damage what it
    // says of the Apps' memory and do so again.
    let scratch = Scratch::new("hours-measures");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    hour_built(&path);
    let on = |decode_threads: usize| {
        let mut reader = Reader {
            decode_threads,
            ..Reader::new()
        };
        let read = told(&read(&mut reader, &path, Level::TenSeconds));
        (read, reader.files_read())
    };
    let whole = on(1);

    assert_eq!(on(2), whole);

    // An App of one program has no row of its own beside that of its one group.
    let memory = period_ids::owner(Level::TenSeconds, true, MEMORY, 0);
    column_damaged(&hour_file(&path), Period::Hour.magic(), memory);
    let damaged = on(1);
    assert_eq!(on(2), damaged);
    assert_eq!((whole.1, damaged.1), (1, 22));
    assert_eq!(damaged.0, whole.0);
}

#[test]
fn a_busy_day_of_minutes_takes_no_more_room_than_a_read_may() {
    // Goal: a day whose hours have no file yet, as after an update, reads on a Mac that runs
    // hundreds of Apps in a minute, rather than ask for a shorter range.
    // Method: hold what nearly an hour of six hundred Apps under four measures takes to an hour's
    // share of a day.
    let scratch = Scratch::new("hours-room");
    let path = recording_path(&scratch.0);
    busy_hour_recorded(&path);
    assert!(!holds(&path, |name| matches!(name, FileName::Hour { .. })));

    let charged = busy_hour_charged(&path, &RANGE, Level::TenMinutes);

    assert!(charged <= POINT_BYTES_MAX / 24, "{charged} bytes an hour");
}

#[test]
fn the_last_hour_of_a_range_takes_little_room_as_it_ends() {
    // Goal: a day that follows the Mac reads as well late in an hour as at its start, rather than
    // ask for a shorter range once the hour's minutes pile up.
    // Method: hold what nearly an hour of six hundred Apps takes as the range's last to an hour's
    // share of a day.
    let scratch = Scratch::new("hours-room-last");
    let path = recording_path(&scratch.0);
    busy_hour_recorded(&path);

    for level in [Level::TenMinutes, Level::Hour] {
        let charged = busy_hour_charged(&path, &LAST, level);

        assert!(
            charged <= POINT_BYTES_MAX / 24,
            "{charged} bytes at {level:?}"
        );
    }
}

/// The bytes a read of `range` at `level` charges for the hour `busy_hour_recorded` left at `path`.
fn busy_hour_charged(path: &Path, range: &Range<u64>, level: Level) -> usize {
    let root = Directory::open(path).unwrap();
    let plan = Plan::new(range, level, 0);
    let mut points = Points::with_apps(&[LINE], &[CPU, MEMORY, 2, 3]);
    points.clear(level, range);
    let mut left = POINT_BYTES_MAX;

    Reader::new()
        .read_summaries(&root, &plan, &mut points, &mut left)
        .unwrap();

    assert_eq!(points.ranked_apps(CPU).unwrap().ranked().len(), MANY_APPS);
    POINT_BYTES_MAX - left
}

#[test]
fn a_minute_that_does_not_read_whole_leaves_the_rest_of_its_hour_as_they_were() {
    // Goal: one damaged file costs a long range its own readings and no more.
    // Method: damage the wired memory of one of twenty minutes, read by ten minutes twice, and
    // count what is left and the files opened.
    let scratch = Scratch::new("hours-damaged");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let whole = read(&mut Reader::new(), &path, Level::TenMinutes);
    let minute = minute_file_of(&path, MORNING / 60 + 8);
    let wired = ids::machine(code("memory_wired_bytes"));
    column_damaged(&minute, MINUTE_MAGIC, wired);
    let mut reader = Reader::new();

    let once = read(&mut reader, &path, Level::TenMinutes);
    let opened = reader.files_read();
    let twice = read(&mut reader, &path, Level::TenMinutes);

    assert_eq!(whole.evidence(0, LINE).measured, 6 * 60);
    assert_eq!(once.evidence(0, LINE).measured, 5 * 60);
    assert_eq!(told(&twice), told(&once));
    assert_eq!(app_readings(&once), app_readings(&whole));
    assert_eq!(reader.files_read(), opened);
}

#[test]
fn a_minute_sealed_into_an_hour_already_read_counts() {
    // Goal: a reader that keeps an hour's minutes added up takes in one that comes late, as where
    // the Mac's clock was set back.
    // Method: read the hour, record one more minute into it, and compare with a new reader.
    let scratch = Scratch::new("hours-late");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let mut reader = Reader::new();
    let before = told(&read(&mut reader, &path, Level::TenMinutes));
    late_minute_recorded(&path);

    let after = told(&read(&mut reader, &path, Level::TenMinutes));

    assert_eq!(before.0.len() + 1, after.0.len());
    let new = told(&read(&mut Reader::new(), &path, Level::TenMinutes));
    assert_eq!(after, new);
}

#[test]
fn a_damaged_minute_of_an_hour_is_read_from_its_open_file() {
    // Goal: adding an hour's minutes up never hides that one of them lost what its open file,
    // which a crash left, still holds.
    // Method: seal five minutes and put their open files back, damage what one says of the Mac,
    // and of its Apps, and compare with the read before.
    let wired = ids::machine(code("memory_wired_bytes"));
    for (label, damaged) in [("mac", wired), ("apps", ids::group_sums(CPU))] {
        let scratch = Scratch::new(&format!("hours-open-{label}"));
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(MORNING + 3 * MINUTE);
        let mut process = Process::start(&path, &mac, FIRST_RUN, &mut no_steps).unwrap();
        record(
            &mut process,
            &mut mac,
            (0..5 * MINUTE, two_apps),
            steady_and_surge,
        );
        process.appender.close();
        seal_retaining_opens(&path, &mac, &mut process);
        let before = read(&mut Reader::new(), &path, Level::TenMinutes);
        let minute = minute_file_of(&path, MORNING / 60 + 6);
        column_damaged(&minute, MINUTE_MAGIC, damaged);

        let after = read(&mut Reader::new(), &path, Level::TenMinutes);

        assert_eq!(told(&after).0, told(&before).0);
        assert_eq!(app_readings(&after), app_readings(&before));
        assert!(!after.incomplete());
    }
}

#[test]
fn an_hour_added_up_lets_go_of_what_the_period_does() {
    // Goal: what a reader keeps of an hour never shows a second the retention period has cut, nor
    // counts a process of the minute it cuts twice, and the cut costs it one minute's file at each
    // read rather than the hour's.
    // Method: read an hour, shorten the period to end within its sixth minute, and compare the Apps
    // and the processes with those of its single seconds. Then let a second pass and do so again.
    let scratch = Scratch::new("hours-expiry");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let mut reader = Reader::new();
    let before = read(&mut reader, &path, Level::TenMinutes);
    let mut last = app_readings(&before);

    for (second, files) in [(30, None), (31, Some(1))] {
        retention_saved(&path, b"600", MORNING + 18 * MINUTE + second);
        let opened = reader.files_read();
        let after = app_readings(&read(&mut reader, &path, Level::TenMinutes));

        assert!(files.is_none_or(|files| reader.files_read() - opened == files));
        let seconds = read(&mut Reader::new(), &path, Level::Second);
        assert_eq!(after, app_readings(&seconds));
        assert_ne!(after, last);
        let processes = |level| processes_measured(&mut Reader::new(), &path, level, &[]);
        assert_eq!(processes(Level::TenMinutes), processes(Level::Second));
        last = after;
    }
}

#[test]
fn a_minute_put_in_place_of_another_counts_for_it() {
    // Goal: a reader that keeps an hour added up notices that a minute's file is another one.
    // Method: read the hour, put a damaged copy in the place of one minute, and compare with a
    // new reader.
    let scratch = Scratch::new("hours-replaced");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let mut reader = Reader::new();
    let before = told(&read(&mut reader, &path, Level::TenMinutes));
    let minute = minute_file_of(&path, MORNING / 60 + 8);
    let copy = scratch.0.join("copy");
    std::fs::copy(&minute, &copy).unwrap();
    column_damaged(&copy, MINUTE_MAGIC, ids::group_sums(CPU));
    std::fs::rename(&copy, &minute).unwrap();

    let after = told(&read(&mut reader, &path, Level::TenMinutes));

    assert_ne!(after, before);
    let new = told(&read(&mut Reader::new(), &path, Level::TenMinutes));
    assert_eq!(after, new);
}

#[test]
fn a_question_that_joins_counts_the_minutes_that_came_meanwhile() {
    // Goal: what a reader kept of an hour's processes is not taken for those of an hour that has
    // one more minute.
    // Method: ask for the processes, record another minute, and ask for them with the Apps.
    let scratch = Scratch::new("hours-question");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let mut reader = Reader::new();
    let before = processes_measured(&mut reader, &path, Level::TenMinutes, &[]);
    late_minute_recorded(&path);

    let after = processes_measured(&mut reader, &path, Level::TenMinutes, &[CPU]);

    // A run's first second has nothing before it.
    assert_eq!(after, before + 59);
}

#[test]
fn an_hour_kept_answers_only_what_its_read_asked() {
    // Goal: what a reader kept of an hour is not taken for the answer to a wider question.
    // Method: read the CPU time of the spans of ten minutes with a minute in them, then the memory
    // too with the empty one before them, and compare with a new reader. Then do the same for the
    // processes.
    let scratch = Scratch::new("hours-wider");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING + 10 * MINUTE);
    let first = MORNING + 10 * MINUTE..RANGE.end;
    let mut reader = Reader::new();
    let mut points = Points::with_apps(&[LINE], &[CPU]);
    reader
        .read_at(&path, first.clone(), Level::TenMinutes, &mut points)
        .unwrap();

    let after = told(&read(&mut reader, &path, Level::TenMinutes));

    let new = told(&read(&mut Reader::new(), &path, Level::TenMinutes));
    assert_eq!(after, new);

    let mut reader = Reader::new();
    let mut points = Points::new(&[]).asking(Question::new(By::Process, &[CPU]));
    reader
        .read_at(&path, first, Level::TenMinutes, &mut points)
        .unwrap();
    let after = processes_measured(&mut reader, &path, Level::TenMinutes, &[]);
    let new = processes_measured(&mut Reader::new(), &path, Level::TenMinutes, &[]);
    assert_eq!(after, new);
}

#[test]
fn the_others_of_an_hour_without_a_file_count_every_app_left_out() {
    // Goal: a graph that draws a few Apps apart gives the rest their whole share.
    // Method: ask for Steady apart, and compare the others with what Surge reads in each point.
    let scratch = Scratch::new("hours-others");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let [steady, surge] = bundles();
    let question = Question::new(By::App, &[CPU]).apart(std::slice::from_ref(&steady));
    let mut points = Points::with_apps(&[], &[CPU]).asking(question.clone());

    Reader::new()
        .read_at(&path, RANGE, Level::TenMinutes, &mut points)
        .unwrap();

    let others = points.owner_points(&question, CPU, &[steady]).unwrap();
    let apart = points.app_points(CPU, &[surge]).unwrap();
    for index in 0..points.count() {
        let read = apart.value(index, OwnerLine::Drawn(0));
        assert!(read.is_some_and(|read| read > 0.0));
        assert_eq!(others.value(index, OwnerLine::Other), read);
    }
}

#[test]
fn the_last_hour_of_a_range_reads_a_minute_that_came_and_ten_that_ended() {
    // Goal: a page that follows the Mac opens the file of each new minute alone, but once every ten
    // minutes, when it adds up the ten that ended, and never the hour again.
    // Method: read an hour that the range ends with, record three more minutes, the second in a
    // later ten, and count the files each read opens.
    let scratch = Scratch::new("hours-last");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let mut reader = Reader::new();
    let mut opened = || {
        let before = reader.files_read();
        let mut points = Points::with_apps(&[LINE], &[CPU]);
        reader
            .read_at(&path, LAST, Level::TenMinutes, &mut points)
            .unwrap();
        reader.files_read() - before
    };

    let first = opened();
    let after = [28, 40, 41].map(|minute| {
        minute_recorded(&path, minute);
        opened()
    });

    // The ten that ended holds the last five minutes of the twenty and the first one after them.
    assert_eq!((first, after), (21, [1, 1 + 6, 1]));
}

#[test]
fn a_range_that_goes_past_an_hour_or_back_into_it_counts_it_once() {
    // Goal: what a reader keeps of an hour's tens is not taken for the hour, nor the hour for one
    // of its tens, so a range that moves on counts every second once.
    // Method: read a range that ends with the hour, one that ends after it and the first again with
    // one reader, and compare each with a new reader.
    let scratch = Scratch::new("hours-moved");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    minute_recorded(&path, 40);
    for level in [Level::TenMinutes, Level::Hour] {
        let read = |reader: &mut Reader, range: Range<u64>| {
            let mut points = Points::with_apps(&[LINE], &[CPU, MEMORY]);
            reader.read_at(&path, range, level, &mut points).unwrap();
            told(&points)
        };
        let mut reader = Reader::new();

        for range in [LAST, RANGE, LAST] {
            let moved = read(&mut reader, range.clone());

            assert_eq!(moved, read(&mut Reader::new(), range));
        }
    }
}

#[test]
fn a_read_past_its_memory_stops_at_the_hour_that_passed_it() {
    // Goal: a range too large for its memory answers soon that it is, and does not read the rest.
    // Method: read two hours of minutes on one thread with no room, and count the files.
    let scratch = Scratch::new("hours-refused");
    let path = recording_path(&scratch.0);
    for hour in [MORNING, MORNING + HOUR] {
        twenty_minutes_recorded(&path, hour);
    }
    let root = Directory::open(&path).unwrap();
    let range = MORNING..MORNING + 3 * HOUR;
    let plan = Plan::new(&range, Level::TenMinutes, 0);
    let mut points = Points::with_apps(&[LINE], &[CPU]);
    points.clear(Level::TenMinutes, &range);
    std::fs::remove_file(hour_file(&path)).unwrap();
    let mut reader = Reader::on_one_thread();

    let read = reader.read_summaries(&root, &plan, &mut points, &mut 1);

    let past_memory = ReadError::Unreadable(std::io::ErrorKind::OutOfMemory);
    assert_eq!(read, Err(past_memory));
    assert_eq!(reader.files_read(), 21);
}

/// Records nearly an hour at `path` in which six hundred Apps each run in one second a minute, and
/// seals its minutes.
pub(super) fn busy_hour_recorded(path: &Path) {
    let mut mac = Mac::booted_at(MORNING - MINUTE);
    let mut process = Process::start(path, &mac, FIRST_RUN, &mut no_steps).unwrap();
    record(
        &mut process,
        &mut mac,
        (0..58 * MINUTE, many_apps),
        |tick| {
            std::array::from_fn::<_, MANY_APPS, _>(|program| {
                let turn = u64::try_from(program).unwrap() % MINUTE;
                if turn == tick % MINUTE {
                    Ran::Using(SECOND_NS + tick)
                } else {
                    Ran::Not
                }
            })
        },
    );
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
}

/// The programs of `many_apps`.
const MANY_APPS: usize = 600;

/// Program `program` runs an executable of its own outside any bundle, so it is an App of its own.
pub(super) fn many_apps(program: u32) -> Program<'static> {
    static NAMES: std::sync::LazyLock<Vec<Vec<u8>>> = std::sync::LazyLock::new(|| {
        (0..MANY_APPS)
            .map(|program| format!("many-{program}").into_bytes())
            .collect()
    });
    Program {
        executable_name: &NAMES[usize::try_from(program).unwrap()],
        app_path: None,
    }
}
