use super::*;
use crate::crc32c;
use crate::directory::{Directory, FAIL_SYNC, tests::Scratch};
use crate::lifecycle::sensitive::descriptors::minutes::Reading;
use crate::retention::ClockReading;
use std::ops::Range;

const SOURCE: Source = Source::Files;

/// A choice that saved two scans before the Mac restarted, and its recording.
fn saved() -> (Scratch, Directory, History) {
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    Store::enable_in(&parent, SOURCE, &at(1), RetentionPeriod::DEFAULT).unwrap();
    let mut store = Store::resume_in(&parent, SOURCE, &at(1), RetentionPeriod::DEFAULT)
        .unwrap()
        .unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    (scratch, parent, history)
}

/// The clock `second` seconds after the restart, which starts the continuous clock anew.
fn after_restart(second: u64) -> ClockReading {
    ClockReading {
        boot: 2,
        wall_ns: at(second + 100).wall_ns,
        ..at(second)
    }
}

fn resume(parent: &Directory, second: u64) -> Result<Option<Store>, Error> {
    Store::resume_in(
        parent,
        SOURCE,
        &after_restart(second),
        RetentionPeriod::DEFAULT,
    )
}

/// Replaces every byte of `field` in `file` and makes its checksum agree.
fn replace_field(file: &Path, field: Range<usize>) {
    let mut bytes = std::fs::read(file).unwrap();
    bytes[field].fill(u8::MAX);
    let end = bytes.len() - 4;
    let check = crc32c(&bytes[..end]).to_le_bytes();
    bytes[end..].copy_from_slice(&check);
    std::fs::write(file, bytes).unwrap();
}

/// Makes every saved file name another device, as one written before a restart can.
fn renumber_devices(root: &Path) {
    replace_field(&root.join("allow-files"), 1..9);
    replace_field(&root.join("allow-files"), 37..45);
    for entry in std::fs::read_dir(root.join("trial-paths")).unwrap() {
        replace_field(&entry.unwrap().path(), 1..9);
    }
}

/// A second of the boot after the restart, and the scan of no open files taken in it.
fn save_after_restart(store: &mut Store) -> Place {
    let place = Place {
        boot: 2,
        wall_ns: after_restart(2).wall_ns,
        ..PLACE
    };
    let processes = [Observation {
        identity: PROCESS,
        coverage: Coverage::default(),
        count: 0,
        rows: &[],
    }];
    let sample = Sample {
        place,
        sampled_ns: 2 * SECOND,
        interval: Interval {
            first_ns: 2 * SECOND,
            last_ns: 2 * SECOND,
        },
        processes: &processes,
    };
    store
        .save_minute(&store.enroll().unwrap(), &after_restart(3), &[sample])
        .unwrap();
    place
}

fn kept(root: &Path) -> Vec<std::ffi::OsString> {
    let folder = std::fs::read_dir(root.join("trial-paths")).unwrap();
    folder.map(|entry| entry.unwrap().file_name()).collect()
}

#[test]
fn a_choice_outlives_a_restart_of_the_mac_and_what_it_saved_does_not() {
    // Goal: the user chooses once, and no list outlasts the clock that ages it.
    // Method: save two scans and resume the choice on the clock of another boot.
    let (scratch, parent, _) = saved();
    let choice = Store::choice_in(&parent, SOURCE).unwrap();

    let resumed = resume(&parent, 1).unwrap();

    assert!(resumed.unwrap().recording());
    assert!(choice.is_some());
    assert!(Store::choice_in(&parent, SOURCE).unwrap() == choice);
    assert_eq!(kept(&scratch.0), ["access"]);
}

#[test]
fn a_choice_outlives_a_restart_that_numbers_the_disk_anew() {
    // Goal: macOS can give a volume another device number at each restart, and the choice stays.
    // Method: make every saved file name another device, as if written before the restart.
    let (scratch, parent, _) = saved();
    let choice = Store::choice_in(&parent, SOURCE).unwrap();
    renumber_devices(&scratch.0);

    assert!(Store::choice_in(&parent, SOURCE).unwrap() == choice);
    let resumed = resume(&parent, 1).unwrap();

    assert!(resumed.unwrap().recording());
    assert!(Store::choice_in(&parent, SOURCE).unwrap() == choice);
}

#[test]
fn a_choice_saves_and_shows_scans_after_a_restart() {
    // Goal: a choice carried over a restart records as a new one does.
    // Method: save an empty list after the restart and look it up.
    let (_scratch, parent, history) = saved();
    let mut store = resume(&parent, 1).unwrap().unwrap();

    let place = save_after_restart(&mut store);

    let found = look_up(&history, 4, place, 2 * SECOND);
    assert_eq!(found.unwrap().unwrap().count, 0);
}

#[test]
fn a_choice_keeps_the_shorter_period_after_a_restart() {
    // Goal: a user who keeps an hour never finds older lists because the Mac restarted.
    // Method: resume with an hour's period after the restart and look up a scan two hours later.
    let (_scratch, parent, history) = saved();
    let hour = RetentionPeriod::from_seconds(60 * 60).unwrap();
    let resumed = Store::resume_in(&parent, SOURCE, &after_restart(1), hour).unwrap();
    let place = save_after_restart(&mut resumed.unwrap());

    let found = look_up(&history, 2 * 60 * 60, place, 2 * SECOND);

    assert!(matches!(found, Err(Error::Expired)));
}

#[test]
fn a_restart_interrupted_at_any_sync_keeps_the_choice() {
    // Goal: a disk that refuses a write after a restart never turns a choice off.
    // Method: fail each sync of the first resume in turn and resume again after it.
    let mut failures = 0;
    for sync in 1..=8 {
        let (scratch, parent, _) = saved();
        let choice = Store::choice_in(&parent, SOURCE).unwrap();
        FAIL_SYNC.set(sync);
        let interrupted = resume(&parent, 1);
        let reached = FAIL_SYNC.replace(0) == 0;
        assert_eq!(interrupted.is_err(), reached, "sync {sync}");
        failures += usize::from(reached);
        drop(interrupted);

        assert!(Store::choice_in(&parent, SOURCE).unwrap() == choice);
        let resumed = resume(&parent, 2).unwrap();

        assert!(resumed.unwrap().recording(), "sync {sync}");
        assert_eq!(kept(&scratch.0), ["access"], "sync {sync}");
    }

    assert!((1..8).contains(&failures), "{failures} syncs failed");
}

#[test]
fn a_file_the_history_does_not_know_pauses_a_choice_after_a_restart_and_keeps_it() {
    // Goal: nothing records beside rows that could not be deleted, and nobody has to choose again.
    // Method: leave a foreign file in the archive, resume, remove it and resume again.
    let (scratch, parent, _) = saved();
    let choice = Store::choice_in(&parent, SOURCE).unwrap();
    let record = std::fs::read(scratch.0.join("trial-paths/access")).unwrap();
    let foreign = scratch.0.join("trial-paths/foreign");
    std::fs::write(&foreign, []).unwrap();

    let paused = resume(&parent, 1);

    assert!(matches!(paused, Err(Error::PendingDeletion)));
    assert_eq!(
        std::fs::read(scratch.0.join("trial-paths/access")).unwrap(),
        record
    );
    assert!(Store::choice_in(&parent, SOURCE).unwrap() == choice);
    std::fs::remove_file(foreign).unwrap();
    assert!(resume(&parent, 2).unwrap().unwrap().recording());
}

#[test]
fn a_restart_never_writes_the_permission() {
    // Goal: a choice turned off while the Mac starts stays off, as only Settings writes it.
    // Method: compare the permission's file before and after, then withdraw under the live writer.
    let (scratch, parent, _) = saved();
    let permission = scratch.0.join("allow-files");
    let before = permission.metadata().unwrap();
    let store = resume(&parent, 1).unwrap().unwrap();
    let after = permission.metadata().unwrap();
    assert_eq!(before.ino(), after.ino());
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());

    let withdrawn = Store::disable_in(&parent, SOURCE);

    assert_eq!(withdrawn, Err(Error::PendingDeletion));
    drop(store);
    assert!(resume(&parent, 2).unwrap().is_none());
    assert_eq!(Store::enabled_in(&parent, SOURCE), Ok(false));
    assert!(kept(&scratch.0).is_empty());
}

#[test]
fn a_restart_finishes_a_withdrawal_it_interrupted() {
    // Goal: a restart between turning a choice off and its deletion leaves nothing behind.
    // Method: withdraw under a live writer, let it die and resume on another boot.
    let (scratch, parent, _) = saved();
    let store = Store::resume_in(&parent, SOURCE, &at(5), RetentionPeriod::DEFAULT).unwrap();
    assert_eq!(
        Store::disable_in(&parent, SOURCE),
        Err(Error::PendingDeletion)
    );
    drop(store);

    let resumed = resume(&parent, 1).unwrap();

    assert!(resumed.is_none());
    assert!(kept(&scratch.0).is_empty());
}

#[test]
fn a_restart_carries_no_choice_to_another_recording() {
    // Goal: only the recording the user chose for is recorded after a restart.
    // Method: put another recording in its place while the Mac is off.
    let (scratch, parent, _) = saved();
    std::fs::rename(scratch.0.join("recording"), scratch.0.join("old")).unwrap();
    named_recording(&scratch.0, "recording");

    let resumed = resume(&parent, 1).unwrap();

    assert!(resumed.is_none());
    assert_eq!(Store::enabled_in(&parent, SOURCE), Ok(false));
}

#[test]
fn a_copy_of_the_folder_carries_no_choice() {
    // Goal: a folder restored from a copy asks again, as the user chose for the original.
    // Method: copy the permission and the archive beside another recording and resume there.
    let (scratch, _, _) = saved();
    let (copy, parent) = root();
    named_recording(&copy.0, "recording");
    std::fs::copy(scratch.0.join("allow-files"), copy.0.join("allow-files")).unwrap();
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(copy.0.join("trial-paths"))
        .unwrap();
    for name in kept(&scratch.0) {
        let file = Path::new("trial-paths").join(name);
        std::fs::copy(scratch.0.join(&file), copy.0.join(&file)).unwrap();
    }

    let resumed = resume(&parent, 1).unwrap();

    assert!(resumed.is_none());
    assert_eq!(Store::enabled_in(&parent, SOURCE), Ok(false));
    assert!(kept(&copy.0).is_empty());
}

#[test]
fn a_restart_carries_no_choice_to_another_user() {
    // Goal: only the user who chose is recorded after a restart.
    // Method: make the permission name another user and resume.
    let (scratch, parent, _) = saved();
    replace_field(&scratch.0.join("allow-files"), 17..21);

    let resumed = resume(&parent, 1).unwrap();

    assert!(resumed.is_none());
    assert!(kept(&scratch.0).is_empty());
}

#[test]
fn a_damaged_permission_is_no_choice() {
    // Goal: a permission the disk damaged authorizes nothing, whichever byte it damaged.
    // Method: change a byte of the device, which only the checksum covers, and resume.
    let (scratch, parent, _) = saved();
    let permission = scratch.0.join("allow-files");
    let mut bytes = std::fs::read(&permission).unwrap();
    bytes[1] ^= 1;
    std::fs::write(&permission, bytes).unwrap();

    let resumed = resume(&parent, 1).unwrap();

    assert!(resumed.is_none());
    assert!(kept(&scratch.0).is_empty());
}

#[test]
fn a_clock_that_names_no_boot_leaves_the_choice_as_it_was() {
    // Goal: an unreadable boot changes nothing, and the next start still finds the choice.
    // Method: resume on a clock with no boot, then on the clock of another boot.
    let (_scratch, parent, _) = saved();
    let unknown = ClockReading {
        boot: 0,
        ..after_restart(1)
    };

    let refused = Store::resume_in(&parent, SOURCE, &unknown, RetentionPeriod::DEFAULT);

    assert!(matches!(refused, Err(Error::Denied)));
    drop(refused);
    assert!(resume(&parent, 2).unwrap().unwrap().recording());
}

mod until_the_recorder_starts {
    use super::*;

    #[test]
    fn a_second_from_before_the_restart_has_no_observation() {
        // Goal: the card says nothing is there, and not that the user refused it.
        // Method: look up a saved scan on the clock of another boot.
        let (_scratch, _parent, history) = saved();

        let found = look_up(&history, 1, PLACE, SECOND);

        assert!(matches!(found, Err(Error::Missing)));
    }

    #[test]
    fn a_second_from_after_the_restart_has_no_observation() {
        // Goal: the live card never says Denied while the recorder starts.
        // Method: look up a second of the new boot before anything resumed the choice.
        let (_scratch, _parent, history) = saved();

        let found = look_up(&history, 1, Place { boot: 2, ..PLACE }, SECOND);

        assert!(matches!(found, Err(Error::Missing)));
    }
}

#[test]
fn a_second_from_before_a_restart_has_no_observation_once_the_recorder_starts() {
    // Goal: the card never shows one boot's second from another's rows.
    // Method: save a scan after the restart and look up the same clock reading of the boot before.
    let (_scratch, parent, history) = saved();
    let mut store = resume(&parent, 1).unwrap().unwrap();
    let place = save_after_restart(&mut store);

    let found = look_up(&history, 4, Place { boot: 1, ..place }, 2 * SECOND);

    assert!(matches!(found, Err(Error::Missing)));
}

#[test]
fn a_second_from_before_a_restart_never_reads_as_expired() {
    // Goal: the card never blames the retention period for what the restart deleted.
    // Method: resume the choice and look up a second of the boot before, thirteen hours later.
    let (_scratch, parent, history) = saved();
    let _store = resume(&parent, 1).unwrap().unwrap();

    let found = look_up(&history, 13 * 60 * 60, PLACE, SECOND);

    assert!(matches!(found, Err(Error::Missing)));
}

#[test]
fn a_choice_turned_off_still_reads_as_denied_after_a_restart() {
    // Goal: a restart never makes a refusal read as a gap.
    // Method: withdraw under a live writer and look up its scan on the clock of another boot.
    let (_scratch, parent, history) = saved();
    let _store = Store::resume_in(&parent, SOURCE, &at(5), RetentionPeriod::DEFAULT).unwrap();
    let withdrawn = Store::disable_in(&parent, SOURCE);

    let found = look_up(&history, 1, PLACE, SECOND);

    assert_eq!(withdrawn, Err(Error::PendingDeletion));
    assert!(matches!(found, Err(Error::Denied)));
}

fn look_up(
    history: &History,
    second: u64,
    place: Place,
    sampled_ns: u64,
) -> Result<Option<Reading>, Error> {
    let now = after_restart(second);
    history
        .lookup(
            SOURCE,
            || Ok(now),
            place,
            PROCESS,
            sampled_ns,
            |_, _| panic!(),
        )
        .map(|found| found.map(|(reading, _)| reading))
}
