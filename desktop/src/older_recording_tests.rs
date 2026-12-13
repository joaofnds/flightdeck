use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use recording_files::directory::Directory;
use recording_files::lifecycle::Recording;
use recording_files::retention::RetentionPeriod;

use collector::recording::control::Control;

use super::{Expiry, Older, newest_modification, period_carry, recorder_stop};

const WEEK_SECONDS: u64 = 7 * 86_400;
const HOUR_SECONDS: u64 = 3_600;

#[test]
fn a_new_files_recording_takes_the_period_the_older_recording_deletes_by() {
    // Goal: the switch keeps the period the user chose, so the files recording deletes by the
    // period the older recording deleted by rather than by the default day.
    // Method: save a week as the older recording saves it, carry it to a files recording that
    // does not exist yet, and read the period the files recording holds.
    let (older, files) = recordings("carried");
    older_period_save(&older, b"604800");

    period_carry(&older, &files).unwrap();

    assert_eq!(files_period_seconds(&files), WEEK_SECONDS);
}

#[test]
fn a_files_recording_the_carry_makes_opens_for_recording() {
    // Goal: the recording process refuses a recording another user may read, so the files
    // recording the carry makes is one it records into.
    // Method: carry a period to a files recording that does not exist yet, then open it for
    // recording.
    let (older, files) = recordings("carried-opens");
    older_period_save(&older, b"604800");

    period_carry(&older, &files).unwrap();

    assert!(Recording::open(&files).is_ok());
}

#[test]
fn a_files_recording_that_holds_a_period_keeps_it() {
    // Goal: a period the files recording holds is the user's choice since the switch, so the
    // older recording's period never replaces it.
    // Method: save an hour to the files recording and a week to the older one, carry, and read
    // the files recording's period.
    let (older, files) = recordings("kept");
    older_period_save(&older, b"604800");
    Recording::open(&files).unwrap();
    RetentionPeriod::from_seconds(HOUR_SECONDS)
        .unwrap()
        .write(&Directory::open(&files).unwrap())
        .unwrap();

    period_carry(&older, &files).unwrap();

    assert_eq!(files_period_seconds(&files), HOUR_SECONDS);
}

#[test]
fn without_an_older_recording_the_files_recording_deletes_by_a_day() {
    // Goal: a Mac that never ran the older recording has no period to carry, so the files
    // recording keeps the default.
    // Method: carry from an older recording that does not exist, then read the files
    // recording's period.
    let (older, files) = recordings("no-older");

    period_carry(&older, &files).unwrap();

    assert_eq!(
        files_period_seconds(&files),
        RetentionPeriod::DEFAULT.seconds()
    );
}

#[test]
fn a_damaged_older_period_is_an_error_and_carries_nothing() {
    // Goal: a period that does not read says nothing of what the user meant, so the carry
    // reports it and the files recording keeps the default rather than a made-up period.
    // Method: save a period that is not a number to the older recording, carry, and read the
    // result and the files recording's period.
    let (older, files) = recordings("damaged");
    older_period_save(&older, b"a week");

    let carried = period_carry(&older, &files);

    assert!(carried.is_err());
    assert_eq!(
        files_period_seconds(&files),
        RetentionPeriod::DEFAULT.seconds()
    );
}

#[test]
fn the_switch_asks_the_older_recording_to_stop() {
    // Goal: a recorder of the version before the switch, which outlives an app killed without
    // a Quit, stops once the switched app starts, so the Mac is read by one collector and the
    // older recording ages out.
    // Method: make the older recording's control file as its recorder does, ask the stop, and
    // read the file.
    let (older, _files) = recordings("stopped");
    collector::recording::private::create_private_dir(&older).unwrap();
    drop(Control::create(&older).unwrap());

    recorder_stop(&older).unwrap();

    assert!(Control::open(&older).unwrap().stopping());
}

#[test]
fn without_an_older_recording_the_switch_asks_nothing_to_stop() {
    // Goal: a Mac that never ran the older recording starts the switched app without an error.
    // Method: ask the stop of an older recording that does not exist.
    let (older, _files) = recordings("no-recorder");

    let stopped = recorder_stop(&older);

    assert!(stopped.is_ok());
}

#[test]
fn the_newest_modification_is_the_latest_time_any_file_of_the_recording_was_written() {
    // Goal: no second the older recording kept was written after the file that holds it, so a
    // deletion by the newest time any of its files was written never comes before its newest
    // second leaves the retention period.
    // Method: write files at three depths, the latest the deepest, and read the newest
    // modification.
    let (older, _files) = recordings("newest-deep");
    older_file_write(&older, "foreground", morning());
    older_file_write(&older, "data/7a54/part", after_morning(60));
    older_file_write(&older, "data/7a54/minutes/a/b", after_morning(120));

    let newest = newest_modification(&older).unwrap();

    assert_eq!(newest, Some(after_morning(120)));
}

#[test]
fn the_stop_request_leaves_the_newest_modification_as_it_was() {
    // Goal: the switch asks the older recording's recorder to stop through its control file at
    // every launch, which records no second, so the request never keeps the recording past its
    // period.
    // Method: make the recording as its recorder does, set its files' times long past, ask the
    // stop, and read the newest modification.
    let (older, _files) = recordings("newest-stop");
    collector::recording::private::create_private_dir(&older).unwrap();
    drop(Control::create(&older).unwrap());
    readings_modified_set(&older, morning());

    recorder_stop(&older).unwrap();

    assert_eq!(newest_modification(&older).unwrap(), Some(morning()));
}

#[test]
fn a_directory_s_time_is_not_a_modification() {
    // Goal: a directory's time moves when its recorder deletes a file from it, which records no
    // second, so only the files' times bound the newest second.
    // Method: write a file at a time long past into a directory made now, and read the newest
    // modification.
    let (older, _files) = recordings("newest-directory");
    older_file_write(&older, "data/7a54/part", morning());

    let newest = newest_modification(&older).unwrap();

    assert_eq!(newest, Some(morning()));
}

#[test]
fn without_an_older_recording_there_is_no_newest_modification() {
    // Goal: a Mac that never ran the older recording has nothing to delete.
    // Method: read the newest modification of an older recording that does not exist.
    let (older, _files) = recordings("newest-none");

    let newest = newest_modification(&older).unwrap();

    assert_eq!(newest, None);
}

#[test]
fn an_older_recording_whose_newest_file_left_the_period_is_deleted() {
    // Goal: the switched app deletes the older recording once its newest second is older than
    // the period the user chose, since the files recording keeps the readings from then on.
    // Method: write a file an hour and a second before the check, keep an hour in the files
    // recording, and check.
    let (older, files) = recordings("expired");
    older_file_write(&older, "foreground", morning());
    files_period_save(&files, HOUR_SECONDS);

    let older_state = Expiry::new(&older, &files).check(after_morning(HOUR_SECONDS + 1));

    assert_eq!(older_state.unwrap(), Older::Gone);
    assert!(!older.exists());
}

#[test]
fn an_older_recording_whose_newest_file_is_within_the_period_is_kept() {
    // Goal: the older recording keeps every second the period still covers, so the user can
    // return to it until the period passes.
    // Method: write a file exactly an hour before the check, keep an hour, and check.
    let (older, files) = recordings("within");
    older_file_write(&older, "foreground", morning());
    files_period_save(&files, HOUR_SECONDS);

    let older_state = Expiry::new(&older, &files).check(after_morning(HOUR_SECONDS));

    assert_eq!(older_state.unwrap(), Older::Kept);
    assert!(older.exists());
}

#[test]
fn a_period_shortened_since_the_last_check_deletes_at_the_next() {
    // Goal: a period the user shortens in Settings deletes the older recording at the next
    // check, as it deletes the files recording's minutes, without the app restarting.
    // Method: check two hours after the file was written under a day, shorten the period to an
    // hour, and check once the walk interval has passed.
    let (older, files) = recordings("shortened");
    older_file_write(&older, "foreground", morning());
    files_period_save(&files, RetentionPeriod::DEFAULT.seconds());
    let mut expiry = Expiry::new(&older, &files);
    expiry.check(after_morning(2 * HOUR_SECONDS)).unwrap();
    files_period_save(&files, HOUR_SECONDS);

    let older_state = expiry.check(after_morning(3 * HOUR_SECONDS));

    assert_eq!(older_state.unwrap(), Older::Gone);
}

#[test]
fn a_file_written_since_the_last_walk_keeps_the_older_recording() {
    // Goal: a recorder that wrote after the last walk keeps the seconds it wrote, so the
    // deletion reads the files' times again before it deletes rather than trust an old walk.
    // Method: check under an hour half an hour after the first file, write a second file fifty
    // minutes after it, and check once the first file has left the period and the walk is due.
    let (older, files) = recordings("rewritten");
    older_file_write(&older, "foreground", morning());
    files_period_save(&files, HOUR_SECONDS);
    let mut expiry = Expiry::new(&older, &files);
    expiry.check(after_morning(HOUR_SECONDS / 2)).unwrap();
    older_file_write(&older, "data/7a54/part", after_morning(50 * 60));

    let older_state = expiry.check(after_morning(3 * HOUR_SECONDS / 2));

    assert_eq!(older_state.unwrap(), Older::Kept);
    assert!(older.exists());
}

#[test]
fn a_walk_waits_an_hour_after_the_last_one() {
    // Goal: a walk reads the times of every file the older recording holds, two seconds of CPU
    // time on a month of it, so the app walks it at most once an hour however short the period.
    // Method: walk half an hour after the file under an hour, check just after the file leaves
    // the period, and check again an hour after the walk.
    let (older, files) = recordings("walk-interval");
    older_file_write(&older, "foreground", morning());
    files_period_save(&files, HOUR_SECONDS);
    let mut expiry = Expiry::new(&older, &files);
    expiry.check(after_morning(HOUR_SECONDS / 2)).unwrap();

    let early = expiry.check(after_morning(HOUR_SECONDS + 1)).unwrap();
    let due = expiry.check(after_morning(3 * HOUR_SECONDS / 2)).unwrap();

    assert_eq!(early, Older::Kept);
    assert_eq!(due, Older::Gone);
}

#[test]
fn without_an_older_recording_nothing_is_left_to_delete() {
    // Goal: a Mac that never ran the older recording, or whose older recording is deleted, has
    // no check left to make.
    // Method: check an older recording that does not exist.
    let (older, files) = recordings("expiry-none");
    files_period_save(&files, HOUR_SECONDS);

    let older_state = Expiry::new(&older, &files).check(morning());

    assert_eq!(older_state.unwrap(), Older::Gone);
}

/// The older recording and the files recording of the test `label`, neither made yet.
fn recordings(label: &str) -> (PathBuf, PathBuf) {
    let parent = scratch::directory().join(format!("older-recording-{label}"));
    fs::create_dir(&parent).unwrap();

    (
        parent.join("flightdeck.recording"),
        parent.join("recording"),
    )
}

/// Saves `digits` where the older recording keeps its period, `retention/period`.
fn older_period_save(older: &Path, digits: &[u8]) {
    let retention = older.join("retention");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&retention)
        .unwrap();

    fs::write(retention.join("period"), digits).unwrap();
}

/// The period the files recording at `files` deletes by, the default where it does not exist.
fn files_period_seconds(files: &Path) -> u64 {
    match Directory::open(files) {
        Ok(directory) => RetentionPeriod::read(&directory).unwrap().seconds(),
        Err(error) => {
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
            RetentionPeriod::DEFAULT.seconds()
        }
    }
}

/// Writes the file at `relative` inside the older recording at `older`, making its directories,
/// and sets its modification time to `modified`.
fn older_file_write(older: &Path, relative: &str, modified: SystemTime) {
    let path = older.join(relative);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().unwrap())
        .unwrap();
    fs::write(&path, b"reading").unwrap();

    modified_set(&path, modified);
}

/// Sets the modification time of every file the older recording at `older` holds but its control
/// file to `modified`, as if its recorder wrote them then.
fn readings_modified_set(older: &Path, modified: SystemTime) {
    let mut directories = vec![older.to_owned()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                directories.push(entry.path());
            } else if entry.file_name() != "recorder.control" {
                modified_set(&entry.path(), modified);
            }
        }
    }
}

/// Sets the modification time of the file at `path` to `modified`.
fn modified_set(path: &Path, modified: SystemTime) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
}

/// A time the tests write files at, long past, so no file the test writes at the clock's time
/// matches it.
fn morning() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_hours(498_922)
}

/// The time `seconds` after `morning`.
fn after_morning(seconds: u64) -> SystemTime {
    morning() + Duration::from_secs(seconds)
}

/// Saves `seconds` as the period of the files recording at `files`, making it where it is new,
/// as the app's Settings save it.
fn files_period_save(files: &Path, seconds: u64) {
    Recording::open(files).unwrap();

    RetentionPeriod::from_seconds(seconds)
        .unwrap()
        .write(&Directory::open(files).unwrap())
        .unwrap();
}
