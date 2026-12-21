use std::os::unix::fs::PermissionsExt;

use super::{Archive, Error, Source};
use crate::directory::{Directory, tests::Scratch};
use crate::retention::{ClockReading, RetentionPeriod};

const SECOND: u64 = 1_000_000_000;
const LIMIT: u64 = 12 * 3_600;
const MARKER: &[u8] = b"/fictional/controlled-document-8";
const GRANT: u128 = 42;

fn at(second: u64) -> ClockReading {
    ClockReading {
        boot: 1,
        continuous_ns: second * SECOND,
        wall_ns: (second + 10_000) * SECOND,
    }
}

fn root() -> (Scratch, Directory) {
    let scratch = Scratch::new("privacy");
    std::fs::set_permissions(&scratch.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let directory = Directory::open(&scratch.0).unwrap();
    (scratch, directory)
}

fn start(directory: &Directory, second: u64) -> Archive {
    Archive::start(
        directory,
        Source::Files,
        super::Layout::Single,
        GRANT,
        &at(second),
    )
    .unwrap()
}

fn files(directory: &Directory, second: u64) -> Archive {
    Archive::open(
        directory,
        Source::Files,
        super::Layout::Single,
        Some(GRANT),
        &at(second),
        RetentionPeriod::DEFAULT,
    )
    .unwrap()
}

#[test]
fn the_exact_cutoff_removes_the_observation_even_after_reopening() {
    // Keep an observation for six hours, then cross twelve hours with the
    // recorder stopped. A saved hold must lose the detail at the boundary.
    let (_scratch, directory) = root();
    let mut history = start(&directory, 1);
    let hold = history.begin(&at(1)).unwrap();
    history.seal(&at(1), &hold, MARKER).unwrap();
    drop(history);

    let mut resumed = files(&directory, 21_601);
    assert!(
        resumed
            .reveal(&at(LIMIT), &hold, |bytes| bytes == MARKER)
            .unwrap()
    );

    assert_eq!(
        resumed.reveal(&at(LIMIT + 1), &hold, |_| true),
        Err(Error::Expired)
    );
}

const ENDPOINT: &[u8] = b"[2001:db8::8]:41999";

fn record(history: &mut Archive, second: u64, bytes: &[u8]) -> super::Ticket {
    let now = at(second);
    let hold = history.begin(&now).unwrap();
    history.seal(&now, &hold, bytes).unwrap();
    hold
}

// Search all the bytes including temporary copies. No filename can contain
// even the basename, regardless of which observation the caller requested.
fn copies(root: &std::path::Path, marker: &[u8]) -> usize {
    use std::io::Read;
    let mut total = 0;
    let mut pending = vec![root.to_owned()];
    // Two sources of at most 128 pairs plus their control files and the
    // extra directory that deliberately obstructs one removal.
    let mut visited = 0;
    for _ in 0..4 {
        let Some(directory) = pending.pop() else {
            break;
        };
        for entry in std::fs::read_dir(directory).unwrap().take(521) {
            visited += 1;
            assert!(visited <= 520);
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let path = entry.path();
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(!name.contains("controlled-document"));
            assert!(!name.contains("2001:db8"));
            if kind.is_dir() {
                pending.push(path);
            } else {
                assert!(kind.is_file());
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .unwrap()
                    .take(33_001)
                    .read_to_end(&mut bytes)
                    .unwrap();
                assert!(bytes.len() <= 33_000);
                total += bytes
                    .windows(marker.len())
                    .filter(|part| *part == marker)
                    .count();
            }
        }
    }
    assert!(pending.is_empty());
    total
}

#[test]
fn revoking_one_choice_cancels_pending_writes_even_in_the_same_second() {
    // Use the same grant number for both sources. A fresh grant or the
    // other source cannot use an old callback, even at the same instant.
    let (scratch, directory) = root();
    let now = at(1);
    let mut paths = start(&directory, 1);
    let mut network = Archive::start(
        &directory,
        Source::Network,
        super::Layout::Single,
        GRANT,
        &now,
    )
    .unwrap();
    let old = record(&mut paths, 1, MARKER);
    assert_eq!(network.seal(&now, &old, MARKER), Err(Error::Denied));
    let peer = record(&mut network, 1, ENDPOINT);
    assert_eq!(network.reveal(&now, &old, |_| true), Err(Error::Denied));
    assert_eq!(copies(&scratch.0, MARKER), 1);
    paths.revoke().unwrap();
    assert_eq!(paths.reveal(&now, &old, |_| true), Err(Error::Denied));
    assert_eq!(copies(&scratch.0, MARKER), 0);
    assert!(network.reveal(&now, &peer, |row| row == ENDPOINT).unwrap());
    drop(paths);
    let mut fresh = Archive::start(
        &directory,
        Source::Files,
        super::Layout::Single,
        GRANT + 1,
        &now,
    )
    .unwrap();
    assert_eq!(fresh.seal(&now, &old, MARKER), Err(Error::Denied));
    let replacement = record(&mut fresh, 1, MARKER);
    assert_eq!(fresh.reveal(&now, &old, |_| true), Err(Error::Denied));
    assert!(
        fresh
            .reveal(&now, &replacement, |row| row == MARKER)
            .unwrap()
    );
    network.revoke().unwrap();
    assert_eq!(copies(&scratch.0, ENDPOINT), 0);
    assert_eq!(copies(&scratch.0, MARKER), 1);
}

#[test]
fn stopping_preserves_the_hold_but_never_accepts_a_late_result() {
    // Stop between acquisition and seal. Reopen stopped and delete
    // without starting capture again.
    let (scratch, directory) = root();
    let mut history = start(&directory, 1);
    let first = record(&mut history, 1, MARKER);
    let pending = history.begin(&at(2)).unwrap();
    history.stop(&at(2)).unwrap();
    assert_eq!(history.seal(&at(2), &pending, MARKER), Err(Error::Stopped));
    drop(history);
    let mut stopped = files(&directory, 3);
    assert!(matches!(stopped.begin(&at(3)), Err(Error::Stopped)));
    assert!(stopped.reveal(&at(3), &first, |row| row == MARKER).unwrap());
    stopped.revoke().unwrap();
    assert_eq!(copies(&scratch.0, MARKER), 0);
}

#[test]
fn absence_of_a_grant_or_a_damaged_grant_cannot_reopen_old_data() {
    // Lose the setting and then corrupt its local witness. Neither case
    // can retain an earlier grant's observation.
    let (scratch, directory) = root();
    for grant in [None, Some(0), Some(GRANT)] {
        let first = record(&mut start(&directory, 1), 1, MARKER);
        if grant == Some(GRANT) {
            std::fs::write(scratch.0.join("trial-paths/access"), b"broken").unwrap();
        }
        let mut history = Archive::open(
            &directory,
            Source::Files,
            super::Layout::Single,
            grant,
            &at(1),
            RetentionPeriod::DEFAULT,
        )
        .unwrap();
        assert!(matches!(history.begin(&at(1)), Err(Error::Denied)));
        assert!(history.reveal(&at(1), &first, |_| true).is_err());
        assert_eq!(copies(&scratch.0, MARKER), 0);
    }
}

#[test]
fn a_cut_survives_lengthening_delayed_writes_and_restarts() {
    // The earlier observation has just aged out, the later one has one
    // second left. Neither lengthening nor two restarts undo the cut.
    let (scratch, directory) = root();
    let mut history = start(&directory, 1);
    let pending = record(&mut history, 1, MARKER);
    let younger = record(&mut history, 2, b"younger");
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    history.change(&at(61), minute, false).unwrap();
    history
        .change(&at(61), RetentionPeriod::DEFAULT, false)
        .unwrap();
    assert_eq!(history.seal(&at(61), &pending, MARKER), Err(Error::Expired));
    drop(history);
    for second in [62, 63] {
        let mut resumed = files(&directory, second);
        assert_eq!(
            resumed.reveal(&at(second), &pending, |_| true),
            Err(Error::Expired)
        );
        assert!(
            resumed
                .reveal(&at(second), &younger, |row| row == b"younger")
                .unwrap()
        );
        assert_eq!(copies(&scratch.0, MARKER), 0);
    }
}

#[test]
fn a_sleep_or_an_uncertain_clock_cannot_renew_a_hold() {
    // Keep wall time stationary during sleep. Also try a backwards wall
    // clock on a new boot and a regressing continuous clock.
    let (scratch, directory) = root();
    for now in [
        ClockReading {
            wall_ns: at(2).wall_ns,
            ..at(LIMIT + 2)
        },
        ClockReading { boot: 2, ..at(1) },
        at(1),
    ] {
        let first = record(&mut start(&directory, 2), 2, MARKER);
        let mut resumed = Archive::open(
            &directory,
            Source::Files,
            super::Layout::Single,
            Some(GRANT),
            &now,
            RetentionPeriod::DEFAULT,
        )
        .unwrap();
        assert!(resumed.reveal(&now, &first, |_| true).is_err());
        assert_eq!(copies(&scratch.0, MARKER), 0);
    }
}

#[test]
fn a_failed_seal_loses_both_copies_at_expiry() {
    // A duplicate destination makes the actual exclusive rename fail after
    // the private temporary file is written. Cross the cutoff offline.
    let (scratch, directory) = root();
    let mut history = start(&directory, 1);
    let ticket = record(&mut history, 1, MARKER);
    assert_eq!(history.seal(&at(1), &ticket, MARKER), Err(Error::Storage));
    assert_eq!(copies(&scratch.0, MARKER), 2);
    drop(history);
    drop(files(&directory, LIMIT + 1));
    assert_eq!(copies(&scratch.0, MARKER), 0);
}

#[test]
fn a_failed_unlink_closes_access_until_the_next_cleanup() {
    // The filesystem refuses unlink on a directory. Restore the row at
    // its original name and retry one minute after the original deadline.
    let (scratch, directory) = root();
    let mut history = start(&directory, 1);
    let first = record(&mut history, 1, MARKER);
    let younger = record(&mut history, 2, b"younger");
    let path = scratch.0.join("trial-paths").join(SECOND.to_string());
    let saved = path.join("row");
    let temporary = scratch.0.join("row");
    std::fs::rename(&path, &temporary).unwrap();
    std::fs::create_dir(&path).unwrap();
    std::fs::rename(&temporary, &saved).unwrap();
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    assert_eq!(
        history.change(&at(61), minute, false),
        Err(Error::PendingDeletion)
    );
    assert_eq!(
        history.reveal(&at(61), &younger, |_| true),
        Err(Error::PendingDeletion)
    );
    drop(history);
    assert!(matches!(
        Archive::open(
            &directory,
            Source::Files,
            super::Layout::Single,
            Some(GRANT),
            &at(61),
            RetentionPeriod::DEFAULT
        ),
        Err(Error::PendingDeletion)
    ));
    assert_eq!(copies(&scratch.0, MARKER), 1);
    std::fs::rename(&saved, &temporary).unwrap();
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&temporary, &path).unwrap();
    let mut resumed = files(&directory, 121);
    assert_eq!(
        resumed.reveal(&at(121), &first, |_| true),
        Err(Error::Expired)
    );
    assert_eq!(copies(&scratch.0, MARKER), 0);
}

#[test]
fn an_uncertain_restart_never_restarts_a_stopped_capture() {
    // Reboot with a backwards clock after stop. An external grant alone
    // must not start a new session when the local witness is unusable.
    let (scratch, directory) = root();
    let mut history = start(&directory, 1);
    record(&mut history, 1, MARKER);
    history.stop(&at(2)).unwrap();
    drop(history);
    let now = ClockReading { boot: 2, ..at(1) };
    let mut resumed = Archive::open(
        &directory,
        Source::Files,
        super::Layout::Single,
        Some(GRANT),
        &now,
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    assert!(matches!(resumed.begin(&now), Err(Error::Denied)));
    assert_eq!(copies(&scratch.0, MARKER), 0);
}

#[test]
fn a_stopped_idle_trial_retries_a_failed_removal_on_the_next_minute() {
    // Drive only the timer. Obstruct the first overdue unlink, then
    // remove the obstruction without initiating a read or a write.
    let (scratch, directory) = root();
    let mut history = start(&directory, 1);
    record(&mut history, 1, MARKER);
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    history.change(&at(1), minute, true).unwrap();
    history.tick(&at(1)).unwrap();
    let paths = scratch.0.join("trial-paths");
    let row = paths.join(SECOND.to_string());
    let saved = scratch.0.join("saved");
    std::fs::rename(&row, &saved).unwrap();
    std::fs::create_dir(&row).unwrap();
    for second in 2..61 {
        history.tick(&at(second)).unwrap();
    }
    assert_eq!(history.tick(&at(61)), Err(Error::PendingDeletion));
    std::fs::remove_dir(&row).unwrap();
    std::fs::rename(&saved, &row).unwrap();
    for second in 62..121 {
        history.tick(&at(second)).unwrap();
    }
    assert_eq!(copies(&scratch.0, MARKER), 1);
    history.tick(&at(121)).unwrap();
    assert_eq!(copies(&scratch.0, MARKER), 0);
}

#[test]
fn a_second_interruption_cannot_restore_an_old_access_record() {
    // Interrupt a grant update, then obstruct removal of the temporary
    // record. The old witness must already be gone when recovery stops.
    let (scratch, directory) = root();
    record(&mut start(&directory, 1), 1, MARKER);
    let paths = scratch.0.join("trial-paths");
    let temporary = paths.join(".access.tmp");
    std::fs::write(&temporary, b"unfinished").unwrap();
    let mut storage =
        super::Storage::open(&directory, Source::Files, super::Layout::Single).unwrap();
    assert!(storage.saved().unwrap().is_none());
    std::fs::remove_file(&temporary).unwrap();
    std::fs::create_dir(&temporary).unwrap();
    assert!(storage.save(None).is_err());
    assert!(!paths.join("access").try_exists().unwrap());
    std::fs::remove_dir(&temporary).unwrap();
    assert!(storage.saved().unwrap().is_none());
    storage.clean(None).unwrap();
    assert_eq!(copies(&scratch.0, MARKER), 0);
}

#[test]
fn a_refused_write_leaves_the_previous_observation_intact() {
    // Try one byte beyond the limit. The earlier observation must
    // survive and the next smaller observation must still fit.
    let (scratch, directory) = root();
    let mut history = start(&directory, 1);
    let first = record(&mut history, 1, MARKER);
    let ticket = history.begin(&at(2)).unwrap();
    assert_eq!(
        history.seal(&at(2), &ticket, &vec![0; 32 * 1024 + 1]),
        Err(Error::Full)
    );
    assert!(history.reveal(&at(2), &first, |row| row == MARKER).unwrap());
    record(&mut history, 3, MARKER);
    assert_eq!(copies(&scratch.0, MARKER), 2);
}

#[test]
fn expiry_excludes_the_exact_boundary() {
    // At twelve hours the oldest possible instant is one nanosecond past the cutoff.
    assert_eq!(
        super::earliest(&at(LIMIT + 1), RetentionPeriod::DEFAULT),
        SECOND + 1
    );
}

mod descriptors;
