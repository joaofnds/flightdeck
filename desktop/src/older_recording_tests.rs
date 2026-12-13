use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use recording_files::directory::Directory;
use recording_files::lifecycle::Recording;
use recording_files::retention::RetentionPeriod;

use collector::recording::control::Control;

use collector::recording::{Upgrade, private};

const WEEK_SECONDS: u64 = 7 * 86_400;
const HOUR_SECONDS: u64 = 3_600;

#[test]
fn an_unidentified_root_cannot_set_the_new_recordings_period() {
    // Give an unrelated directory a period but no recording identity.
    let (older, files) = recordings("unidentified");
    private::create_private_dir(&older).unwrap();
    let retention = older.join("retention");
    private::create_private_dir(&retention).unwrap();
    private::atomic_write(&retention, "period", b"604800").unwrap();

    let result = Upgrade::begin(&older, &files);

    assert!(result.is_err());
    assert!(!files.exists());
}

#[test]
fn a_new_files_recording_takes_the_period_the_older_recording_deletes_by() {
    // Goal: the switch keeps the period the user chose, so the files recording deletes by the
    // period the older recording deleted by rather than by the default day.
    // Method: save a week as the older recording saves it, carry it to a files recording that
    // does not exist yet, and read the period the files recording holds.
    let (older, files) = recordings("carried");
    older_period_save(&older, b"604800");

    Upgrade::begin(&older, &files).unwrap();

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

    Upgrade::begin(&older, &files).unwrap();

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

    Upgrade::begin(&older, &files).unwrap();

    assert_eq!(files_period_seconds(&files), HOUR_SECONDS);
}

#[test]
fn without_an_older_recording_the_files_recording_deletes_by_a_day() {
    // Goal: a Mac that never ran the older recording has no period to carry, so the files
    // recording keeps the default.
    // Method: carry from an older recording that does not exist, then read the files
    // recording's period.
    let (older, files) = recordings("no-older");

    Upgrade::begin(&older, &files).unwrap();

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

    let carried = Upgrade::begin(&older, &files);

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
    let (older, files) = recordings("stopped");
    collector::recording::private::create_private_dir(&older).unwrap();
    prior_recorder(&older);

    Upgrade::begin(&older, &files).unwrap();

    assert!(Control::open(&older).unwrap().stopping());
}

#[test]
fn without_an_older_recording_the_switch_asks_nothing_to_stop() {
    // Goal: a Mac that never ran the older recording starts the switched app without an error.
    // Method: ask the stop of an older recording that does not exist.
    let (older, files) = recordings("no-recorder");

    let stopped = Upgrade::begin(&older, &files);

    assert!(stopped.is_ok());
}

#[test]
fn the_effective_period_survives_restart_in_both_preference_orders() {
    // Save conflicting periods, then reopen the actual files writer twice.
    for (old, new) in [(HOUR_SECONDS, WEEK_SECONDS), (WEEK_SECONDS, HOUR_SECONDS)] {
        let (older, files) = recordings(&format!("conflict-{old}"));
        older_period_save(&older, old.to_string().as_bytes());
        files_period_save(&files, new);

        for _launch in 0..2 {
            Upgrade::begin(&older, &files).unwrap();
            let recording = Recording::open(&files).unwrap();
            assert_eq!(files_period_seconds(recording.path()), new);
        }
        assert_eq!(
            fs::read(older.join("retention/period")).unwrap(),
            old.to_string().as_bytes()
        );
    }
}

#[test]
fn a_link_to_another_retention_directory_carries_nothing() {
    // A linked retention directory cannot make an unrelated period authoritative.
    let (older, files) = recordings("linked-period");
    private::create_private_dir(&older).unwrap();
    drop(Control::create(&older).unwrap());
    let other = older.with_extension("other");
    private::create_private_dir(&other).unwrap();
    private::atomic_write(&other, "period", b"60").unwrap();
    std::os::unix::fs::symlink(&other, older.join("retention")).unwrap();

    let result = Upgrade::begin(&older, &files);

    assert!(result.is_err());
    assert!(!files.exists());
}

#[test]
fn a_damaged_new_period_is_never_replaced_on_upgrade() {
    // Damage the explicit setting and check both copies after a refused launch.
    let (older, files) = recordings("bad-new");
    older_period_save(&older, b"3600");
    Recording::open(&files).unwrap();
    private::atomic_write(&files, "period", b"broken").unwrap();

    let result = Upgrade::begin(&older, &files);

    assert!(result.is_err());
    assert_eq!(fs::read(files.join("period")).unwrap(), b"broken");
    assert_eq!(fs::read(older.join("retention/period")).unwrap(), b"3600");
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

    prior_recorder(older);
    private::atomic_write(&retention, "period", digits).unwrap();
}

fn prior_recorder(older: &Path) {
    drop(Control::create(older).unwrap());
    for name in [
        "data",
        "recovery-data",
        "ordinary",
        "observations-known",
        "observations-unknown",
        "terminal",
        "event-fragments",
        "retention",
    ] {
        private::create_private_dir(&older.join(name)).unwrap();
    }
    let identity = collector::recording::read_identity(older).unwrap();
    for (name, kind) in [
        ("foreground", 1_u32),
        ("maintenance", 2),
        ("namespace-state", 0),
    ] {
        let mut bytes = vec![0; if kind == 0 { 256 } else { 4096 }];
        bytes[..8].copy_from_slice(if kind == 0 { b"FDNSP002" } else { b"FDTXN002" });
        bytes[8..12].copy_from_slice(&1_u32.to_be_bytes());
        bytes[12..16].copy_from_slice(&kind.to_be_bytes());
        bytes[16..24].copy_from_slice(&identity.0[0].to_be_bytes());
        bytes[24..32].copy_from_slice(&identity.0[1].to_be_bytes());
        private::atomic_write(older, name, &bytes).unwrap();
    }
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

fn files_period_save(files: &Path, seconds: u64) {
    Recording::open(files).unwrap();

    RetentionPeriod::from_seconds(seconds)
        .unwrap()
        .write(&Directory::open(files).unwrap())
        .unwrap();
}
