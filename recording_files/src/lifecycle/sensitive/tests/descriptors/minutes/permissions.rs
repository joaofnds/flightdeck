use super::*;
use crate::lifecycle::sensitive::descriptors::minutes::History;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

mod reboot;
mod reopening;
mod restart;
mod saving;

fn recording(root: &Path) -> History {
    named_recording(root, "files")
}

fn named_recording(root: &Path, name: &str) -> History {
    let path = root.join(name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .unwrap();
    let metadata = path.metadata().unwrap();
    History::open(&path, (metadata.dev(), metadata.ino())).unwrap()
}

fn start(parent: &crate::directory::Directory, source: Source, period: RetentionPeriod) -> Store {
    Store::enable_in(parent, source, &at(1), period).unwrap();
    Store::resume_in(parent, source, &at(1), period)
        .unwrap()
        .unwrap()
}

#[test]
fn history_belongs_to_one_recording_in_the_private_parent() {
    // Read through the app name, then introduce the trial name and replace the original inode.
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    let period = RetentionPeriod::DEFAULT;
    Store::enable_in(&parent, Source::Files, &at(1), period).unwrap();
    let mut store = Store::resume_in(&parent, Source::Files, &at(1), period)
        .unwrap()
        .unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let lookup = |history: &History| {
        history.lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| {},
        )
    };
    let (reading, witness) = lookup(&history).unwrap().unwrap();
    assert_eq!(reading.count, 1);
    assert!(witness.valid());

    let trial = recording(&scratch.0);
    assert!(!witness.valid());
    assert!(matches!(lookup(&history), Err(Error::Denied)));
    assert!(matches!(lookup(&trial), Err(Error::Denied)));
    std::fs::remove_dir(scratch.0.join("files")).unwrap();
    std::fs::rename(scratch.0.join("recording"), scratch.0.join("old")).unwrap();
    let replacement = named_recording(&scratch.0, "recording");
    assert!(!witness.valid());
    assert!(matches!(lookup(&replacement), Err(Error::Denied)));
}

#[test]
fn a_trial_grant_cannot_become_permission_to_record_every_process() {
    // Keep the inode and the one-shot permission, changing only the directory name.
    let (scratch, parent) = root();
    recording(&scratch.0);
    let source = Source::Files;
    Store::grant_trial(&parent, source, &at(1)).unwrap();
    std::fs::rename(scratch.0.join("files"), scratch.0.join("recording")).unwrap();

    assert_eq!(Store::enabled_in(&parent, source), Ok(false));
    assert!(
        Store::resume_in(&parent, source, &at(2), RetentionPeriod::DEFAULT)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        Store::grant_trial(&parent, source, &at(2)),
        Err(Error::Denied)
    ));
}

#[test]
fn settings_only_enables_the_recording_the_user_saw() {
    // Replace the recording after the user chose it. Try again with the replacement active.
    let (scratch, parent) = root();
    let path = scratch.0.join("recording");
    named_recording(&scratch.0, "recording");
    let original = path.metadata().unwrap();
    std::fs::rename(&path, scratch.0.join("old")).unwrap();
    named_recording(&scratch.0, "recording");
    let replacement = path.metadata().unwrap();
    let period = RetentionPeriod::DEFAULT;
    let source = Source::Files;
    let enable = |recording: &std::fs::Metadata| {
        Store::enable_at(
            &parent,
            source,
            &at(1),
            period,
            (recording.dev(), recording.ino()),
        )
    };

    assert_eq!(enable(&original), Err(Error::Denied));
    assert_eq!(Store::enabled_in(&parent, source), Ok(false));
    assert_eq!(enable(&replacement), Ok(()));
    let _worker = Store::resume_in(&parent, source, &at(2), period)
        .unwrap()
        .unwrap();
    assert_eq!(enable(&original), Err(Error::Denied));
    assert_eq!(enable(&replacement), Ok(()));
}

#[test]
fn a_confirmation_and_its_cleanup_retry_cannot_delete_a_later_choice() {
    // Replace a grant at the very same instant, then replay both stale Settings actions.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let source = Source::Files;
    let enable = || Store::enable_in(&parent, source, &at(1), RetentionPeriod::DEFAULT);
    enable().unwrap();
    let original = Store::choice_in(&parent, source).unwrap().unwrap();
    Store::disable_if_in(&parent, source, Some(original)).unwrap();
    enable().unwrap();
    let current = Store::choice_in(&parent, source).unwrap().unwrap();
    assert!(original != current);

    for stale in [Some(original), None] {
        assert_eq!(
            Store::disable_if_in(&parent, source, stale),
            Err(Error::Denied)
        );
        assert!(Store::choice_in(&parent, source).unwrap() == Some(current));
    }
}

#[test]
fn a_private_parent_can_withdraw_even_if_the_archive_is_no_longer_private() {
    // Keep permission intact but make the archive inaccessible to the reader.
    use std::os::unix::fs::PermissionsExt;
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let source = Source::Files;
    Store::enable_in(&parent, source, &at(1), RetentionPeriod::DEFAULT).unwrap();
    let folder = scratch.0.join("trial-paths");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    let choice = Store::choice_in(&parent, source).unwrap().unwrap();

    assert_eq!(
        Store::disable_if_in(&parent, source, Some(choice)),
        Err(Error::PendingDeletion)
    );
    assert!(!scratch.0.join("allow-files").exists());
    assert_eq!(Store::deletion_pending_in(&parent, source), Ok(true));
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(Store::disable_if_in(&parent, source, None), Ok(()));
}

#[test]
fn settings_and_startup_cannot_invent_a_permission_or_an_archive() {
    // Visit settings and start a worker with an ordinary recording but no private choice.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let period = RetentionPeriod::DEFAULT;
    for source in [Source::Files, Source::Network] {
        assert_eq!(Store::enabled_in(&parent, source), Ok(false));
        assert_eq!(Store::deletion_pending_in(&parent, source), Ok(false));
        assert!(
            Store::resume_in(&parent, source, &at(1), period)
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 1);
}

#[test]
fn a_clock_read_before_settings_granted_access_cannot_revoke_the_grant() {
    // Let settings publish after the worker reads its clock but before it takes the lock.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let period = RetentionPeriod::DEFAULT;
    let source = Source::Files;
    let early = at(1);
    Store::enable_in(&parent, source, &at(2), period).unwrap();

    let stale = Store::resume_in(&parent, source, &early, period);

    assert!(matches!(stale, Err(Error::Busy)));
    assert_eq!(Store::enabled_in(&parent, source), Ok(true));
    let resumed = Store::resume_in(&parent, source, &at(3), period)
        .unwrap()
        .unwrap();
    assert!(resumed.recording());
}

#[test]
fn stopped_permission_preserves_history_and_the_shorter_retention_cut() {
    // Reopen a stopped app, repeat the choice and let its older sample expire.
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    let period = RetentionPeriod::from_seconds(60).unwrap();
    let source = Source::Files;
    Store::enable_in(&parent, source, &at(1), period).unwrap();
    let mut store = Store::resume_in(&parent, source, &at(1), period)
        .unwrap()
        .unwrap();
    assert_eq!(store.retention(), Ok(period));
    save_pair(&mut store, &at(4)).unwrap();
    let (_, held) = history
        .lookup(source, || Ok(at(4)), PLACE, PROCESS, SECOND, |_, _| {})
        .unwrap()
        .unwrap();
    store.stop(&at(4)).unwrap();
    assert_eq!(held.check(FIRST, || Ok(at(4))), Ok(()));
    drop(store);

    assert_eq!(Store::enabled_in(&parent, source), Ok(true));
    Store::enable_in(&parent, source, &at(5), period).unwrap();
    let mut store = Store::resume_in(&parent, source, &at(5), period)
        .unwrap()
        .unwrap();
    assert!(store.recording());
    assert_eq!(held.check(FIRST, || Ok(at(5))), Ok(()));
    save_empty_list(&mut store, 6).unwrap();
    let earlier =
        |second| history.lookup(source, || Ok(at(second)), PLACE, PROCESS, SECOND, |_, _| {});
    assert_eq!(earlier(6).unwrap().unwrap().0.count, 1);
    drop(store);

    let _worker = Store::resume_in(&parent, source, &at(62), RetentionPeriod::DEFAULT)
        .unwrap()
        .unwrap();
    assert!(matches!(earlier(62), Err(Error::Expired)));
    let retained = history.lookup(source, || Ok(at(62)), LATER, PROCESS, 3 * SECOND, |_, _| {});
    assert_eq!(retained.unwrap().unwrap().0.count, 1);
}

#[test]
fn withdrawing_a_busy_source_blocks_reads_and_startup_retries_removal() {
    // Keep both writers and a card alive while settings withdraws one source.
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    let period = RetentionPeriod::DEFAULT;
    let files = Source::Files;
    let network = Source::Network;
    let start = |source| {
        Store::enable_in(&parent, source, &at(1), period).unwrap();
        Store::resume_in(&parent, source, &at(1), period)
            .unwrap()
            .unwrap()
    };
    let mut store = start(files);
    let mut other = start(network);
    let scanner = store.withdrawal().unwrap();
    let sockets = other.withdrawal().unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let lookup = || history.lookup(files, || Ok(at(5)), PLACE, PROCESS, SECOND, |_, _| {});
    let (_, witness) = lookup().unwrap().unwrap();
    Store::enable_in(&parent, files, &at(5), period).unwrap();
    assert!(scanner.authorized());
    assert!(witness.valid());

    assert_eq!(
        Store::disable_in(&parent, files),
        Err(Error::PendingDeletion)
    );
    assert!(!witness.valid());
    assert!(matches!(lookup(), Err(Error::Denied)));
    assert_eq!(Store::enabled_in(&parent, files), Ok(false));
    assert_eq!(Store::deletion_pending_in(&parent, files), Ok(true));
    assert_eq!(Store::deletion_pending_in(&parent, network), Ok(false));
    assert!(!scanner.authorized());
    assert!(sockets.authorized());
    drop(store);

    let entries = || {
        std::fs::read_dir(scratch.0.join("trial-paths"))
            .unwrap()
            .count()
    };
    assert_eq!(entries(), 2);
    assert!(
        Store::resume_in(&parent, files, &at(6), period)
            .unwrap()
            .is_none()
    );
    assert_eq!(entries(), 0);
    assert_eq!(Store::deletion_pending_in(&parent, files), Ok(false));
    assert_eq!(Store::disable_in(&parent, files), Ok(()));
    assert!(sockets.authorized());
}

#[test]
fn settings_cannot_reenable_until_withdrawal_finishes() {
    // Leave an unrecognized entry behind and retry deletion when the obstacle is gone.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let source = Source::Network;
    let enable = || Store::enable_in(&parent, source, &at(1), RetentionPeriod::DEFAULT);
    enable().unwrap();
    let foreign = scratch.0.join("trial-peers/foreign");
    std::fs::write(&foreign, []).unwrap();

    assert_eq!(
        Store::disable_in(&parent, source),
        Err(Error::PendingDeletion)
    );
    assert_eq!(Store::enabled_in(&parent, source), Ok(false));
    assert_eq!(enable(), Err(Error::PendingDeletion));
    assert_eq!(Store::enabled_in(&parent, source), Ok(false));
    assert_eq!(Store::deletion_pending_in(&parent, source), Ok(true));
    std::fs::remove_file(foreign).unwrap();
    assert_eq!(Store::disable_in(&parent, source), Ok(()));
    assert_eq!(Store::deletion_pending_in(&parent, source), Ok(false));
    assert_eq!(enable(), Ok(()));
}

#[test]
fn an_unremovable_permission_still_needs_cleanup_after_its_archive_empties() {
    // Replace the permission with a directory so unlink cannot remove it.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let source = Source::Files;
    Store::enable_in(&parent, source, &at(1), RetentionPeriod::DEFAULT).unwrap();
    let permission = scratch.0.join("allow-files");
    std::fs::remove_file(&permission).unwrap();
    std::fs::create_dir(&permission).unwrap();

    assert_eq!(
        Store::disable_in(&parent, source),
        Err(Error::PendingDeletion)
    );
    assert_eq!(Store::deletion_pending_in(&parent, source), Ok(true));
    std::fs::remove_dir(&permission).unwrap();
    assert_eq!(Store::deletion_pending_in(&parent, source), Ok(false));
}

#[test]
fn an_inaccessible_recording_cannot_prevent_withdrawal() {
    // Break the ordinary directory before withdrawing the private permission.
    use std::os::unix::fs::PermissionsExt;
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let files = scratch.0.join("files");
    std::fs::set_permissions(&files, std::fs::Permissions::from_mode(0o755)).unwrap();

    Store::revoke_minutes(&scratch.0, Source::Files).unwrap();

    std::fs::set_permissions(&files, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!scratch.0.join("allow-files").exists());
    assert_eq!(
        std::fs::read_dir(scratch.0.join("trial-paths"))
            .unwrap()
            .count(),
        0
    );
    let result = history.lookup(
        Source::Files,
        || Ok(at(5)),
        PLACE,
        PROCESS,
        SECOND,
        |_, _| panic!(),
    );
    assert!(matches!(result, Err(Error::Denied)));
}

#[test]
fn clock_expiry_between_cleanups_hides_only_the_expired_observations() {
    // Let first one tick, then its whole batch expire while the writer is idle.
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    let period = RetentionPeriod::from_seconds(60).unwrap();
    let source = Source::Files;
    Store::enable_in(&parent, source, &at(1), period).unwrap();
    let mut store = Store::resume_in(&parent, source, &at(1), period)
        .unwrap()
        .unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    save_empty_list(&mut store, 6).unwrap();
    let last = Place {
        tick: 6,
        wall_ns: at(6).wall_ns,
        ..PLACE
    };
    let read = |now, place, second| {
        history.lookup(
            source,
            || Ok(at(now)),
            place,
            PROCESS,
            second * SECOND,
            |_, _| {},
        )
    };

    assert!(matches!(read(62, PLACE, 1), Err(Error::Expired)));
    let (reading, witness) = read(62, LATER, 3).unwrap().unwrap();
    assert_eq!(reading.count, 1);
    assert_eq!(witness.check(LAST, || Ok(at(64))), Err(Error::Expired));
    assert!(matches!(read(64, LATER, 3), Err(Error::Expired)));
    assert_eq!(read(64, last, 6).unwrap().unwrap().0.count, 0);
    assert!(
        scratch
            .0
            .join("trial-paths")
            .join(LAST.first_ns.to_string())
            .exists()
    );
}

#[test]
fn an_unremoved_minute_closes_the_newer_history_too() {
    // Block the cleanup of the first batch. Keep the second batch readable on disk.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_empty_list(&mut store, 2).unwrap();
    save_empty_list(&mut store, 3).unwrap();
    let key = scratch.0.join("trial-paths").join((2 * SECOND).to_string());
    let copy = scratch.0.join("blocked");
    std::fs::rename(&key, &copy).unwrap();
    std::fs::create_dir(&key).unwrap();
    let period = RetentionPeriod::from_seconds(60).unwrap();
    assert_eq!(store.maintain(&at(62), period), Err(Error::PendingDeletion));
    drop(store);
    let place = Place {
        tick: 3,
        wall_ns: at(3).wall_ns,
        ..PLACE
    };

    let result = history.lookup(
        Source::Files,
        || Ok(at(62)),
        place,
        PROCESS,
        3 * SECOND,
        |_, _| panic!(),
    );

    assert!(matches!(result, Err(Error::PendingDeletion)));
    std::fs::remove_dir(&key).unwrap();
    std::fs::rename(copy, key).unwrap();
    drop(Store::restore_minutes(&scratch.0, Source::Files, &at(62), period).unwrap());
    // At 62 a scan late in second 2 could still be valid. By 63 the entire
    // second has expired, even though cleanup removed the evidence of its time.
    let expired = history.lookup(
        Source::Files,
        || Ok(at(63)),
        Place {
            tick: 2,
            wall_ns: at(2).wall_ns,
            ..PLACE
        },
        PROCESS,
        2 * SECOND,
        |_, _| panic!(),
    );
    assert!(matches!(expired, Err(Error::Expired)));
}

#[test]
fn inspecting_a_recording_never_creates_or_repairs_private_history() {
    // Both an absent archive and a withdrawn permission are read-only cases.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let inspect = || {
        history.lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| panic!(),
        )
    };
    assert!(inspect().unwrap().is_none());
    assert!(!scratch.0.join("trial-paths").exists());
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let minute = scratch
        .0
        .join("trial-paths")
        .join(LAST.first_ns.to_string());
    let before = std::fs::read(&minute).unwrap();
    std::fs::remove_file(scratch.0.join("allow-files")).unwrap();

    assert!(matches!(inspect(), Err(Error::Denied)));
    assert_eq!(std::fs::read(minute).unwrap(), before);
}

#[test]
fn a_process_card_reads_a_published_scan_while_the_writer_records() {
    // Keep the writer open across the lookup and a second publication.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    assert!(matches!(
        restore(&scratch.0, Source::Files),
        Err(Error::Busy)
    ));
    let mut rows = Vec::new();

    let (reading, witness) = history
        .lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |number, detail| {
                let Detail::File { path, .. } = detail else {
                    panic!()
                };
                rows.push((number, path == MARKER));
            },
        )
        .unwrap()
        .unwrap();
    save_empty_list(&mut store, 6).unwrap();

    assert_eq!(rows, [(9, true)]);
    assert_eq!(reading.interval, FIRST);
    assert_eq!(witness.check(FIRST, || Ok(at(7))), Ok(()));
    assert_eq!(witness.check(FIRST, || Ok(at(5))), Err(Error::Denied));
}

#[test]
fn failed_cleanup_closes_a_previously_read_card() {
    // The writer publishes its new cutoff before attempting deletion.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let (_, witness) = history
        .lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| {},
        )
        .unwrap()
        .unwrap();
    std::fs::write(scratch.0.join("trial-paths/foreign"), []).unwrap();

    let result = store.maintain(&at(6), RetentionPeriod::DEFAULT);

    assert_eq!(result, Err(Error::PendingDeletion));
    assert_eq!(
        witness.check(FIRST, || Ok(at(7))),
        Err(Error::PendingDeletion)
    );
}

#[test]
fn an_advancing_cutoff_only_expires_the_older_hold() {
    // Let retention trim the first tick of a shared batch and keep the last.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let period = RetentionPeriod::from_seconds(60).unwrap();
    store.maintain(&at(5), period).unwrap();
    let (_, early) = history
        .lookup(
            Source::Files,
            || Ok(at(6)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| {},
        )
        .unwrap()
        .unwrap();
    let (_, late) = history
        .lookup(
            Source::Files,
            || Ok(at(6)),
            LATER,
            PROCESS,
            3 * SECOND,
            |_, _| {},
        )
        .unwrap()
        .unwrap();

    store.maintain(&at(62), period).unwrap();

    assert_eq!(late.check(LAST, || Ok(at(62))), Ok(()));
    assert_eq!(early.check(FIRST, || Ok(at(62))), Err(Error::Expired));
}

#[test]
fn a_save_at_the_same_clock_keeps_the_earlier_hold() {
    // Two batches can share the time the writer flushes them.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(6)).unwrap();
    let (_, witness) = history
        .lookup(
            Source::Files,
            || Ok(at(6)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| {},
        )
        .unwrap()
        .unwrap();

    save_empty_list(&mut store, 6).unwrap();

    assert_eq!(witness.check(FIRST, || Ok(at(7))), Ok(()));
}

#[test]
fn an_interrupted_access_change_closes_a_held_scan() {
    // The old permission remains on disk while its replacement is staged.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let (_, held) = history
        .lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| {},
        )
        .unwrap()
        .unwrap();

    std::fs::write(scratch.0.join("trial-paths/.access.tmp"), []).unwrap();

    assert_eq!(held.check(FIRST, || Ok(at(6))), Err(Error::Denied));
}

#[test]
fn stopping_keeps_the_held_scan_until_withdrawal() {
    // Stopping acquisition leaves the grant in place. Withdrawal removes it.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let (_, held) = history
        .lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| {},
        )
        .unwrap()
        .unwrap();

    store.stop(&at(6)).unwrap();
    assert_eq!(held.check(FIRST, || Ok(at(7))), Ok(()));
    store.revoke().unwrap();
    assert_eq!(held.check(FIRST, || Ok(at(8))), Err(Error::Denied));
}

#[test]
fn an_abandoned_staging_file_blocks_inspection_until_recovery() {
    // Even a complete batch at the staging name is suspect without a writer.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let (_, held) = history
        .lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| {},
        )
        .unwrap()
        .unwrap();
    drop(store);
    let directory = scratch.0.join("trial-paths");
    let pending = directory.join("pending");
    std::fs::copy(directory.join(LAST.first_ns.to_string()), &pending).unwrap();

    let result = history.lookup(
        Source::Files,
        || Ok(at(5)),
        PLACE,
        PROCESS,
        SECOND,
        |_, _| panic!(),
    );

    assert!(matches!(result, Err(Error::PendingDeletion)));
    assert!(pending.exists());
    assert_eq!(held.check(FIRST, || Ok(at(5))), Err(Error::PendingDeletion));
}

#[test]
fn only_the_published_batch_is_visible_while_the_next_one_syncs() {
    // Read after the second save reaches disk but before the rename.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_empty_list(&mut store, 2).unwrap();
    let mut bytes = Vec::with_capacity(128);
    let processes = [observation(PROCESS, NEW, &mut bytes)];
    let sample = Sample {
        place: LATER,
        sampled_ns: 3 * SECOND,
        interval: LAST,
        processes: &processes,
    };
    let earlier = Place {
        tick: 2,
        wall_ns: at(2).wall_ns,
        ..PLACE
    };
    let inspect = || {
        history.lookup(
            Source::Files,
            || Ok(at(4)),
            LATER,
            PROCESS,
            3 * SECOND,
            |_, _| {},
        )
    };

    store
        .save_minute_checked(&store.enroll().unwrap(), &at(4), &[sample], &|| {
            let (held, _) = history
                .lookup(
                    Source::Files,
                    || Ok(at(4)),
                    earlier,
                    PROCESS,
                    2 * SECOND,
                    |_, _| panic!(),
                )?
                .unwrap();
            assert_eq!(held.count, 0);
            assert!(matches!(inspect(), Err(Error::Missing)));
            Ok(4 * SECOND)
        })
        .unwrap();

    assert_eq!(inspect().unwrap().unwrap().0.count, 1);
}

#[test]
fn replacing_the_recording_cancels_the_held_and_the_new_read() {
    // Keep the original inode alive. Try both the original and the replacement incident.
    let (scratch, _) = root();
    let original = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let (_, witness) = original
        .lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| {},
        )
        .unwrap()
        .unwrap();
    assert!(witness.valid());

    std::fs::rename(scratch.0.join("files"), scratch.0.join("old")).unwrap();
    let replacement = recording(&scratch.0);

    assert!(!witness.valid());
    for history in [original, replacement] {
        let held = history.lookup(
            Source::Files,
            || Ok(at(5)),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| panic!(),
        );
        assert!(matches!(held, Err(Error::Denied)));
    }
}

#[test]
fn a_reopened_card_expires_from_the_first_instant_of_the_scan() {
    // Compare fresh and cached reads on either side of the shorter cutoff.
    for (period, limit) in [(60, 60), (86_400, 43_200)] {
        let (scratch, _) = root();
        let history = recording(&scratch.0);
        let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
        save_pair(&mut store, &at(4)).unwrap();
        store
            .maintain(&at(4), RetentionPeriod::from_seconds(period).unwrap())
            .unwrap();
        drop(store);
        let mut now = at(limit + 1);
        now.continuous_ns = FIRST.first_ns + limit * SECOND - 1;
        let mut found = Vec::new();
        let (reading, witness) = history
            .lookup(
                Source::Files,
                || Ok(now),
                PLACE,
                PROCESS,
                SECOND,
                |fd, detail| {
                    let Detail::File { path, .. } = detail else {
                        panic!()
                    };
                    found.push((fd, path == MARKER));
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(reading.interval, FIRST);
        assert_eq!(found, [(9, true)]);
        assert_eq!(witness.check(FIRST, || Ok(now)), Ok(()));
        assert_eq!(witness.check(FIRST, || Ok(at(1))), Err(Error::Denied));

        now.continuous_ns += 1;

        assert_eq!(witness.check(FIRST, || Ok(now)), Err(Error::Expired));
        let held = history.lookup(
            Source::Files,
            || Ok(now),
            PLACE,
            PROCESS,
            SECOND,
            |_, _| panic!(),
        );
        assert!(matches!(held, Err(Error::Expired)));
    }
}

fn restore(root: &Path, source: Source) -> Result<Store, Error> {
    Store::restore_minutes(root, source, &at(5), RetentionPeriod::DEFAULT)
}

#[test]
fn missing_permission_denies_even_the_original_grant() {
    // Losing the recording user's choice must invalidate the archive's own marker.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let permission = scratch.0.join("allow-files");
    std::fs::remove_file(permission).unwrap();

    let result = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(5),
        RetentionPeriod::DEFAULT,
    );

    assert!(matches!(result, Err(Error::Denied)));
    assert_eq!(
        std::fs::read_dir(scratch.0.join("trial-paths"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn interrupted_withdrawal_cleans_only_the_revoked_source_on_restart() {
    // Drop the writer after durable withdrawal, before it can process deletion.
    for (off, on, folder) in [
        (Source::Files, Source::Network, "trial-paths"),
        (Source::Network, Source::Files, "trial-peers"),
    ] {
        let (scratch, _) = root();
        let path = &scratch.0;
        let mut revoked = Store::allow_minutes(path, off, &at(1)).unwrap();
        let mut allowed = Store::allow_minutes(path, on, &at(1)).unwrap();
        save_empty_list(&mut revoked, 2).unwrap();
        save_empty_list(&mut allowed, 2).unwrap();
        let held = revoked.witness().unwrap();
        let other = allowed.witness().unwrap();
        drop(allowed);

        revoked.withdrawal().unwrap().withdraw().unwrap();
        drop(revoked);

        assert!(!held.valid());
        assert!(other.valid());
        assert_eq!(std::fs::read_dir(path.join(folder)).unwrap().count(), 2);
        assert!(matches!(restore(path, off), Err(Error::Denied)));
        assert_eq!(std::fs::read_dir(path.join(folder)).unwrap().count(), 0);
        let mut restored = restore(path, on).unwrap();
        let place = Place {
            wall_ns: at(2).wall_ns,
            ..PLACE
        };
        let reading = restored
            .lookup_interval(&at(5), place, PROCESS, 2 * SECOND, |_, _| panic!())
            .unwrap();
        assert_eq!(reading.count, 0);
    }
}

#[test]
fn an_old_request_cannot_erase_a_later_choice() {
    // Replace a grant within the same second. An obsolete reader may still hold the first ID.
    let (scratch, _) = root();
    let path = &scratch.0;
    let mut first = Store::start_minutes(path, Source::Files, GRANT, &at(1)).unwrap();
    let cancel = first.withdrawal().unwrap();
    first.revoke().unwrap();
    drop(first);
    let mut next = Store::allow_minutes(path, Source::Files, &at(1)).unwrap();
    save_pair(&mut next, &at(4)).unwrap();
    drop(next);

    assert_eq!(cancel.withdraw(), Err(Error::Denied));
    let old = Store::open_minutes(path, Source::Files, GRANT, &at(5), RetentionPeriod::DEFAULT);

    assert!(matches!(old, Err(Error::Denied)));
    let mut current = restore(path, Source::Files).unwrap();
    assert_eq!(
        current
            .lookup_interval(&at(5), PLACE, PROCESS, SECOND, |_, _| {})
            .unwrap()
            .count,
        1
    );
}

#[test]
fn cleanup_failure_does_not_restore_access() {
    // An unexpected entry prevents a complete cleanup pass. Leave the foreign entry alone.
    let (scratch, _) = root();
    let path = &scratch.0;
    let mut store = Store::allow_minutes(path, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let foreign = path.join("trial-paths/foreign");
    std::fs::write(&foreign, []).unwrap();

    let result = Store::revoke_minutes(path, Source::Files);

    assert_eq!(result, Err(Error::PendingDeletion));
    std::fs::remove_file(foreign).unwrap();
    assert!(matches!(restore(path, Source::Files), Err(Error::Denied)));
}

#[test]
fn a_damaged_permission_invalidates_an_open_hold() {
    // The parent and old inode can survive loss of the actual choice.
    let (scratch, _) = root();
    let store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    let held = store.witness().unwrap();
    assert!(held.valid());

    std::fs::write(scratch.0.join("allow-files"), []).unwrap();

    assert!(!held.valid());
    drop(store);
    assert!(matches!(
        restore(&scratch.0, Source::Files),
        Err(Error::Denied)
    ));
}

fn save_two_files(store: &mut Store) {
    let mut bytes = one_file();
    bytes.reserve(128);
    assert!(rows::append(&mut bytes, 128, 10, FILE));
    let processes = [Observation {
        identity: PROCESS,
        coverage: Coverage {
            listed: 5,
            ..REPORT.coverage
        },
        count: 2,
        rows: &bytes,
    }];
    let sample = Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: FIRST,
        processes: &processes,
    };
    store
        .save_minute(&store.enroll().unwrap(), &at(2), &[sample])
        .unwrap();
}

#[test]
fn a_reopened_card_stops_on_withdrawal_between_rows() {
    // Remove the persisted grant after receiving the first descriptor.
    let (scratch, _) = root();
    let history = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_two_files(&mut store);
    drop(store);
    let mut seen = Vec::new();

    let result = history.lookup(
        Source::Files,
        || Ok(at(3)),
        PLACE,
        PROCESS,
        SECOND,
        |number, _| {
            seen.push(number);
            if seen.len() == 1 {
                std::fs::remove_file(scratch.0.join("allow-files")).unwrap();
            }
        },
    );

    assert_eq!(seen, [9]);
    assert!(matches!(result, Err(Error::Denied)));
}

#[test]
fn settings_withdrawal_stops_the_writer_between_rows_without_a_scanner() {
    // Withdraw through a separate handle before the scanner could poll its permission.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let period = RetentionPeriod::DEFAULT;
    Store::enable_in(&parent, Source::Files, &at(1), period).unwrap();
    let mut store = Store::resume_in(&parent, Source::Files, &at(1), period)
        .unwrap()
        .unwrap();
    save_two_files(&mut store);
    let mut seen = Vec::new();

    let result = store.lookup_interval(&at(3), PLACE, PROCESS, SECOND, |number, _| {
        seen.push(number);
        assert_eq!(
            Store::disable_in(&parent, Source::Files),
            Err(Error::PendingDeletion)
        );
    });

    assert_eq!(seen, [9]);
    assert_eq!(result, Err(Error::Denied));
    assert!(!store.recording());
    assert!(matches!(store.enroll(), Err(Error::Denied)));
}

#[test]
fn withdrawal_during_reveal_stops_at_the_first_row() {
    // The callback itself can cancel permission. Do not serve the second file.
    let (scratch, _) = root();
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_two_files(&mut store);
    let cancel = store.withdrawal().unwrap();
    let mut seen = Vec::new();

    let result = store.lookup_interval(&at(3), PLACE, PROCESS, SECOND, |number, _| {
        seen.push(number);
        cancel.withdraw().unwrap();
    });

    assert_eq!(seen, [9]);
    assert_eq!(result, Err(Error::Denied));
    assert!(!store.recording());
    assert!(matches!(store.enroll(), Err(Error::Denied)));
}

#[test]
fn withdrawal_after_staging_prevents_publication() {
    // Cancel while the staging file is already synced, without faking a clock error.
    let (scratch, _) = root();
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    let cancel = store.withdrawal().unwrap();
    let mut bytes = Vec::with_capacity(128);
    let processes = [observation(PROCESS, SHARED, &mut bytes)];
    let sample = Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: FIRST,
        processes: &processes,
    };

    let withdrawn = Cell::new(false);
    let result = store.save_minute_checked(&store.enroll().unwrap(), &at(2), &[sample], &|| {
        if staged(&scratch.0) {
            cancel.withdraw()?;
            withdrawn.set(true);
        }
        Ok(2 * SECOND)
    });

    assert!(withdrawn.get());
    assert_eq!(result, Err(Error::Denied));
    assert_eq!(
        std::fs::read_dir(scratch.0.join("trial-paths"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn permission_cannot_move_between_sources_or_recordings() {
    // Even identical grant numbers do not make a copied permission valid.
    let (scratch, _) = root();
    let (other, _) = root();
    for (path, source) in [
        (&scratch.0, Source::Files),
        (&scratch.0, Source::Network),
        (&other.0, Source::Files),
    ] {
        drop(Store::start_minutes(path, source, GRANT, &at(1)).unwrap());
    }
    let original = scratch.0.join("allow-files");

    std::fs::copy(&original, scratch.0.join("allow-network")).unwrap();
    std::fs::copy(&original, other.0.join("allow-files")).unwrap();

    assert!(matches!(
        restore(&scratch.0, Source::Network),
        Err(Error::Denied)
    ));
    assert!(matches!(
        restore(&other.0, Source::Files),
        Err(Error::Denied)
    ));
    assert!(restore(&scratch.0, Source::Files).unwrap().recording());
}
