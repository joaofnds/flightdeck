use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::sync::Arc;

use super::harness::{
    Mac, Process, extension, files, names, period_set, read_seconds, recording_path, second_at,
};
use super::{Build, Crash, Outcome, Recording, RecordingLock, StartRefusal, Step, no_steps};
use crate::build_process::Pace;
use crate::build_process::pace::hand::Hand;
use crate::directory::tests::{Scratch, umask_permissive};
use crate::names::{FileName, day_of_date, name_parse};
use crate::period::{Period, PeriodFile};
use crate::second::{RESIDENT_BYTES, Second};

mod backlog;
mod capacity;
mod event_expiry;
mod exits;
mod recovery;
mod rests;
mod spanning_build;

/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;

fn run(byte: u8) -> [u8; 16] {
    [byte; 16]
}

/// Appends `count` seconds, `spacing` seconds apart, from tick `first`, to `process`.
fn seconds(process: &mut Process<impl Build>, mac: &mut Mac, first: u64, count: u64, spacing: u64) {
    let mut second = Second::new();
    for tick in first..first + count {
        second_at(&mut second, mac, tick, 3);
        process.append(&second);
        mac.wait(spacing);
    }
}

#[test]
fn each_overflow_ends_its_part_even_within_one_minute() {
    // Goal: a reader encounters the overflow before any later sample.
    // Method: pin two successive seconds for publication and append a third
    // while both handles are still open.
    let scratch = Scratch::new("event-parts");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 1, 1, 1);
    let first = process.appender.event_sample(1).unwrap();
    assert_eq!(process.appender.position(1).part, Some(0));
    seconds(&mut process, &mut mac, 2, 1, 1);
    let second = process.appender.event_sample(2).unwrap();
    assert_eq!(process.appender.position(2).part, Some(1));
    seconds(&mut process, &mut mac, 3, 1, 1);
    assert_eq!(process.appender.position(3).part, Some(2));
    assert_ne!(
        first.metadata().unwrap().ino(),
        second.metadata().unwrap().ino()
    );
}

#[test]
fn refuses_a_recording_directory_others_may_enter_and_changes_nothing_in_it() {
    // Goal: the process stops with its reason rather than write where others read
    // (docs/recording-format.md, Modes).
    // Method: open a recording directory of mode 755 that holds a stale temporary file and an
    // open file, which a start would delete and seal.
    let scratch = Scratch::new("refused");
    let path = recording_path(&scratch.0);
    std::fs::create_dir_all(path.join("open")).unwrap();
    let held = [
        ".10Z-5.hour.tmp",
        "10-01Z-01010101010101010101010101010101-0.open",
    ];
    for name in held {
        std::fs::write(path.join("open").join(name), b"kept").unwrap();
    }
    mode_set(&path, 0o755);

    let opened = Recording::open(&path);

    let mut left = names(&path.join("open"));
    left.sort();
    assert!(matches!(opened, Err(StartRefusal::DirectoryRefused)));
    assert_eq!(names(&path), ["open"]);
    assert_eq!(left, held);
}

#[test]
fn refuses_a_recording_whose_open_directory_others_may_enter() {
    // Goal: the process writes no open file where others read it (docs/recording-format.md,
    // Modes).
    // Method: make a recording, set its `open/` to mode 755, and open it again.
    let scratch = Scratch::new("open-refused");
    let path = recording_path(&scratch.0);
    drop(Recording::open(&path).unwrap());
    mode_set(&path.join("open"), 0o755);

    let opened = Recording::open(&path);

    assert!(matches!(opened, Err(StartRefusal::DirectoryRefused)));
}

#[test]
fn a_second_process_on_the_recording_finds_the_lock_held() {
    // Goal: two recording processes never write one recording.
    // Method: open a recording twice in one process, which `flock` treats as two holders.
    let scratch = Scratch::new("lock");
    let path = recording_path(&scratch.0);
    let first = Recording::open(&path).unwrap();

    let second = Recording::open(&path);

    assert!(matches!(second, Err(StartRefusal::LockHeld)));
    drop(first);
}

#[test]
fn a_dropped_recording_frees_its_lock_while_a_copy_of_its_descriptor_stays_open() {
    // Goal: a recording process that ends frees the recording for the next start, even where
    // another descriptor of its lock's open outlives it, as one a child process inherits would.
    // Method: open a recording, keep a copy of its lock descriptor, check that a second open is
    // refused, drop the recording and open it again while the copy stays open.
    let scratch = Scratch::new("lock-copy");
    let path = recording_path(&scratch.0);
    let first = Recording::open(&path).unwrap();
    let copy = lock_copy(&first);
    assert!(matches!(
        Recording::open(&path),
        Err(StartRefusal::LockHeld)
    ));

    drop(first);
    let reopened = Recording::open(&path);

    assert!(reopened.is_ok(), "{:?}", reopened.err());
    drop(copy);
}

#[test]
fn a_recording_dropped_outside_its_lock_s_owner_leaves_the_lock_held() {
    // Goal: a child process that drops a recording it inherited from its parent leaves the
    // parent's lock held.
    // Method: open a recording, keep a copy of its lock descriptor as the parent's, mark the lock
    // as another process's, as a child sees it, drop the recording and open it again.
    let scratch = Scratch::new("lock-owner");
    let path = recording_path(&scratch.0);
    let mut inherited = Recording::open(&path).unwrap();
    let parent = lock_copy(&inherited);
    let Recording {
        _lock: RecordingLock { owner, .. },
        ..
    } = &mut inherited;
    *owner = std::process::id().wrapping_add(1);

    drop(inherited);
    let reopened = Recording::open(&path);

    assert!(matches!(reopened, Err(StartRefusal::LockHeld)));
    drop(parent);
}

/// Another descriptor of the open that holds `recording`'s lock.
fn lock_copy(recording: &Recording) -> std::fs::File {
    let Recording {
        _lock: RecordingLock { file, .. },
        ..
    } = recording;
    file.try_clone().unwrap()
}

#[test]
fn a_refused_open_releases_the_lock_while_a_copy_of_its_descriptor_stays_open() {
    // Goal: a refused start leaves a corrected recording ready for an immediate retry.
    // Method: keep a copy across the check of an unsafe open directory, then repair its mode.
    let scratch = Scratch::new("refused-lock-copy");
    let path = recording_path(&scratch.0);
    drop(Recording::open(&path).unwrap());
    let root = super::root_open(&path).unwrap();
    let lock = RecordingLock::new(root.lock(&crate::names::Name::text("lock")).unwrap());
    let copy = lock.file.try_clone().unwrap();
    mode_set(&path.join("open"), 0o755);

    let refused = Recording::open_locked(&path, root, lock);
    assert!(matches!(refused, Err(StartRefusal::DirectoryRefused)));
    mode_set(&path.join("open"), 0o700);

    drop(Recording::open(&path).unwrap());
    drop(copy);
}

#[test]
fn a_new_recording_is_mode_700_and_its_files_mode_600() {
    // Goal: no other user reads the recording.
    // Method: under a permissive umask, record two minutes into a new recording, seal, and look
    // at every mode.
    umask_permissive();
    let scratch = Scratch::new("modes");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 8, 20);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().mode() & 0o777;
    assert_eq!(mode(&path), 0o700);
    assert_eq!(mode(&path.join("open")), 0o700);
    assert_eq!(mode(&path.join("2026-12-01")), 0o700);
    for (date, name) in files(&path) {
        assert_eq!(mode(&path.join(date).join(&name)), 0o600, "{name}");
    }
    for name in names(&path.join("open")) {
        assert_eq!(mode(&path.join("open").join(&name)), 0o600, "{name}");
    }
    for name in ["lock", "clock", "reserve"] {
        assert_eq!(mode(&path.join(name)), 0o600, "{name}");
    }
}

#[test]
fn a_pass_seals_each_ended_minute_and_leaves_the_current_open() {
    // Goal: a minute's seconds move into its minute file once the minute ends, each once.
    // Method: append seconds over three minutes, pass, and read the recording as a reader.
    let scratch = Scratch::new("seal");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 9, 20);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let read = read_seconds(&path, &|_| false);
    let minute_files = files(&path)
        .iter()
        .filter(|(_, name)| extension(name) == "minute")
        .count();
    assert_eq!(minute_files, 2);
    assert_eq!(names(&path.join("open")).len(), 1);
    assert_eq!(read.len(), 9);
    assert!(read.values().all(|&count| count == 1));
}

#[test]
fn a_start_after_a_crash_mid_record_seals_the_minute_up_to_its_last_whole_second() {
    // Goal: a crash costs at most the second it was writing (AC #1).
    // Method: append 5 seconds, tear a record onto the open file as a crash mid-write would,
    // start again, and read the recording.
    let scratch = Scratch::new("torn");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 5, 1);
    let open = path.join("open").join(&names(&path.join("open"))[0]);
    let mut torn = std::fs::read(&open).unwrap();
    torn.extend_from_slice(&[0x40, 0, 0, 0, 1, 2, 3]);
    drop(process);
    std::fs::write(&open, &torn).unwrap();

    let started = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();

    let read = read_seconds(&path, &|_| false);
    assert_eq!(read.len(), 5);
    assert!(read.keys().all(|&(file_run, _, _)| file_run == run(1)));
    assert!(names(&path.join("open")).is_empty());
    drop(started);
}

#[test]
fn retention_deletes_files_by_their_stamp_whatever_the_wall_clock_did() {
    // Goal: a step of the wall clock never deletes a reading the period still keeps, nor keeps
    // one it does not (docs/recording-format.md, Retention).
    // Method: with a period of ten minutes, record two minutes, step the wall clock a day ahead
    // and pass, then let eleven minutes pass and pass again.
    let scratch = Scratch::new("retention");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 600);
    seconds(&mut process, &mut mac, 0, 8, 20);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let sealed = files(&path);

    mac.step_wall(86_400);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let after_step = files(&path);
    mac.wait(11 * 60);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let minutes = |files: &[(String, String)]| {
        files
            .iter()
            .filter(|(_, name)| extension(name) == "minute")
            .count()
    };
    assert_eq!(minutes(&sealed), 2);
    assert_eq!(minutes(&after_step), 2);
    assert_eq!(minutes(&files(&path)), 0);
}

#[test]
fn an_ended_hour_gets_its_file_and_a_minute_recovered_after_it_rebuilds_it() {
    // Goal: an hour file holds every minute of its hour, a minute recovered after a crash
    // included (docs/recording-format.md, Which hours get a file).
    // Method: record 10:00 to 10:02 with one run, crash leaving 10:03 open, let another process
    // record past 11:00 and build the hour, then start a third, which recovers 10:03's minute
    // late, and pass.
    let late = LateMinute::recorded();
    let hour_before = hour_places(&late.path);

    let (crashed, hour_after) = late.recovered(None);

    assert!(!crashed);
    assert_eq!(hour_before, Some(0b111));
    assert_eq!(hour_after, Some(0b1111));
}

macro_rules! late_minute_crash_cases {
    ($($name:ident: $step:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: no crash between the steps of a late minute's seal leaves an hour file
                // without it.
                // Method: as above, with the third process crashing after the step of its
                // recovery's seal, and a fourth process starting after it.
                let late = LateMinute::recorded();

                let (crashed, hour_after) = late.recovered(Some($step));

                assert!(crashed);
                assert_eq!(hour_after, Some(0b1111));
            }
        )*
    };
}

late_minute_crash_cases! {
    a_crash_after_a_late_minute_s_file_is_written_still_rebuilds_its_hour: Step::MinuteWritten;
    a_crash_after_a_late_minute_is_renamed_in_still_rebuilds_its_hour: Step::MinuteRenamed;
    a_crash_after_a_late_minute_s_directory_is_synced_still_rebuilds_its_hour:
        Step::MinuteDirectorySynced;
    a_crash_after_a_late_minute_s_open_file_is_deleted_still_rebuilds_its_hour:
        Step::OpenDeleted;
}

/// A recording whose 10:00 hour has its file without 10:03, whose open file a crash left and
/// is put back, so the next start recovers that minute late.
struct LateMinute {
    path: std::path::PathBuf,
    mac: Mac,
    _scratch: Scratch,
}

impl LateMinute {
    /// Records 10:00 to 10:02 with one run, which leaves 10:03 open as a crash would, lets a
    /// second run record past 11:00 and build the hour without 10:03, and puts 10:03's open
    /// file back.
    fn recorded() -> Self {
        let scratch = Scratch::new("hour");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(MORNING);
        mac.wall_ns = MORNING * super::harness::SECOND_NS;
        let mut first = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
        seconds(&mut first, &mut mac, 0, 13, 15);
        first.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        // The second run cannot hold the lock until the first lets go.
        let leftover: Vec<String> = names(&path.join("open"));
        let leftover_bytes = std::fs::read(path.join("open").join(&leftover[0])).unwrap();
        drop(first);
        std::fs::remove_file(path.join("open").join(&leftover[0])).unwrap();
        let mut second = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();
        mac.wait(3_600);
        seconds(&mut second, &mut mac, 0, 2, 70);
        second.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        drop(second);
        std::fs::write(path.join("open").join(&leftover[0]), &leftover_bytes).unwrap();
        Self {
            path,
            mac,
            _scratch: scratch,
        }
    }

    /// Starts a third run, which crashes after `crash_after` where it is a step, then a fourth
    /// where it crashed, and passes once, giving whether the third crashed and the minutes the
    /// hour file of 10:00 then holds.
    fn recovered(&self, crash_after: Option<Step>) -> (bool, Option<u64>) {
        let mut crashing = |step: Step| {
            if Some(step) == crash_after {
                Err(Crash)
            } else {
                Ok(())
            }
        };
        let started = Process::start(&self.path, &self.mac, run(3), &mut crashing);
        let crashed = matches!(started, Err(super::Failure::Crash));
        drop(started);
        let mut process = Process::start(&self.path, &self.mac, run(4), &mut no_steps).unwrap();
        process
            .sealer
            .pass(&self.mac.reading(), &mut no_steps)
            .unwrap();
        (crashed, hour_places(&self.path))
    }
}

/// The minutes the newest hour file of 10:00 on 2026-12-01 holds, as its header's bits.
fn hour_places(path: &std::path::Path) -> Option<u64> {
    let hour = day_of_date("2026-12-01").unwrap() * 24 + 10;
    let newest = files(path)
        .into_iter()
        .filter_map(|(date, name)| match name_parse(&date, &name) {
            Ok(FileName::Hour { wall_hour, stamp }) if wall_hour == hour => Some((stamp, name)),
            _ => None,
        })
        .max()?;
    let file = std::fs::File::open(path.join("2026-12-01").join(newest.1)).unwrap();
    Some(
        PeriodFile::read(&file, Period::Hour)
            .unwrap()
            .header()
            .places,
    )
}

#[test]
fn an_ended_day_gets_its_day_file_from_its_hours() {
    // Goal: a range of days reads one file a day (docs/recording-format.md, Which days get a
    // file).
    // Method: record a minute in each of two hours of a day, let the day end, and pass enough
    // times for both hours and the day.
    let scratch = Scratch::new("day");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 7 * 86_400);
    seconds(&mut process, &mut mac, 0, 2, 30);
    mac.wait(3_600);
    seconds(&mut process, &mut mac, 2, 2, 30);
    mac.wait(86_400);
    seconds(&mut process, &mut mac, 4, 2, 30);

    for _pass in 0..4 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }

    let day_files: Vec<_> = files(&path)
        .into_iter()
        .filter(|(date, name)| date == "2026-12-01" && extension(name) == "day")
        .collect();
    assert_eq!(day_files.len(), 1);
    let file = std::fs::File::open(path.join(&day_files[0].0).join(&day_files[0].1)).unwrap();
    assert_eq!(
        PeriodFile::read(&file, Period::Day)
            .unwrap()
            .header()
            .places,
        (1 << 10) | (1 << 11)
    );
    for (date, name) in files(&path) {
        let mode = std::fs::metadata(path.join(date).join(&name))
            .unwrap()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
}

#[test]
fn a_crash_after_an_hour_of_a_built_day_is_renamed_in_still_rebuilds_the_day() {
    // Goal: a day file never lacks an hour that has its file, whatever step a crash stops at
    // (docs/recording-format.md, Which days get a file).
    // Method: build a day of hours 10 and 11, set the wall clock back into its 14:00 and record
    // a minute there, set it forward again, crash right after the hour file of 14:00 is renamed
    // in, start again and pass.
    let scratch = Scratch::new("day-crash");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 7 * 86_400);
    seconds(&mut process, &mut mac, 0, 2, 30);
    mac.wait(3_600);
    seconds(&mut process, &mut mac, 2, 2, 30);
    mac.wait(86_400);
    seconds(&mut process, &mut mac, 4, 2, 30);
    for _pass in 0..4 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    let built = day_places(&path);
    mac.step_wall(-(86_400 - 3 * 3_600));
    seconds(&mut process, &mut mac, 6, 2, 30);
    mac.step_wall(86_400 - 3 * 3_600);
    seconds(&mut process, &mut mac, 8, 1, 30);
    let mut crashing = |step: Step| {
        if step == Step::PeriodRenamed(Period::Hour) {
            Err(Crash)
        } else {
            Ok(())
        }
    };
    let crashed = process.sealer.pass(&mac.reading(), &mut crashing);
    drop(process);

    let mut started = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();
    for _pass in 0..4 {
        started.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }

    assert_eq!(built, Some((1 << 10) | (1 << 11)));
    assert_eq!(crashed, Err(Crash));
    assert_eq!(day_places(&path), Some((1 << 10) | (1 << 11) | (1 << 14)));
}

/// The minute files of the recording at `path`.
fn minute_files(path: &std::path::Path) -> Vec<std::path::PathBuf> {
    let minute = |(_, name): &(String, String)| extension(name) == "minute";
    let sealed = files(path).into_iter().filter(minute);
    sealed
        .map(|(date, name)| path.join(date).join(name))
        .collect()
}

/// The hour and day files of the recording at `path`.
fn period_files(path: &std::path::Path) -> Vec<(std::path::PathBuf, Period)> {
    let period = |(date, name): (String, String)| match name_parse(&date, &name) {
        Ok(FileName::Hour { .. }) => Some((path.join(date).join(name), Period::Hour)),
        Ok(FileName::Day { .. }) => Some((path.join(date).join(name), Period::Day)),
        _ => None,
    };
    files(path).into_iter().filter_map(period).collect()
}

#[test]
fn a_start_builds_again_the_hours_and_days_another_version_wrote() {
    // Goal: an update that changes what an hour or a day file holds costs no reading and no room
    // for files nobody reads, and an hour two days back is built even where a day after it is
    // whole.
    // Method: build the hours of two ended days and their day files, give each file but the later
    // day's the magic of the version before, which kept every minute, start again, and pass once
    // for each hour.
    let scratch = Scratch::new("period-versions");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 7 * 86_400);
    let mut tick = 0;
    for wait in [3_600, 82_800, 3_600, 82_800] {
        seconds(&mut process, &mut mac, tick, 2, 30);
        tick += 2;
        mac.wait(wait);
    }
    seconds(&mut process, &mut mac, tick, 2, 30);
    let mut minutes = Vec::new();
    let mut sealed = |step: Step| {
        if step == Step::PeriodWritten(Period::Hour) && minutes.is_empty() {
            let files = minute_files(&path).into_iter();
            minutes.extend(files.map(|file| (std::fs::read(&file).unwrap(), file)));
        }
        Ok(())
    };
    for _pass in 0..6 {
        process.sealer.pass(&mac.reading(), &mut sealed).unwrap();
    }
    drop(process);
    for (bytes, file) in minutes {
        std::fs::write(file, bytes).unwrap();
    }
    let built = period_files(&path);
    assert_eq!(built.len(), 6);
    for (file, period) in &built {
        if file.starts_with(path.join("2026-12-01")) {
            let mut bytes = std::fs::read(file).unwrap();
            assert_eq!(bytes[..8], period.magic());
            bytes[7] -= 1;
            std::fs::write(file, bytes).unwrap();
        }
    }

    let mut started = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();
    let left = period_files(&path);
    for _pass in 0..3 {
        started.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }

    assert_eq!(left.len(), 4, "{left:?}");
    assert_eq!(day_places(&path), Some((1 << 10) | (1 << 11)));
    let again = period_files(&path);
    assert_eq!(again.len(), 6);
    for (file, period) in again {
        let file = std::fs::File::open(file).unwrap();
        assert!(PeriodFile::read(&file, period).is_ok());
    }
}

/// The hours the newest day file of 2026-12-01 holds, as its header's bits.
fn day_places(path: &std::path::Path) -> Option<u64> {
    let newest = files(path)
        .into_iter()
        .filter_map(|(date, name)| match name_parse(&date, &name) {
            Ok(FileName::Day { stamp, .. }) if date == "2026-12-01" => Some((stamp, name)),
            _ => None,
        })
        .max()?;
    let file = std::fs::File::open(path.join("2026-12-01").join(newest.1)).unwrap();
    Some(
        PeriodFile::read(&file, Period::Day)
            .unwrap()
            .header()
            .places,
    )
}

#[test]
fn a_foreign_name_in_the_oldest_day_directory_holds_back_no_later_day_s_retention() {
    // Goal: a file the process did not write, such as Finder's, stops no retention, so the
    // disk does not grow past the period (AC #3; docs/recording-format.md, Listing directories).
    // Method: with a period of ten minutes, record two minutes on one day and two the next, put
    // `.DS_Store` in the first day's directory, let the period pass, and pass three times.
    let scratch = Scratch::new("foreign-retention");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 600);
    seconds(&mut process, &mut mac, 0, 8, 20);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    std::fs::write(path.join("2026-12-01").join(".DS_Store"), b"").unwrap();
    mac.wait(86_400);
    seconds(&mut process, &mut mac, 8, 8, 20);
    process.appender.close();
    mac.wait(11 * 60);

    for _pass in 0..3 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }

    assert_eq!(
        files(&path),
        vec![("2026-12-01".to_owned(), ".DS_Store".to_owned())]
    );
}

#[test]
fn a_start_leaves_alone_a_long_dot_name_and_finder_s_file_in_open() {
    // Goal: a name in `open/` the process did not write neither stops a start nor is deleted
    // (docs/recording-format.md, Listing directories).
    // Method: put `.DS_Store` and a dot name longer than any the process writes in `open/`, and
    // start.
    let scratch = Scratch::new("foreign-open");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(MORNING);
    drop(Process::start(&path, &mac, run(1), &mut no_steps).unwrap());
    let long = format!(".{}", "a".repeat(120));
    std::fs::write(path.join("open").join(".DS_Store"), b"").unwrap();
    std::fs::write(path.join("open").join(&long), b"").unwrap();

    let started = Process::start(&path, &mac, run(2), &mut no_steps);

    let mut left = names(&path.join("open"));
    left.sort();
    assert!(started.is_ok());
    assert_eq!(left, vec![".DS_Store".to_owned(), long]);
}

/// Makes the descriptor this process holds of the file at `path` refuse writes, as a failing
/// disk's writes fail, by putting a read-only descriptor of the file in its place.
fn writes_refused(path: &std::path::Path) {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn fcntl(descriptor: i32, command: i32, ...) -> i32;
        fn dup2(from: i32, to: i32) -> i32;
    }
    // F_GETPATH and MAXPATHLEN of <sys/fcntl.h> and <sys/param.h>.
    const F_GETPATH: i32 = 50;
    let canonical = std::fs::canonicalize(path).unwrap();
    let held = (3..1_024)
        .find(|&descriptor| {
            let mut buffer = [0_u8; 1_024];
            // SAFETY: F_GETPATH writes at most MAXPATHLEN (1,024) bytes into the buffer.
            let status = unsafe { fcntl(descriptor, F_GETPATH, buffer.as_mut_ptr()) };
            let length = buffer.iter().position(|&byte| byte == 0).unwrap_or(0);
            status == 0 && buffer[..length] == *canonical.as_os_str().as_encoded_bytes()
        })
        .unwrap();
    let read_only = std::fs::File::open(path).unwrap();
    // SAFETY: both descriptors are open, and the one replaced is the appender's alone.
    assert_eq!(unsafe { dup2(read_only.as_raw_fd(), held) }, held);
}

#[test]
fn a_write_error_other_than_a_full_disk_is_a_gap_and_appending_goes_on() {
    // Goal: a write that fails for a reason other than a full disk costs its second alone and
    // ends no recording (docs/recording-format.md, When a write fails).
    // Method: append two seconds, make the appender's descriptor of its open file refuse
    // writes, append one, append two more, and read the recording.
    let scratch = Scratch::new("write-error");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 2, 1);
    let open = path.join("open").join(&names(&path.join("open"))[0]);
    let mut second = Second::new();
    second_at(&mut second, &mac, 2, 3);
    mac.wait(1);

    writes_refused(&open);
    assert_eq!(process.appender.position(1).part, Some(0));
    let refused = process.appender.append(&second, super::harness::programs);
    assert_eq!(process.appender.position(2).part, None);
    seconds(&mut process, &mut mac, 3, 2, 1);

    let read = read_seconds(&path, &|_| false);
    let ticks: Vec<u64> = read.keys().map(|&(_, _, tick)| tick).collect();
    assert!(matches!(refused, Outcome::Gap { .. }), "{refused:?}");
    assert_eq!(ticks, [0, 1, 3, 4]);
}

#[test]
fn a_file_rewound_after_a_torn_write_takes_the_next_record_where_its_last_whole_one_ended() {
    // Goal: appending again after a failed write leaves no run of zeros, which would end
    // recovery at the hole (docs/recording-format.md, When a write fails).
    // Method: write 100 bytes, rewind to 40 as after a torn record, write 10, read the file.
    use std::io::Write;
    let scratch = Scratch::new("rewind");
    let mut file = std::fs::File::create(scratch.0.join("open")).unwrap();
    file.write_all(&[1; 100]).unwrap();

    super::append::rewind(&mut file, 40).unwrap();
    file.write_all(&[2; 10]).unwrap();

    let bytes = std::fs::read(scratch.0.join("open")).unwrap();
    assert_eq!(bytes.len(), 50);
    assert_eq!(&bytes[40..], &[2; 10]);
}

/// The notices `process`'s sealer has kept since they were last read.
fn notices_of(process: &mut Process) -> Vec<super::Notice> {
    let mut notices = Vec::new();
    process.sealer.notices(|notice| notices.push(notice));
    notices
}

/// The path of the open file of part `part` in the recording at `path`.
fn open_part(path: &std::path::Path, part: u32) -> std::path::PathBuf {
    let ending = format!("-{part}.open");
    let name = names(&path.join("open"))
        .into_iter()
        .find(|name| name.ends_with(&ending))
        .unwrap();
    path.join("open").join(name)
}

/// Sets the mode of the file or directory at `path`.
fn mode_set(path: &std::path::Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_seal_that_fails_is_tried_at_the_next_two_passes_then_left() {
    // Goal: a seal that keeps failing costs three tries and no more (docs/recording-format.md,
    // When a seal step fails).
    // Method: close an open file, make it unreadable, and pass four times.
    let scratch = Scratch::new("seal-retry");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 4, 20);
    let closed = open_part(&path, 0);
    mode_set(&closed, 0o000);

    for _pass in 0..4 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }

    let notices = notices_of(&mut process);
    let failed = notices
        .iter()
        .filter(|notice| matches!(notice, super::Notice::SealFailed { part: 0, .. }))
        .count();
    mode_set(&closed, 0o600);
    assert_eq!(failed, 3);
    assert!(notices.contains(&super::Notice::SealDropped { part: 0 }));
}

#[test]
fn a_seal_left_after_three_tries_holds_back_no_hour_or_day_file() {
    // Goal: one open file that cannot be sealed stops no build, so a long run keeps its hour
    // and day files (docs/recording-format.md, Building one).
    // Method: close an open file of 10:01, make it unreadable, pass three times, then record
    // into the next hour and the next day and pass until both have ended.
    let scratch = Scratch::new("seal-dropped");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 7 * 86_400);
    seconds(&mut process, &mut mac, 0, 6, 20);
    let closed = open_part(&path, 0);
    mode_set(&closed, 0o000);
    for _pass in 0..3 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    mac.wait(3_600);
    seconds(&mut process, &mut mac, 6, 2, 30);

    for _pass in 0..3 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    let hour = hour_places(&path);
    mac.wait(86_400);
    seconds(&mut process, &mut mac, 8, 2, 30);
    for _pass in 0..3 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }

    mode_set(&closed, 0o600);
    assert_eq!(hour, Some(1 << 2));
    assert_eq!(day_places(&path), Some((1 << 10) | (1 << 11)));
}

#[test]
fn an_open_file_whose_header_names_another_part_is_left_alone() {
    // Goal: a copy of an open file under another name is never sealed as a second minute, so
    // no second is taken twice, and holds no minute a run of the process failed to save, so it
    // is left alone as a name the process does not write is, and no seal is dropped
    // (docs/recording-format.md, Recovery, When a seal step fails).
    // Method: record a minute, copy its open file under part 7's name, and start again.
    let scratch = Scratch::new("misnamed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 3, 1);
    drop(process);
    let original = open_part(&path, 0);
    let copy = path
        .join("open")
        .join(format!("10-01Z-{}-7.open", "01".repeat(16)));
    std::fs::copy(&original, &copy).unwrap();

    let mut started = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();

    let minute_files = files(&path)
        .iter()
        .filter(|(_, name)| extension(name) == "minute")
        .count();
    let notices = notices_of(&mut started);
    assert!(notices.contains(&super::Notice::OpenFileMisnamed));
    assert_eq!(started.sealer.seals_dropped(), 0, "{notices:?}");
    assert_eq!(minute_files, 1);
    started.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(copy.exists());
    assert_eq!(started.sealer.cleanup(), Some(super::Cleanup::default()));
}

#[test]
fn every_dropped_seal_is_counted_past_the_notices_a_sealer_keeps() {
    // Goal: the app hears of a minute left unsealed however many notices came before it, since
    // the notices a sealer keeps until they are read have a bound (docs/recording-format.md,
    // What the process tells the app).
    // Method: leave 40 closed open files no start can read, each of which a recovery reports
    // failed and dropped, 80 notices past the bound, and start again.
    let scratch = Scratch::new("dropped-counted");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 0..40 {
        second_at(&mut second, &mac, tick, 3);
        process.append(&second);
        mac.wait(1);
        mac.step_wall(-2);
    }
    process.appender.end();
    drop(process);
    let opens: Vec<std::path::PathBuf> = (0..40).map(|part| open_part(&path, part)).collect();
    for open in &opens {
        mode_set(open, 0o000);
    }

    let mut started = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();

    let dropped = started.sealer.seals_dropped();
    let notices = notices_of(&mut started);
    started.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let waiting = notices_of(&mut started);
    for open in &opens {
        mode_set(open, 0o600);
    }
    assert!(
        notices.contains(&super::Notice::NoticesDropped),
        "{notices:?}"
    );
    assert_eq!(dropped, 40);
    assert!(notices.contains(&super::Notice::SealBacklog {
        count: 40,
        oldest_seconds: 0,
    }));
    assert!(!waiting.iter().any(|notice| matches!(
        notice,
        super::Notice::Failed {
            step: super::PassStep::Delete,
            ..
        }
    )));
}

#[test]
fn a_period_that_does_not_read_deletes_nothing_and_is_reported() {
    // Goal: a damaged period file never deletes a reading (docs/recording-format.md,
    // Retention).
    // Method: seal two minutes, leaving the third open, write text that is no period, let a
    // week pass, and pass.
    let scratch = Scratch::new("period-unread");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 8, 20);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    std::fs::write(path.join("period"), b"a week").unwrap();
    mac.wait(7 * 86_400);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let minute_files = files(&path)
        .iter()
        .filter(|(_, name)| extension(name) == "minute")
        .count();
    let unread = notices_of(&mut process)
        .iter()
        .any(|notice| matches!(notice, super::Notice::PeriodUnread(_)));
    assert!(unread);
    assert_eq!(minute_files, 2);
}

#[test]
fn a_start_builds_an_ended_hour_before_its_first_pass() {
    // Goal: a process builds the files of ended hours from its start, and not only from its first
    // pass a minute later (docs/recording-format.md, Recovery).
    // Method: record two minutes of 10:00, stop as a crash would, and start at 11:03.
    let scratch = Scratch::new("start-build");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 6, 20);
    drop(process);
    mac.wait(3_600);

    let started = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();

    assert_eq!(hour_places(&path), Some((1 << 1) | (1 << 2)));
    drop(started);
}

#[test]
fn recording_can_resume_after_recovery_before_the_ended_hour_and_day_are_built() {
    // Goal: a restart can append with its settled clock while both summaries are still pending.
    // Method: leave a previous day's part open, recover, append a tick, then build before any pass.
    let scratch = Scratch::new("prepared-start");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 7 * 86_400);
    seconds(&mut process, &mut mac, 0, 2, 30);
    drop(process);
    mac.wait(86_400);

    let mut restarted = prepared(&path, &mac);
    assert!(super::harness::open_listing(&path).is_empty());
    assert_eq!(hour_places(&path), None);
    assert_eq!(day_places(&path), None);
    seconds(&mut restarted, &mut mac, 0, 1, 1);
    assert_eq!(read_seconds(&path, &|_| false).len(), 3);
    restarted
        .sealer
        .build_at_start(&mac.reading(), &mut no_steps)
        .unwrap();

    assert_eq!(hour_places(&path), Some(1 << 1));
    assert_eq!(day_places(&path), Some(1 << 10));
    assert_eq!(restarted.sealer.cleanup(), None);
}

#[test]
fn a_closed_part_from_a_clock_step_holds_the_startup_hour_until_the_seal() {
    // Goal: the initial builder sees parts closed while the seal thread was starting.
    // Method: return to the pending hour to append, then close and advance past it again.
    let scratch = Scratch::new("prepared-step");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 2, 30);
    drop(process);
    mac.wait(3_600);
    let mut restarted = prepared(&path, &mac);
    mac.step_wall(-3_600);
    seconds(&mut restarted, &mut mac, 0, 1, 1);
    restarted.appender.close();
    mac.step_wall(3_600);

    restarted
        .sealer
        .build_at_start(&mac.reading(), &mut no_steps)
        .unwrap();

    assert_eq!(hour_places(&path), None);
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();
    assert_eq!(hour_places(&path), Some((1 << 1) | (1 << 2)));
}

#[test]
fn closing_a_part_during_the_startup_hour_holds_the_day_until_the_seal() {
    // Goal: a clock step during the hour build cannot leave the day short of a minute.
    // Method: close a part in the previous day between the hour and day builds.
    let scratch = Scratch::new("prepared-day");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 7 * 86_400);
    seconds(&mut process, &mut mac, 0, 2, 30);
    drop(process);
    mac.wait(86_400);
    let mut restarted = prepared(&path, &mac);
    let mut second = Second::new();

    restarted
        .sealer
        .build_at_start(&mac.reading(), &mut |step| {
            if step == Step::PeriodReplacedDeleted(Period::Hour) {
                mac.step_wall(-86_400);
                second_at(&mut second, &mac, 0, 3);
                let written = restarted.appender.append(&second, super::harness::programs);
                assert_eq!(written, Outcome::Written);
                restarted.appender.close();
                mac.step_wall(86_400);
            }
            Ok(())
        })
        .unwrap();

    assert_eq!(hour_places(&path), Some(1 << 1));
    assert_eq!(day_places(&path), None);
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();
    assert_eq!(hour_places(&path), Some((1 << 1) | (1 << 2)));
    assert_eq!(day_places(&path), Some(1 << 10));
}

#[test]
fn a_part_that_ends_with_its_day_before_the_first_build_holds_the_day_until_the_seal() {
    // Goal: a run that starts just before midnight leaves its first minute out of no day file.
    // Method: build an hour of a day, start again in the day's last minute, and end that minute
    // and the day before the first build.
    let scratch = Scratch::new("prepared-midnight");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 7 * 86_400);
    seconds(&mut process, &mut mac, 0, 1, 3_600);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    drop(process);
    mac.wait(12 * 3_600 + 58 * 60);
    let mut restarted = prepared(&path, &mac);
    seconds(&mut restarted, &mut mac, 0, 1, 60);
    restarted.appender.close();

    restarted
        .sealer
        .build_at_start(&mac.reading(), &mut no_steps)
        .unwrap();

    assert_eq!(day_places(&path), None);
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();
    assert_eq!(day_places(&path), Some((1 << 10) | (1 << 23)));
}

/// A second run ready to record before its seal thread starts.
fn prepared(path: &std::path::Path, mac: &Mac) -> Process {
    let recording = Recording::open(path).unwrap();
    let run = super::Run {
        identity: run(2),
        boot: mac.boot,
        shared: super::Shared::new(),
    };
    let sealer = super::Sealer::prepare(
        &recording,
        run.clone(),
        super::InProcessBuild,
        &mac.reading(),
        &mut no_steps,
    )
    .unwrap();
    let start = super::AppenderStart {
        retention_offset_ns: sealer.clock().offset_ns(),
        facts: &crate::test_files::FACTS_NONE,
    };
    let appender = super::Appender::new(&recording, run.clone(), &start).unwrap();
    Process {
        recording,
        appender,
        sealer,
        run: run.identity,
    }
}

#[test]
fn a_seal_whose_rename_fails_deletes_its_temporary_file() {
    // Goal: a failed seal leaves nothing in `open/` but the open file it tries again
    // (docs/recording-format.md, When a seal step fails).
    // Method: make the day's directory refuse new names, close an open file and pass.
    let scratch = Scratch::new("rename-failed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let day = path.join("2026-12-01");
    std::fs::create_dir(&day).unwrap();
    // A name the process does not write keeps retention from deleting the empty directory.
    std::fs::write(day.join(".DS_Store"), b"").unwrap();
    mode_set(&day, 0o500);
    seconds(&mut process, &mut mac, 0, 4, 20);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let mut left = names(&path.join("open"));
    left.sort();
    mode_set(&day, 0o700);
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(
        left.iter().all(|name| extension(name) == "open"),
        "{left:?}"
    );
}

#[test]
fn retention_deletes_hour_and_day_files_whose_stamps_have_passed() {
    // Goal: a summary file is deleted by its stamp as a minute file is (AC #3;
    // docs/recording-format.md, Retention).
    // Method: build a day of two hours under a week's period, cut the period to ten minutes,
    // let an hour pass and pass.
    let scratch = Scratch::new("summary-retention");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 7 * 86_400);
    seconds(&mut process, &mut mac, 0, 2, 30);
    mac.wait(3_600);
    seconds(&mut process, &mut mac, 2, 2, 30);
    mac.wait(86_400);
    seconds(&mut process, &mut mac, 4, 2, 30);
    for _pass in 0..4 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    let built = files(&path);
    period_set(&path, 600);
    process.appender.close();
    mac.wait(3_600);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let of = |files: &[(String, String)], kind: &str| {
        files
            .iter()
            .filter(|(_, name)| extension(name) == kind)
            .count()
    };
    assert_eq!(of(&built, "hour"), 2);
    assert_eq!(of(&built, "day"), 1);
    assert_eq!(files(&path), Vec::<(String, String)>::new());
}

#[test]
fn an_hour_of_more_minute_files_than_a_build_reads_counts_the_rest() {
    // Goal: an hour build past its bound of 120 minute files says how many it left out, and
    // keeps the same ones whatever order the directory lists them in
    // (docs/recording-format.md, Building one).
    // Method: from 10:30, set the wall clock back a second at each of 125 ticks, so each opens
    // a new part and a minute file of its own, let the hour end, and pass until it is built.
    let scratch = Scratch::new("inputs-past-bound");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    mac.wait(29 * 60);
    let mut second = Second::new();
    for tick in 0..125 {
        second_at(&mut second, &mac, tick, 1);
        process.append(&second);
        mac.wait(1);
        mac.step_wall(-2);
    }
    process.appender.close();
    mac.wait(3_600);

    for _pass in 0..40 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }

    let left_out = notices_of(&mut process)
        .into_iter()
        .find_map(|notice| match notice {
            super::Notice::BuildLeftOut { left_out, .. } => Some(left_out),
            _ => None,
        });
    assert_eq!(
        hour_header(&path).map(|header| header.left_out.inputs),
        Some(5)
    );
    assert_eq!(left_out.map(|left_out| left_out.inputs), Some(5));
}

/// The header of the newest hour file of 10:00 on 2026-12-01.
fn hour_header(path: &std::path::Path) -> Option<crate::period::PeriodHeader> {
    let hour = day_of_date("2026-12-01").unwrap() * 24 + 10;
    let newest = files(path)
        .into_iter()
        .filter_map(|(date, name)| match name_parse(&date, &name) {
            Ok(FileName::Hour { wall_hour, stamp }) if wall_hour == hour => Some((stamp, name)),
            _ => None,
        })
        .max()?;
    let file = std::fs::File::open(path.join("2026-12-01").join(newest.1)).unwrap();
    Some(
        PeriodFile::read(&file, Period::Hour)
            .unwrap()
            .header()
            .clone(),
    )
}

#[test]
fn an_append_allocates_nothing_within_a_minute_or_into_the_next() {
    // Goal: the acquisition thread appends every tick, so an append may not allocate, whether
    // it adds to the open file or opens the next (coding-style.md, Memory).
    // Method: append a second, then count the allocator's calls of an append to the same file
    // and of one that opens the next minute's.
    let scratch = Scratch::new("append-allocations");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 0, 3);
    process.append(&second);
    mac.wait(1);
    second_at(&mut second, &mac, 1, 3);
    let mut next = Second::new();
    let mut later = mac;
    later.wait(60);
    second_at(&mut next, &later, 2, 3);

    let within = crate::allocator_count::allocator_calls_in(|| {
        process.append(&second);
    });
    let into_next = crate::allocator_count::allocator_calls_in(|| {
        process.append(&next);
    });

    assert_eq!(within, 0);
    assert_eq!(into_next, 0);
}

#[test]
fn a_seal_pass_allocates_nothing() {
    // Goal: the seal thread passes every minute in the recording process, so a pass may not
    // allocate (coding-style.md, Memory).
    // Method: record two minutes, pass once, record two more, and count the allocator's calls
    // of a pass that seals a minute, resting as it does, runs retention and saves the clock.
    let scratch = Scratch::new("seal-allocations");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let hand = Hand::busy();
    let pace = Pace::new(Box::new(Arc::clone(&hand)), 2_000);
    process.sealer = process.sealer.paced(pace);
    seconds(&mut process, &mut mac, 0, 6, 20);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 6, 6, 20);
    let now = mac.reading();
    let minute_files = |path: &std::path::Path| {
        files(path)
            .iter()
            .filter(|(_, name)| extension(name) == "minute")
            .count()
    };
    let before = minute_files(&path);

    let calls = crate::allocator_count::allocator_calls_in(|| {
        process.sealer.pass(&now, &mut no_steps).unwrap();
    });

    assert_eq!(calls, 0);
    assert_eq!(minute_files(&path), before + 2);
}

/// A builder whose builds of one hour fail, as one whose disk refuses its output would, and
/// whose others are built in the test's process.
struct FailingBuild {
    hour: u64,
}

impl Build for FailingBuild {
    fn build(
        &mut self,
        recording: &std::path::Path,
        request: &super::BuildRequest<'_>,
    ) -> std::io::Result<Option<crate::period::LeftOut>> {
        if request.period == Period::Hour && request.name.start == self.hour {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        super::InProcessBuild.build(recording, request)
    }
}

#[test]
fn a_build_that_fails_three_times_is_dropped_and_its_day_built_without_it() {
    // Goal: a build that keeps failing costs three tries and leaves its hour to its minute
    // files, and its day is built from its other hours (docs/recording-format.md, Building one,
    // Which days get a file).
    // Method: with a builder whose builds of 10:00 fail, record a minute of 10:00 and one of
    // 11:00, let both hours and then the day end, and pass until the day is built.
    let scratch = Scratch::new("build-dropped");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let recording = Recording::open(&path).unwrap();
    period_set(&path, 7 * 86_400);
    let run = super::Run {
        identity: run(1),
        boot: mac.boot,
        shared: super::Shared::new(),
    };
    let builder = FailingBuild {
        hour: day_of_date("2026-12-01").unwrap() * 24 + 10,
    };
    let mut sealer = super::Sealer::start(
        &recording,
        run.clone(),
        builder,
        &mac.reading(),
        &mut no_steps,
    )
    .unwrap();
    let start = super::AppenderStart {
        retention_offset_ns: sealer.clock().offset_ns(),
        facts: &crate::test_files::FACTS_NONE,
    };
    let mut appender = super::Appender::new(&recording, run, &start).unwrap();
    let mut second = Second::new();
    for tick in 0..2 {
        second_at(&mut second, &mac, tick, 3);
        appender.append(&second, super::harness::programs);
        mac.wait(3_600);
    }
    appender.close();
    mac.wait(86_400);

    for _pass in 0..6 {
        sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }

    let mut notices = Vec::new();
    sealer.notices(|notice| notices.push(notice));
    let failed = notices
        .iter()
        .filter(|notice| matches!(notice, super::Notice::BuildFailed { .. }))
        .count();
    let dropped = notices.iter().any(|notice| {
        matches!(
            notice,
            super::Notice::BuildDropped {
                period: Period::Hour,
                ..
            }
        )
    });
    assert_eq!(failed, 3, "{notices:?}");
    assert!(dropped, "{notices:?}");
    assert_eq!(hour_places(&path), None);
    assert_eq!(day_places(&path), Some(1 << 11));
}

#[test]
fn a_seal_whose_write_fails_deletes_its_temporary_file() {
    // Goal: a failed write of the minute file leaves nothing in `open/` but the open file it
    // tries again, so a full disk keeps no partial minute holding the room the recording needs
    // (docs/recording-format.md, When a seal step fails).
    // Method: append a second whose resident bytes no minute's sums hold, which fails the seal
    // as it writes, then three more 20 s apart, close the minute's part, and pass.
    let scratch = Scratch::new("write-failed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 0, 3);
    second.processes[0].usage.values[RESIDENT_BYTES] = 1 << 60;
    process.append(&second);
    mac.wait(20);
    seconds(&mut process, &mut mac, 1, 3, 20);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let left = names(&path.join("open"));
    assert!(
        notices_of(&mut process).contains(&super::Notice::SealFailed {
            part: 0,
            error: std::io::ErrorKind::InvalidData,
        })
    );
    assert_eq!(left.len(), 2, "{left:?}");
    assert_eq!(open_parts(&left), [0, 1], "{left:?}");
}

/// The parts of the minute files in the recording at `path`, in order.
fn minute_parts(path: &std::path::Path) -> Vec<u32> {
    let mut parts: Vec<u32> = files(path)
        .iter()
        .filter_map(|(date, name)| match name_parse(date, name) {
            Ok(FileName::Minute { part, .. }) => Some(part),
            _ => None,
        })
        .collect();
    parts.sort_unstable();
    parts
}

/// The parts of the open files among `names`, in order.
fn open_parts(names: &[String]) -> Vec<u32> {
    let mut parts: Vec<u32> = names
        .iter()
        .filter_map(|name| match name_parse("open", name) {
            Ok(FileName::Open { part, .. }) => Some(part),
            _ => None,
        })
        .collect();
    parts.sort_unstable();
    parts
}

#[test]
fn a_seal_whose_temporary_file_does_not_delete_reports_its_own_failure() {
    // Goal: a seal that fails reports why it failed, and a temporary file it then cannot delete
    // is reported apart, never in the seal's place (docs/recording-format.md, When a seal step
    // fails).
    // Method: once the minute file is written, delete the day's empty directory, so the rename
    // finds no directory, and put a directory with a file in it in the temporary file's place,
    // which no unlink deletes, then pass.
    let scratch = Scratch::new("cleanup-failed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 4, 20);
    let open = path.join("open");
    let day = path.join("2026-12-01");
    let mut undeletable = |step| {
        if step == Step::MinuteWritten {
            let temporary = names(&open)
                .into_iter()
                .find(|name| extension(name) == "tmp")
                .unwrap();
            std::fs::remove_dir(&day).unwrap();
            std::fs::remove_file(open.join(&temporary)).unwrap();
            std::fs::create_dir(open.join(&temporary)).unwrap();
            std::fs::write(open.join(&temporary).join("kept"), b"").unwrap();
        }
        Ok(())
    };

    process
        .sealer
        .pass(&mac.reading(), &mut undeletable)
        .unwrap();

    let notices = notices_of(&mut process);
    assert!(
        notices.contains(&super::Notice::SealFailed {
            part: 0,
            error: std::io::ErrorKind::NotFound,
        }),
        "{notices:?}"
    );
    assert!(
        notices.contains(&super::Notice::Failed {
            step: super::PassStep::Delete,
            error: std::io::ErrorKind::PermissionDenied,
        }),
        "{notices:?}"
    );
}

#[test]
#[should_panic(expected = "facts_decode")]
fn an_appender_given_bytes_that_are_not_encoded_facts_fails_to_start() {
    // Goal: a seal refuses a minute whose facts fail their checks, so an appender given such
    // bytes would leave every minute of its run unsealed, and it stops as it starts instead.
    // Method: make an appender whose facts are bytes no facts encoder writes.
    let scratch = Scratch::new("appender-facts");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(MORNING);
    let process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let start = super::AppenderStart {
        retention_offset_ns: 0,
        facts: b"Mac17,8",
    };
    let run_other = super::Run {
        identity: run(2),
        boot: mac.boot,
        shared: super::Shared::new(),
    };

    let _appender = super::Appender::new(&process.recording, run_other, &start);
}

#[test]
fn an_open_file_whose_seconds_lie_past_the_clock_s_range_is_left_and_reported() {
    // Goal: an open file whose header places its seconds past the stamps a name holds is never
    // sealed under a name no reader or retention pass takes, and never stops the process
    // (docs/recording-format.md, When a seal step fails).
    // Method: append two seconds under a retention offset of the most an i64 holds, close the
    // file, and pass.
    let scratch = Scratch::new("stamp-past");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let start = super::AppenderStart {
        retention_offset_ns: i64::MAX,
        facts: &crate::test_files::FACTS_NONE,
    };
    let run_far = super::Run {
        identity: run(2),
        boot: mac.boot,
        shared: super::Shared::new(),
    };
    let mut far = super::Appender::new(&process.recording, run_far, &start).unwrap();
    let mut second = Second::new();
    for tick in 0..2 {
        second_at(&mut second, &mac, tick, 3);
        far.append(&second, super::harness::programs);
        mac.wait(1);
    }
    far.close();
    drop(far);
    drop(process);

    let started = Process::start(&path, &mac, run(3), &mut no_steps);

    let mut started = started.unwrap();
    let notices = notices_of(&mut started);
    assert!(
        notices.contains(&super::Notice::OpenFileMisnamed),
        "{notices:?}"
    );
    assert_eq!(
        names(&path.join("open"))
            .iter()
            .filter(|name| name.contains(&"02".repeat(16)))
            .count(),
        1
    );
}

#[test]
fn a_pass_seals_no_more_once_its_run_has_ended() {
    // Goal: a pass under way when the run ends stops after the seal it is in, so a stop waits
    // for one seal and not a pass's backlog, and the stop's pass comes within the app's quit
    // deadline (docs/recording-format.md, Which thread seals, The stop's pass).
    // Method: append four seconds each a second earlier on the wall than the one before, so
    // three parts are closed, and end the run as the pass renames its first minute file.
    let scratch = Scratch::new("pass-ended");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 0..4 {
        second_at(&mut second, &mac, tick, 3);
        process.append(&second);
        mac.wait(1);
        mac.step_wall(-2);
    }
    let Process {
        appender, sealer, ..
    } = &mut process;
    let mut end_at_first_rename = |step: Step| {
        if step == Step::MinuteRenamed {
            appender.end();
        }
        Ok(())
    };

    sealer
        .pass(&mac.reading(), &mut end_at_first_rename)
        .unwrap();

    assert_eq!(minute_parts(&path), [0]);
}

#[test]
fn a_stop_s_pass_seals_the_run_s_last_file_and_leaves_the_rest_to_the_next_start() {
    // Goal: however many closed files wait, the stop's pass seals the file the run closed as it
    // ended, within the app's quit deadline, and leaves the rest to the next start's recovery
    // (docs/recording-format.md, Which thread seals, The stop's pass).
    // Method: append three seconds each a second earlier on the wall than the one before, so
    // each opens a part of its own, close the run, and take the stop's pass.
    let scratch = Scratch::new("stop-pass");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 0..3 {
        second_at(&mut second, &mac, tick, 3);
        process.append(&second);
        mac.wait(1);
        mac.step_wall(-2);
    }
    process.appender.end();

    process
        .sealer
        .pass_last(&mac.reading(), &mut no_steps)
        .unwrap();

    let mut open = names(&path.join("open"));
    open.sort();
    assert_eq!(minute_parts(&path), [2]);
    assert_eq!(process.sealer.sealed_tick(), 2);
    assert_eq!(open.len(), 2, "{open:?}");
    assert!(
        open.iter().all(|name| extension(name) == "open"),
        "{open:?}"
    );
}

#[test]
fn a_trial_rejects_an_existing_recording_substituted_after_creation() {
    // Goal: a replacement between mkdir and open cannot receive a trial tick.
    // Method: give the fresh-root check an unlocked directory holding an old recording.
    let scratch = Scratch::new("trial-replaced");
    let path = recording_path(&scratch.0);
    drop(Recording::open(&path).unwrap());
    let root = crate::directory::Directory::open(&path).unwrap();

    let opened = Recording::create_empty(&path, root);

    assert!(matches!(opened, Err(StartRefusal::DirectoryRefused)));
}

#[test]
fn a_seal_retries_the_whole_file_when_mac_os_refuses_to_reuse_pages() {
    // Seal two large parts, failing the next reuse on the second pass. Its source must
    // survive intact and the retry must publish all its ticks without isolating any damage.
    let scratch = Scratch::new("reuse");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 0..2 {
        second_at(&mut second, &mac, tick, 9_000);
        process.append(&second);
        mac.wait(60);
    }
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 2, 1, 1);
    assert_eq!(open_parts(&names(&path.join("open"))), [1, 2]);

    crate::open_file::fail_next_reuse();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(
        notices_of(&mut process).contains(&super::Notice::SealFailed {
            part: 1,
            error: std::io::ErrorKind::InvalidInput,
        })
    );
    assert_eq!(open_parts(&names(&path.join("open"))), [1, 2]);
    assert!(!path.join("damaged").exists());

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(open_parts(&names(&path.join("open"))), [2]);
    assert_eq!(minute_parts(&path), [0, 1]);
    assert_eq!(read_seconds(&path, &|_| false).len(), 3);
}

#[test]
fn a_refused_page_return_reports_the_error_without_allocating_or_undoing_a_seal() {
    // Refuse the return at the end of a pass. Check both the notice and the sealed minute.
    let scratch = Scratch::new("return-pages");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 4, 20);
    let now = mac.reading();

    crate::open_file::fail_next_release();
    let calls = crate::allocator_count::allocator_calls_in(|| {
        process.sealer.pass(&now, &mut no_steps).unwrap();
    });

    assert_eq!(calls, 0);
    assert!(notices_of(&mut process).contains(&super::Notice::Failed {
        step: super::PassStep::ReturnMemory,
        error: std::io::ErrorKind::InvalidInput,
    }));
    assert_eq!(minute_parts(&path), [0]);
    assert_eq!(read_seconds(&path, &|_| false).len(), 4);
}

#[test]
fn a_short_read_cannot_date_the_backlog_by_an_earlier_tick() {
    // At shutdown leave the first part for the backlog, then refuse the pages for its
    // second tick. The first tick's time would overstate the age by 30 seconds.
    let scratch = Scratch::new("backlog-pages");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 1, 30);
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 9_000);
    process.append(&second);
    mac.wait(30);
    seconds(&mut process, &mut mac, 2, 1, 60);
    process.appender.end();

    crate::open_file::fail_next_reuse();
    process
        .sealer
        .pass_last(&mac.reading(), &mut no_steps)
        .unwrap();

    assert!(notices_of(&mut process).contains(&super::Notice::Failed {
        step: super::PassStep::BacklogRead,
        error: std::io::ErrorKind::InvalidInput,
    }));
    assert_eq!(process.sealer.backlog_age_seconds(), Some(90));
    assert_eq!(read_seconds(&path, &|_| false).len(), 3);
}
