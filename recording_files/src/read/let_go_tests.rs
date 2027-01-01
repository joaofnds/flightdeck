//! What a chart draws of hours whose minutes the recording let go of, under a period longer than
//! the day it keeps every second for (docs/recording-format.md, Retention).
use std::ops::Range;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::gaps_tests::{appended_run, file_named, spans_drawn};
use super::retention_tests::retention_saved;
use super::tests::levels_facts;
use super::{By, Points, Question, Reader};
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, extension, files, period_set, recording_path};
use crate::lifecycle::no_steps;
use crate::lines::Line;
use crate::names::{FileName, name_parse};

const MINUTE: u64 = 60;
const HOUR: u64 = 3_600;
const DAY: u64 = 86_400;
/// 2026-12-01 at 10:58 UTC, from which a run reads two minutes and a half.
const START: u64 = 1_796_119_200 + 58 * MINUTE;
/// The hour the run started in.
const RANGE: Range<u64> = START - 58 * MINUTE..START + 2 * MINUTE;
const LINES: [Line; 2] = [Line::CpuBusy, Line::MemoryWired];

/// A recording under a period of a week, in `directory`, whose hours have their files, and its
/// Mac and its run.
fn recorded(directory: &Path) -> (PathBuf, Mac, Process) {
    let (path, mut mac, mut process) = appended_run(directory, START, 150);
    period_set(&path, 7 * DAY);
    process.appender.close();
    mac.wait(HOUR);
    passes(&mut process, &mac, 3);
    (path, mac, process)
}

fn passes(process: &mut Process, mac: &Mac, count: u32) {
    for _pass in 0..count {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
}

/// How many minute files the recording at `path` has.
fn minutes(path: &Path) -> usize {
    let names = files(path);
    let minute = |(_, name): &&(String, String)| extension(name) == "minute";
    names.iter().filter(minute).count()
}

fn read(path: &Path, level: Level, range: Range<u64>) -> Points {
    let mut points = Points::new(&LINES);
    let mut reader = Reader::new();
    reader.read_at(path, range, level, &mut points).unwrap();
    points
}

/// The first wall second of each point that reads wired memory.
fn seconds_drawn(points: &Points) -> Vec<u64> {
    (0..points.count())
        .filter(|&index| points.value(index, Line::MemoryWired).is_some())
        .map(|index| points.wall_second(index))
        .collect()
}

#[test]
fn an_hour_draws_the_same_spans_once_its_minutes_are_let_go() {
    // Goal: past its first day a chart loses the single seconds alone.
    // Method: read an hour at each level of its spans, let a day pass and read it again, then ask
    // for its seconds.
    let scratch = Scratch::new("let-go");
    let (path, mut mac, mut process) = recorded(&scratch.0);
    let kept = minutes(&path);
    let levels = [Level::TenSeconds, Level::Minute, Level::Hour];
    let before = levels.map(|level| spans_drawn(&read(&path, level, RANGE), &LINES));

    mac.wait(DAY);
    passes(&mut process, &mac, 1);

    assert_eq!((kept, minutes(&path)), (3, 0));
    for (level, before) in levels.into_iter().zip(before) {
        let points = read(&path, level, RANGE);
        assert_eq!(spans_drawn(&points, &LINES), before);
        assert!(!points.incomplete(), "{level:?}");
    }
    let seconds = read(&path, Level::Second, RANGE);
    assert_eq!(seconds.count(), 0);
    assert_eq!(seconds.let_go_until(&RANGE), Some(START + 2 * MINUTE));
    assert_eq!(seconds.let_go_until(&(RANGE.start..START)), None);
}

#[test]
fn seconds_let_go_leave_the_spans_read_for_them_in_place() {
    // Goal: a page that steps along a day past decodes the file of an hour once. It asks for a
    // second first, since only the answer says that the recording let go of it, and that opens the
    // file for the names of the minutes it was made from.
    // Method: let the seconds of an hour go, and read one second and the span that holds it, then
    // the next second and its span, with one reader.
    let scratch = Scratch::new("let-go-kept");
    let (path, mut mac, mut process) = recorded(&scratch.0);
    mac.wait(DAY);
    passes(&mut process, &mac, 1);
    let mut reader = Reader::new();
    let mut read = |second: u64| {
        let mut points = Points::new(&LINES);
        let seconds = second..second + 1;
        (reader.read_seconds(&path, seconds, &mut points)).unwrap();
        let let_go = points.let_go_until(&(second..second + 1)).is_some();
        let spans = START..START + 10;
        (reader.read_at(&path, spans, Level::TenSeconds, &mut points)).unwrap();
        (let_go, points.count(), reader.files_read())
    };

    let first = read(START);
    let next = read(START + 1);

    assert_eq!((first, next), ((true, 1, 2), (true, 1, 2)));
}

#[test]
fn a_question_about_single_processes_says_that_their_minutes_were_let_go() {
    // Goal: a page can say that a day past keeps no single process, rather than that none ran.
    // Method: ask for the processes and for the lines of an hour's spans before and after its
    // minutes go.
    let scratch = Scratch::new("let-go-processes");
    let (path, mut mac, mut process) = recorded(&scratch.0);
    let let_go = || {
        let processes = Points::new(&[]).asking(Question::new(By::Process, &[0]));
        [processes, Points::new(&LINES)].map(|mut points| {
            let mut reader = Reader::new();
            reader
                .read_at(&path, RANGE, Level::TenSeconds, &mut points)
                .unwrap();
            points.let_go_until(&RANGE).is_some()
        })
    };

    let before = let_go();
    mac.wait(DAY);
    passes(&mut process, &mac, 1);

    assert_eq!(before, [false, false]);
    assert_eq!(let_go(), [true, false]);
}

#[test]
fn a_day_and_its_hours_tell_what_the_mac_is_once_its_minutes_are_let_go() {
    // Goal: a chart of a day past names its cores and its Mac as one of today does.
    // Method: record a run whose facts name the chip's levels, let its hours and its day get their
    // files and their minutes go, and ask an hour's spans and a day's for the levels.
    let scratch = Scratch::new("let-go-facts");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START);
    let facts = levels_facts(b"Super", b"Performance");
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps).unwrap();
    period_set(&path, 7 * DAY);
    let mut second = crate::second::Second::new();
    for tick in 0..150 {
        super::tests::cpu_second_at(&mut second, &mac, tick);
        second.machine.push(super::gaps_tests::wired(tick));
        process.append(&second);
        mac.wait(1);
    }
    process.appender.close();
    mac.wait(2 * DAY);
    passes(&mut process, &mac, 4);
    let names = |level| {
        let points = read(&path, level, RANGE);
        let levels = points.levels().into_iter().flatten();
        levels.map(|level| level.name.clone()).collect::<Vec<_>>()
    };

    let told = ["Super", "Performance"];
    assert_eq!(minutes(&path), 0);
    assert_eq!(names(Level::TenSeconds), told, "an hour file");
    assert_eq!(names(Level::Hour), told, "a day file");
}

#[test]
fn an_hour_the_period_cuts_is_drawn_until_its_newest_reading_has_passed() {
    // Goal: a chart of the whole period has no hole at its far end.
    // Method: let an hour's minutes go, then read it with the period's end inside it and past it.
    let scratch = Scratch::new("let-go-cut");
    let (path, mut mac, mut process) = recorded(&scratch.0);
    mac.wait(DAY);
    passes(&mut process, &mac, 1);
    let file = file_named(&path, |name| match name {
        FileName::Hour { wall_hour, .. } => *wall_hour == START / HOUR,
        _ => false,
    });
    let date = file.parent().unwrap().file_name().unwrap();
    let name = name_parse(
        date.to_str().unwrap(),
        file.file_name().unwrap().to_str().unwrap(),
    );
    let Ok(FileName::Hour { stamp, .. }) = name else {
        unreachable!("the file named is an hour's");
    };

    retention_saved(&path, b"172800", stamp + 2 * DAY - 30);
    let cut = read(&path, Level::Minute, RANGE);
    retention_saved(&path, b"172800", stamp + 2 * DAY + 1);
    let past = read(&path, Level::Minute, RANGE);

    assert_eq!(seconds_drawn(&cut), [START, START + MINUTE]);
    assert_eq!(seconds_drawn(&past), []);
}

/// A recording under a period of a day, in `directory`, whose first hour that period let go of
/// after the day's file was made from it.
fn first_hour_let_go(directory: &Path) -> (PathBuf, Mac, Process) {
    let (path, mut mac, mut process) = appended_run(directory, START, 150);
    period_set(&path, DAY);
    process.appender.close();
    mac.wait(14 * HOUR);
    passes(&mut process, &mac, 4);
    // The hour's newest reading passes the period, and the next hour's does not.
    mac.wait(10 * HOUR - 15);
    passes(&mut process, &mac, 1);
    (path, mac, process)
}

#[test]
fn a_longer_period_brings_back_no_hour_the_shorter_one_let_go_of() {
    // Goal: a chart of a week starts where a chart of an hour does, since neither can show a
    // reading the recording deleted.
    // Method: have a day's file made, let go of the day's first hour, keep readings for a week,
    // and read both hours at every level a day's file answers and at one it does not.
    let scratch = Scratch::new("let-go-longer");
    let (path, _mac, _process) = first_hour_let_go(&scratch.0);
    period_set(&path, 7 * DAY);

    let drawn = |level| {
        let points = read(&path, level, RANGE.start..RANGE.start + 2 * HOUR);
        assert!(!points.incomplete());
        seconds_drawn(&points)
    };

    let hour = RANGE.start + HOUR;
    assert_eq!(drawn(Level::Minute), [hour]);
    assert_eq!(drawn(Level::TenMinutes), [hour]);
    assert_eq!(drawn(Level::Hour), [hour]);
}

#[test]
fn a_directory_left_with_no_reading_brings_back_no_hour_let_go() {
    // Goal: an hour the recording deleted stays off a chart of a week whatever else its directory
    // holds.
    // Method: let go of a day's first hour, leave the day before a directory the recorder could not
    // empty, keep readings for a week, and read both hours.
    let scratch = Scratch::new("let-go-directory");
    let (path, _mac, _process) = first_hour_let_go(&scratch.0);
    period_set(&path, 7 * DAY);
    let before = path.join("2026-11-30");
    std::fs::create_dir(&before).unwrap();
    std::fs::write(before.join(".DS_Store"), b"Finder").unwrap();

    let points = read(&path, Level::Hour, RANGE.start..RANGE.start + 2 * HOUR);

    assert_eq!(seconds_drawn(&points), [RANGE.start + HOUR]);
}

#[test]
fn a_clock_set_back_brings_back_no_hour_let_go() {
    // Goal: an hour the recording deleted stays off a chart of a week though the wall clock then
    // went back to before it, since the age of a reading decides what is deleted.
    // Method: two hours after a run, set the clock back five and record another. Have the day's
    // file made, let go of the first run's hours, keep readings for a week, and read the day.
    let scratch = Scratch::new("let-go-clock");
    let (path, mut mac, process) = appended_run(&scratch.0, START, 150);
    period_set(&path, DAY);
    drop(process);
    mac.wait(2 * HOUR);
    mac.step_wall(-5 * 3_600);
    let mut process = second_run(&path, &mut mac, 150);
    mac.wait(18 * HOUR);
    passes(&mut process, &mac, 6);
    mac.wait(4 * HOUR);
    passes(&mut process, &mac, 1);
    period_set(&path, 7 * DAY);

    let points = read(
        &path,
        Level::Hour,
        RANGE.start - 10 * HOUR..RANGE.start + 14 * HOUR,
    );

    assert_eq!(seconds_drawn(&points), [RANGE.start - 2 * HOUR]);
}

#[test]
fn a_day_no_reader_can_open_leaves_the_days_after_it_readable() {
    // Goal: a chart of a day is drawn whatever became of the days before it.
    // Method: let go of a day's first hour, take the reader's leave to open the day before, and
    // read the day, whose file answers, since an older reading may be in the one before.
    let scratch = Scratch::new("let-go-closed");
    let (path, _mac, _process) = first_hour_let_go(&scratch.0);
    period_set(&path, 7 * DAY);
    let before = path.join("2026-11-30");
    std::fs::create_dir(&before).unwrap();
    let mode = |mode| std::fs::set_permissions(&before, std::fs::Permissions::from_mode(mode));
    let mut points = Points::new(&LINES);

    mode(0o000).unwrap();
    let range = RANGE.start..RANGE.start + 2 * HOUR;
    let read = Reader::new().read_at(&path, range, Level::Hour, &mut points);
    mode(0o700).unwrap();

    read.unwrap();
    assert_eq!(seconds_drawn(&points), [RANGE.start, RANGE.start + HOUR]);
}

#[test]
fn a_day_that_let_go_of_its_first_hour_lacks_none_of_its_others() {
    // Goal: the oldest day of a long chart does not say that it lacks readings its hours hold.
    // Method: let go of a day's first hour, keep readings for a week, let the minutes of its other
    // hour go too, and read that hour from the day's first hour on.
    let scratch = Scratch::new("let-go-others");
    let (path, mut mac, mut process) = first_hour_let_go(&scratch.0);
    period_set(&path, 7 * DAY);
    mac.wait(DAY);
    passes(&mut process, &mac, 1);

    assert_eq!(minutes(&path), 0);
    for level in [Level::TenSeconds, Level::TenMinutes, Level::Hour] {
        let points = read(&path, level, RANGE.start..RANGE.start + 2 * HOUR);
        assert_eq!(seconds_drawn(&points)[0], RANGE.start + HOUR);
        assert!(!points.incomplete(), "{level:?}");
    }
}

#[test]
fn a_day_the_period_cuts_lacks_none_of_the_hours_it_keeps() {
    // Goal: the oldest day of a chart of the whole period does not say that it lacks readings.
    // Method: let the minutes of a day go, then its first hour once a week has passed, and read
    // its other hour.
    let scratch = Scratch::new("let-go-edge");
    let (path, mut mac, mut process) = recorded(&scratch.0);
    mac.wait(DAY);
    passes(&mut process, &mac, 4);
    mac.wait(6 * DAY - HOUR - 15);
    passes(&mut process, &mac, 1);

    assert_eq!(minutes(&path), 0);
    let points = read(&path, Level::Hour, RANGE.start..RANGE.start + 2 * HOUR);

    assert_eq!(seconds_drawn(&points), [RANGE.start + HOUR]);
    assert!(!points.incomplete());
}

#[test]
fn an_hour_lost_after_a_day_with_no_reading_is_drawn_from_its_days_file() {
    // Goal: an hour whose file is lost stays on a chart for as long as the day's file holds it,
    // though the Mac was off all of the day before.
    // Method: record a run two days before another, lose the first hour of the later one's day, and
    // read its spans.
    let scratch = Scratch::new("let-go-lost");
    let (path, mut mac, mut process) = appended_run(&scratch.0, START - 2 * DAY, 30);
    period_set(&path, 7 * DAY);
    process.appender.close();
    passes(&mut process, &mac, 1);
    drop(process);
    mac.wait(2 * DAY - 30);
    let mut process = second_run(&path, &mut mac, 150);
    mac.wait(2 * DAY);
    passes(&mut process, &mac, 6);
    hour_lost(&path, START / HOUR);

    let points = read(&path, Level::Hour, RANGE.start..RANGE.start + 2 * HOUR);

    assert!(!path.join("2026-11-30").exists());
    assert_eq!(seconds_drawn(&points), [RANGE.start, RANGE.start + HOUR]);
    assert!(!points.incomplete());
}

/// Records `seconds` into the recording at `path` from a run after its first, which has ended.
fn second_run(path: &Path, mac: &mut Mac, seconds: u64) -> Process {
    let mut process = Process::start(path, mac, [2; 16], &mut no_steps).unwrap();
    let mut second = crate::second::Second::new();
    for tick in 0..seconds {
        super::tests::cpu_second_at(&mut second, mac, tick);
        second.machine.push(super::gaps_tests::wired(tick));
        process.append(&second);
        mac.wait(1);
    }
    process.appender.close();
    process
}

/// Deletes the file of wall hour `lost` of the recording at `path`, which its period keeps.
fn hour_lost(path: &Path, lost: u64) {
    let hour = |name: &FileName| match *name {
        FileName::Hour { wall_hour, .. } => wall_hour == lost,
        _ => false,
    };
    std::fs::remove_file(file_named(path, hour)).unwrap();
}

#[test]
fn a_day_that_lost_every_hour_is_drawn_from_its_file() {
    // Goal: a day's file is not taken for what a shorter period let go of where it is all there is.
    // Method: let a day's minutes go, lose each of its hour files, and read its spans.
    let scratch = Scratch::new("let-go-day-alone");
    let (path, mut mac, mut process) = recorded(&scratch.0);
    mac.wait(2 * DAY);
    passes(&mut process, &mac, 4);
    for lost in [START / HOUR, START / HOUR + 1] {
        hour_lost(&path, lost);
    }

    let points = read(&path, Level::Hour, RANGE.start..RANGE.start + 2 * HOUR);

    assert_eq!(seconds_drawn(&points), [RANGE.start, RANGE.start + HOUR]);
}

#[test]
fn a_clock_set_back_into_an_hour_let_go_adds_to_it() {
    // Goal: nothing the recording still holds is lost to a wall clock that goes back.
    // Method: let an hour's minutes go, set the clock back into it for a minute, let that hour
    // end again, and read it.
    let scratch = Scratch::new("let-go-back");
    let (path, mut mac, mut process) = recorded(&scratch.0);
    mac.wait(DAY);
    passes(&mut process, &mac, 1);
    drop(process);
    mac.wall_ns = (START - 8 * MINUTE) * 1_000_000_000;
    let mut again = second_run(&path, &mut mac, 60);
    mac.wait(3 * HOUR);

    passes(&mut again, &mac, 4);

    let drawn = [START - 8 * MINUTE, START, START + MINUTE];
    for level in [Level::Minute, Level::TenSeconds] {
        let points = read(&path, level, RANGE);
        let mut minutes = seconds_drawn(&points);
        minutes.retain(|second| second.is_multiple_of(MINUTE));
        assert_eq!(minutes, drawn);
        assert!(!points.incomplete());
    }
}
