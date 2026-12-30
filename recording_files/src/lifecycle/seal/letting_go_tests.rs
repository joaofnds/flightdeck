use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::{Crash, Notice, PassStep, Step};
use crate::ReadError;
use crate::allocator_count::allocator_calls_in;
use crate::build_process::Pace;
use crate::build_process::pace::hand::Hand;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{
    Mac, Process, column_damaged, extension, files, period_set, recording_path, second_at,
};
use crate::lifecycle::no_steps;
use crate::machine::code;
use crate::period::{OWNER_GROUPS, Period, PeriodFile, ids};
use crate::second::{MachineValue, Second, Series};
use crate::summary::MEASURES;

/// 2026-12-01 at 10:00 UTC, the hour the tests record.
const MORNING: u64 = 1_796_119_200;
const HOUR: u64 = 3_600;
const DAY: u64 = 86_400;

/// A recording under a period of a week, in `directory`, its Mac and its run, once the run read
/// `minutes` minutes of an hour that has since ended and has no file yet.
fn recorded(directory: &Path, minutes: u64) -> (PathBuf, Mac, Process) {
    let path = recording_path(directory);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    period_set(&path, 7 * DAY);
    ticks(&mut process, &mut mac, 0..minutes);
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    mac.wait(HOUR);
    (path, mac, process)
}

/// Reads one second a minute, for each tick of `ticks`.
fn ticks(process: &mut Process, mac: &mut Mac, ticks: std::ops::Range<u64>) {
    let mut second = Second::new();
    for tick in ticks {
        second_at(&mut second, mac, tick, 2);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("memory_wired_bytes"),
                instance: 0,
            },
            value: i64::try_from(tick).unwrap(),
        });
        process.append(&second);
        mac.wait(60);
    }
}

/// The paths of the files of `path` whose names end in `kind`.
fn files_of(path: &Path, kind: &str) -> Vec<PathBuf> {
    files(path)
        .into_iter()
        .filter(|(_, name)| extension(name) == kind)
        .map(|(date, name)| path.join(date).join(name))
        .collect()
}

/// Passes once at the time of `mac`, and gives what the pass reports.
fn pass(process: &mut Process, mac: &Mac) -> Vec<Notice> {
    let mut notices = Vec::new();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    process.sealer.notices(|notice| notices.push(notice));
    notices
}

/// How many of `notices` say that an hour file did not read back whole.
fn hour_reads_failed(notices: &[Notice]) -> usize {
    let hour_read = |notice: &&Notice| {
        let step = PassStep::HourRead;
        matches!(notice, Notice::Failed { step: failed, .. } if *failed == step)
    };
    notices.iter().filter(hour_read).count()
}

/// Changes a byte of the header of `file`, so it fails its checks and the file cannot say what
/// it was made from.
fn header_damaged(file: &Path) {
    let mut bytes = std::fs::read(file).unwrap();
    bytes[100] ^= 1;
    std::fs::write(file, bytes).unwrap();
}

/// Makes `file` one a later version of the format wrote.
fn version_raised(file: &Path) {
    let mut bytes = std::fs::read(file).unwrap();
    bytes[7] += 1;
    std::fs::write(file, bytes).unwrap();
}

/// Builds the day's file after its hour's, waits until the hour's minutes are a day old, and
/// passes once more, which ends as a crash does once it deleted `deleted` of them.
fn let_go_until(process: &mut Process, mac: &mut Mac, deleted: usize) {
    pass(process, mac);
    mac.wait(16 * HOUR);
    pass(process, mac);
    mac.wait(8 * HOUR);
    let mut count = 0;
    let mut crashing = |step: Step| {
        count += usize::from(step == Step::RetentionDeleted);
        if count == deleted { Err(Crash) } else { Ok(()) }
    };
    assert!(process.sealer.pass(&mac.reading(), &mut crashing).is_err());
}

/// The bytes of the hour file and the day file of `path`.
fn averages(path: &Path) -> [Vec<Vec<u8>>; 2] {
    ["hour", "day"].map(|kind| {
        let files = files_of(path, kind).into_iter();
        files.map(|file| std::fs::read(file).unwrap()).collect()
    })
}

#[test]
fn the_newest_minute_of_an_hour_goes_first() {
    // Goal: a crash part way through leaves an hour that says some of it has gone, since the
    // stamp in its file's name is the newest minute's.
    // Method: crash after the first of three minutes goes.
    let scratch = Scratch::new("letting-go-first");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    let minutes = files_of(&path, "minute");

    let_go_until(&mut process, &mut mac, 1);

    assert_eq!(files_of(&path, "minute"), minutes[..2]);
}

#[test]
fn a_queued_overflow_delays_retiring_its_minute_even_after_an_hour_is_built() {
    // Hold the writer back past detail retention, then publish its last page and release it.
    let scratch = Scratch::new("queued-overflow");
    let (path, mut mac, mut process) = recorded(&scratch.0, 1);
    process.sealer.shared.queue_events(0);
    pass(&mut process, &mac);
    mac.wait(DAY);
    pass(&mut process, &mac);
    assert_eq!(files_of(&path, "minute").len(), 1);

    let open = crate::names::open_name(MORNING / 60 + 1, [1; 16], 0);
    let part = path.join("events").join(open.as_str());
    let pages = part.join("1.0.24000");
    std::fs::create_dir_all(&pages).unwrap();
    std::fs::write(pages.join("5"), []).unwrap();
    process.sealer.shared.events_finished(Some(0));
    pass(&mut process, &mac);

    assert!(!part.exists());
    assert!(files_of(&path, "minute").is_empty());
    assert_eq!(files_of(&path, "hour").len(), 1);
}

#[test]
fn an_hour_file_that_cannot_say_what_it_held_stays_once_a_minute_has_gone() {
    // Goal: an hour whose minutes have begun to go is never written again from the rest, and its
    // day's file, which may be the last whole copy, stays.
    // Method: crash once one of three minutes went, damage the hour file's header, start again
    // and pass twice.
    let scratch = Scratch::new("letting-go-header");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    let_go_until(&mut process, &mut mac, 1);
    drop(process);
    header_damaged(&files_of(&path, "hour")[0]);
    let left = averages(&path);

    let mut again = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    let first = pass(&mut again, &mac);
    mac.wait(60);
    let second = pass(&mut again, &mac);

    assert_eq!(hour_reads_failed(&first), 1, "{first:?}");
    assert_eq!(hour_reads_failed(&second), 0, "{second:?}");
    assert_eq!(averages(&path), left);
    assert_eq!(files_of(&path, "minute").len(), 2);
}

#[test]
fn an_hour_file_that_cannot_say_what_it_held_is_written_again_from_all_its_minutes() {
    // Goal: a damaged header costs nothing while every minute is there.
    // Method: damage a built hour file's header, let a day pass, and pass twice.
    let scratch = Scratch::new("letting-go-header-whole");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    pass(&mut process, &mac);
    let whole = averages(&path);
    header_damaged(&files_of(&path, "hour")[0]);

    mac.wait(DAY);
    let found = pass(&mut process, &mac);
    let kept = files_of(&path, "minute").len();
    pass(&mut process, &mac);

    assert_eq!(hour_reads_failed(&found), 1, "{found:?}");
    assert_eq!(kept, 3);
    assert_eq!(files_of(&path, "minute").len(), 0);
    assert_eq!(averages(&path)[0], whole[0]);
}

#[test]
fn a_start_keeps_the_averages_a_later_version_wrote_of_minutes_that_have_gone() {
    // Goal: going back to this version and forward again costs no reading.
    // Method: let one, and then all, of an hour's three minutes go, make its file and its day's
    // ones a later version wrote, start again and pass.
    for deleted in [1, 3] {
        let scratch = Scratch::new(&format!("letting-go-later-{deleted}"));
        let (path, mut mac, mut process) = recorded(&scratch.0, 3);
        let_go_until(&mut process, &mut mac, deleted);
        drop(process);
        for kind in ["hour", "day"] {
            version_raised(&files_of(&path, kind)[0]);
        }
        let left = averages(&path);

        let mut again = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
        pass(&mut again, &mac);
        pass(&mut again, &mac);

        assert_eq!(left.each_ref().map(Vec::len), [1, 1]);
        assert_eq!(averages(&path), left);
        assert_eq!(files_of(&path, "minute").len(), 3 - deleted);
    }
}

#[test]
fn a_start_builds_no_day_of_hours_it_cannot_read() {
    // Goal: a day built without the hours a later version wrote would stand for them once that
    // version is back.
    // Method: let the minutes of two hours go, make the first one's file one a later version
    // wrote, take their day's file away, start again and pass twice.
    let scratch = Scratch::new("letting-go-later-day");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    ticks(&mut process, &mut mac, 3..5);
    process.appender.close();
    let_go_until(&mut process, &mut mac, 5);
    drop(process);
    assert_eq!(files_of(&path, "hour").len(), 2);
    version_raised(&files_of(&path, "hour")[0]);
    std::fs::remove_file(&files_of(&path, "day")[0]).unwrap();

    let mut again = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    pass(&mut again, &mac);
    let notices = pass(&mut again, &mac);

    assert_eq!(notices, []);
    assert_eq!(files_of(&path, "day").len(), 0);
}

#[test]
fn a_minute_read_after_the_clock_went_back_leaves_an_hour_it_cannot_read() {
    // Goal: a minute sealed into an hour never costs it the averages of the minutes that have
    // gone, whichever version wrote them.
    // Method: let one of an hour's three minutes go, make its file and its day's ones a later
    // version wrote, set the clock back into the hour for a minute, and pass twice.
    let scratch = Scratch::new("letting-go-later-minute");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    let_go_until(&mut process, &mut mac, 1);
    drop(process);
    for kind in ["hour", "day"] {
        version_raised(&files_of(&path, kind)[0]);
    }
    let left = averages(&path);

    mac.wall_ns = (MORNING + 30 * 60) * 1_000_000_000;
    let mut again = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    ticks(&mut again, &mut mac, 0..1);
    again.appender.close();
    mac.wait(HOUR);
    pass(&mut again, &mac);
    pass(&mut again, &mac);

    assert_eq!(files_of(&path, "minute").len(), 3);
    assert_eq!(averages(&path), left);
}

#[test]
fn a_minute_an_open_file_may_still_correct_stays() {
    // Goal: a minute written while part of its open file did not read may be missing seconds only
    // that file holds, so it is not a copy the averages can stand for.
    // Method: put back a file under the open name of the oldest of an hour's three minutes, and
    // of the newest, and pass once they are a day old.
    for (place, left) in [(0, 1), (2, 3)] {
        let scratch = Scratch::new(&format!("letting-go-open-{place}"));
        let (path, mut mac, mut process) = recorded(&scratch.0, 3);
        pass(&mut process, &mac);
        let minutes = files_of(&path, "minute");
        let name = minutes[place].file_name().unwrap().to_str().unwrap();
        let (open_name, _) = name.rsplit_once('-').unwrap();
        std::fs::write(path.join(format!("open/{open_name}.open")), [0; 100]).unwrap();

        mac.wait(DAY);
        pass(&mut process, &mac);

        let stays = files_of(&path, "minute");
        assert_eq!(stays.len(), left, "{stays:?}");
        assert!(stays.contains(&minutes[place]), "{stays:?}");
    }
}

#[test]
fn a_minute_the_hour_was_not_made_from_stays() {
    // Goal: a minute that took another's name after the hour was built may hold other readings.
    // Method: put a copy in the place of the oldest of an hour's three minutes, and of the
    // newest, and pass once they are a day old.
    for (place, left) in [(0, 1), (2, 3)] {
        let scratch = Scratch::new(&format!("letting-go-inode-{place}"));
        let (path, mut mac, mut process) = recorded(&scratch.0, 3);
        pass(&mut process, &mac);
        let minutes = files_of(&path, "minute");
        let copy = scratch.0.join("copy");
        std::fs::copy(&minutes[place], &copy).unwrap();
        std::fs::rename(&copy, &minutes[place]).unwrap();

        mac.wait(DAY);
        pass(&mut process, &mac);

        let stays = files_of(&path, "minute");
        assert_eq!(stays.len(), left, "{stays:?}");
        assert!(stays.contains(&minutes[place]), "{stays:?}");
    }
}

#[test]
fn an_hour_written_again_lets_go_of_the_minutes_it_was_made_from() {
    // Goal: minutes that stay because their hour's file does not stand for them take room for the
    // whole period, so they go once a file made from them does.
    // Method: put a copy in the place of the newest of an hour's three minutes, so that all stay
    // once they are a day old, read a minute of that hour with the clock set back, which has the
    // hour written again, and pass once that minute is a day old.
    let scratch = Scratch::new("letting-go-written-again");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    pass(&mut process, &mac);
    let newest = files_of(&path, "minute").pop().unwrap();
    let copy = scratch.0.join("copy");
    std::fs::copy(&newest, &copy).unwrap();
    std::fs::rename(&copy, &newest).unwrap();
    mac.wait(DAY);
    pass(&mut process, &mac);
    let stayed = files_of(&path, "minute").len();
    let wall_ns = mac.wall_ns;
    mac.wall_ns = (MORNING + 30 * 60) * 1_000_000_000;
    ticks(&mut process, &mut mac, 3..4);
    process.appender.close();
    mac.wall_ns = wall_ns;
    pass(&mut process, &mac);

    mac.wait(DAY);
    pass(&mut process, &mac);

    assert_eq!(stayed, 3);
    assert_eq!(files_of(&path, "minute").len(), 0);
}

#[test]
fn an_hour_that_left_a_reading_out_keeps_its_minutes() {
    // Goal: no reading goes before the hour file holds it.
    // Method: damage one of three minutes before its hour is built, and let two days pass.
    let scratch = Scratch::new("letting-go-left-out");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    let minutes = files_of(&path, "minute");
    let mut bytes = std::fs::read(&minutes[1]).unwrap();
    // In the header, so the build can take nothing of the minute.
    bytes[100] ^= 1;
    std::fs::write(&minutes[1], bytes).unwrap();

    let built = pass(&mut process, &mac);
    mac.wait(2 * DAY);
    pass(&mut process, &mac);

    let left_out = |notice: &Notice| matches!(notice, Notice::BuildLeftOut { .. });
    assert!(built.iter().any(left_out), "{built:?}");
    assert_eq!(files_of(&path, "minute"), minutes);
}

#[test]
fn a_damaged_hour_file_is_written_again_before_its_minutes_go() {
    // Goal: an hour file that lost a column is worth nothing as the only copy.
    // Method: damage a built hour file, let a day pass, and pass twice: the first must keep the
    // minutes and write the hour again, and the second lets them go.
    let scratch = Scratch::new("letting-go-damaged");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    pass(&mut process, &mac);
    let hour = files_of(&path, "hour");
    let whole = std::fs::read(&hour[0]).unwrap();
    column_damaged(&hour[0]);

    mac.wait(DAY);
    let found = pass(&mut process, &mac);
    let kept = files_of(&path, "minute").len();
    pass(&mut process, &mac);

    assert_eq!(hour_reads_failed(&found), 1, "{found:?}");
    assert_eq!(kept, 3);
    assert_eq!(files_of(&path, "minute").len(), 0);
    let hours = files_of(&path, "hour");
    assert_eq!(hours, hour);
    assert_eq!(std::fs::read(&hour[0]).unwrap(), whole);
}

#[test]
fn a_damaged_hour_file_that_is_the_only_copy_stays_and_is_reported_once() {
    // Goal: what is left of a damaged hour stays readable, and the pass of every minute until the
    // period ends does not report it again.
    // Method: delete one of an hour's three minutes, damage its file, and pass twice a day later.
    let scratch = Scratch::new("letting-go-alone");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    pass(&mut process, &mac);
    let hour = files_of(&path, "hour");
    column_damaged(&hour[0]);
    std::fs::remove_file(&files_of(&path, "minute")[0]).unwrap();

    mac.wait(DAY);
    let first = pass(&mut process, &mac);
    mac.wait(60);
    let second = pass(&mut process, &mac);

    assert_eq!(hour_reads_failed(&first), 1, "{first:?}");
    assert_eq!(hour_reads_failed(&second), 0, "{second:?}");
    assert_eq!(files_of(&path, "hour"), hour);
    assert_eq!(files_of(&path, "minute").len(), 2);
}

#[test]
fn a_minute_read_after_the_clock_went_back_outlives_its_hour_s_file() {
    // Goal: minutes left behind by an expired hour file get a file of their own, or they would
    // stay as minutes for the whole period.
    // Method: let an hour's minutes go, set the clock back into it for a minute, let the period
    // of the first file end, and pass twice.
    let scratch = Scratch::new("letting-go-outlived");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    pass(&mut process, &mac);
    mac.wait(6 * DAY);
    pass(&mut process, &mac);
    let first = files_of(&path, "hour");
    drop(process);
    mac.wall_ns = (MORNING + 30 * 60) * 1_000_000_000;
    let mut again = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    ticks(&mut again, &mut mac, 0..1);
    again.appender.close();
    pass(&mut again, &mac);
    assert_eq!(files_of(&path, "minute").len(), 1);
    assert_eq!(files_of(&path, "hour"), first);

    mac.wait(DAY);
    pass(&mut again, &mac);
    pass(&mut again, &mac);

    assert_eq!(files_of(&path, "minute").len(), 0);
    let hours = files_of(&path, "hour");
    assert_eq!(hours.len(), 1);
    assert_ne!(hours, first);
}

#[test]
fn a_pass_that_lets_minutes_go_allocates_nothing() {
    // Goal: the seal thread passes in the recording process, which allocates nothing after its
    // start (coding-style.md, Memory).
    // Method: count the allocator's calls of the pass that lets an hour's minutes go.
    let scratch = Scratch::new("letting-go-allocations");
    let (path, mut mac, mut process) = recorded(&scratch.0, 3);
    pass(&mut process, &mac);
    // The day's file is built here, in the test's process, which allocates.
    mac.wait(16 * HOUR);
    pass(&mut process, &mac);
    assert_eq!(files_of(&path, "day").len(), 1);
    assert_eq!(files_of(&path, "minute").len(), 3);
    mac.wait(8 * HOUR);
    let now = mac.reading();

    let calls = allocator_calls_in(|| {
        process.sealer.pass(&now, &mut no_steps).unwrap();
    });

    assert_eq!(files_of(&path, "minute").len(), 0);
    assert_eq!(calls, 0);
}

#[test]
fn a_file_read_back_is_refused_where_any_one_column_is_damaged() {
    // Goal: an hour's minutes go on the word of the build that read its file back, so that read
    // leaves no column out.
    // Method: read back a whole hour file, then one with the last byte of each column in turn
    // changed.
    let scratch = Scratch::new("letting-go-read-back");
    let (path, mac, mut process) = recorded(&scratch.0, 3);
    pass(&mut process, &mac);
    let bytes = std::fs::read(&files_of(&path, "hour")[0]).unwrap();
    let read_back = |bytes: &[u8]| {
        let mut file = PeriodFile::read(bytes, Period::Hour).unwrap();
        file.read_back(bytes, None)
    };
    assert_eq!(read_back(&bytes), Ok(()));

    let whole = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    let entries = whole.columns().entries();
    let level = Level::TenSeconds;
    assert!(
        entries
            .iter()
            .any(|entry| ids::line_of(level, entry.id).is_some())
    );
    assert!(
        entries
            .iter()
            .any(|entry| ids::owner_of(level, entry.id).is_some())
    );
    for entry in entries {
        let mut damaged = bytes.clone();
        let last = usize::try_from(entry.offset + entry.stored_bytes - 1).unwrap();
        damaged[last] ^= 1;
        let refused = Err(ReadError::Refused);
        assert_eq!(read_back(&damaged), refused, "column {:#x}", entry.id);
    }
}

#[test]
fn reading_a_file_back_rests_at_each_line_and_measure() {
    // Goal: the read of the whole file after it is written keeps the build's pace, and no part of
    // it that grows with the file goes without a rest.
    // Method: read an hour of one line back at a pace whose clock counts a step of CPU at each
    // look, so that each look rests.
    let scratch = Scratch::new("letting-go-paced");
    let (path, mac, mut process) = recorded(&scratch.0, 3);
    pass(&mut process, &mac);
    let bytes = std::fs::read(&files_of(&path, "hour")[0]).unwrap();
    let hand = Hand::at(0, 0);
    hand.cpu_per_look_ns.set(2_000_000);
    let pace = Pace::new(Box::new(Rc::clone(&hand)), 2_000);

    let mut file = PeriodFile::read(bytes.as_slice(), Period::Hour).unwrap();
    file.read_back(bytes.as_slice(), Some(&pace)).unwrap();

    let looks_a_level = 1 + OWNER_GROUPS.len() * MEASURES.len();
    let levels = Period::Hour.levels().len();
    assert_eq!(hand.rests.borrow().len(), levels * looks_a_level);
}
