use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use recording_files::directory::Directory;
use recording_files::lifecycle::Recording;
use recording_files::retention::RetentionPeriod;

use collector::recording::control::Control;

use super::{period_carry, recorder_stop};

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
