use super::*;
use crate::directory::FAIL_SYNC;

#[test]
fn an_interrupted_stop_keeps_the_published_scan_before_and_after_restart() {
    // Leave torn progress beside the last committed marker. A reader cannot
    // repair it, and the next writer must be able to save again.
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    let source = Source::Files;
    let period = RetentionPeriod::DEFAULT;
    let mut store = start(&parent, source, period);
    save_pair(&mut store, &at(4)).unwrap();
    let grant = Store::choice_in(&parent, source).unwrap().unwrap();
    let lookup = || history.lookup(source, || Ok(at(5)), PLACE, PROCESS, SECOND, |_, _| {});
    let (_, held) = lookup().unwrap().unwrap();
    drop(store);
    let staging = scratch.0.join("trial-paths/.progress.tmp");
    std::fs::write(&staging, b"torn").unwrap();

    assert_eq!(held.check(FIRST, || Ok(at(5))), Ok(()));
    assert_eq!(lookup().unwrap().unwrap().0.count, 1);
    assert!(staging.try_exists().unwrap());
    let mut resumed = Store::resume_in(&parent, source, &at(5), period)
        .unwrap()
        .unwrap();

    assert!(!staging.try_exists().unwrap());
    assert!(Store::choice_in(&parent, source).unwrap() == Some(grant));
    assert_eq!(lookup().unwrap().unwrap().0.count, 1);
    save_empty_list(&mut resumed, 6).unwrap();
}

#[test]
fn a_trial_saves_again_after_its_writer_died_writing_the_marker() {
    // Goal: a controlled trial goes on after a crash at any step of a save, as the app does.
    // Method: leave torn progress behind, open the trial again and save.
    let (scratch, _) = root();
    recording(&scratch.0);
    let source = Source::Files;
    let period = RetentionPeriod::DEFAULT;
    let mut store = Store::allow_minutes(&scratch.0, source, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    std::fs::write(scratch.0.join("trial-paths/.progress.tmp"), b"torn").unwrap();

    let mut restored = Store::restore_minutes(&scratch.0, source, &at(5), period).unwrap();

    assert_eq!(save_empty_list(&mut restored, 6), Ok(()));
}

#[test]
fn a_deletion_that_fails_is_reported_although_the_marker_fails_too() {
    // Goal: the recorder learns that an expired minute is still there, which makes it try again,
    // also where the disk takes no new marker either.
    // Method: put a directory in place of the expired minute and another where the marker is
    // staged, then take both away.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let period = RetentionPeriod::from_seconds(60).unwrap();
    let mut store = start(&parent, Source::Files, period);
    save_empty_list(&mut store, 2).unwrap();
    let folder = scratch.0.join("trial-paths");
    let minute = folder.join((2 * SECOND).to_string());
    std::fs::remove_file(&minute).unwrap();
    std::fs::create_dir(&minute).unwrap();
    std::fs::create_dir(folder.join(".progress.tmp")).unwrap();

    assert_eq!(store.maintain(&at(64), period), Err(Error::PendingDeletion));

    std::fs::remove_dir(&minute).unwrap();
    std::fs::remove_dir(folder.join(".progress.tmp")).unwrap();
    assert_eq!(store.maintain(&at(65), period), Ok(()));
}

#[test]
fn withdrawal_wins_over_an_interrupted_stop() {
    // Withdraw while the writer still owns the archive and leave a complete
    // copy of the marker at the scratch name when the writer dies.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let source = Source::Network;
    let period = RetentionPeriod::DEFAULT;
    let mut store = start(&parent, source, period);
    save_empty_list(&mut store, 2).unwrap();
    let folder = scratch.0.join("trial-peers");
    std::fs::copy(folder.join("access"), folder.join(".progress.tmp")).unwrap();
    assert_eq!(
        Store::disable_in(&parent, source),
        Err(Error::PendingDeletion)
    );
    drop(store);

    let resumed = Store::resume_in(&parent, source, &at(3), period).unwrap();

    assert!(resumed.is_none());
    assert_eq!(Store::enabled_in(&parent, source), Ok(false));
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
}

#[test]
fn an_interrupted_policy_change_still_vetoes_progress() {
    // Leave both scratch names behind. Progress can never cancel the veto.
    let (scratch, parent) = root();
    named_recording(&scratch.0, "recording");
    let source = Source::Files;
    let period = RetentionPeriod::DEFAULT;
    drop(start(&parent, source, period));
    let folder = scratch.0.join("trial-paths");
    std::fs::write(folder.join(".access.tmp"), []).unwrap();
    std::fs::copy(folder.join("access"), folder.join(".progress.tmp")).unwrap();

    let resumed = Store::resume_in(&parent, source, &at(2), period).unwrap();

    assert!(resumed.is_none());
    assert_eq!(Store::enabled_in(&parent, source), Ok(false));
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
}

#[test]
fn a_failed_marker_sync_keeps_the_socket_permission_and_observation() {
    // Fail before rename. Read the original tick under the original grant.
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    let source = Source::Network;
    let period = RetentionPeriod::DEFAULT;
    let mut store = start(&parent, source, period);
    let grant = Store::choice_in(&parent, source).unwrap().unwrap();
    save_empty_list(&mut store, 2).unwrap();

    // The first sync ends the deletion.
    FAIL_SYNC.set(2);
    assert_eq!(store.stop(&at(3)), Err(Error::Storage));
    drop(store);
    let resumed = Store::resume_in(&parent, source, &at(4), period).unwrap();

    assert!(resumed.unwrap().recording());
    assert!(Store::choice_in(&parent, source).unwrap() == Some(grant));
    let place = Place {
        wall_ns: at(2).wall_ns,
        ..PLACE
    };
    let (reading, _) = history
        .lookup(
            source,
            || Ok(at(4)),
            place,
            PROCESS,
            2 * SECOND,
            |_, _| panic!(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(reading.interval.first_ns, 2 * SECOND);
    assert_eq!(reading.count, 0);
}

#[test]
fn a_failed_directory_sync_still_expires_only_the_old_observation() {
    // The marker is visible after rename. A card must see its retention cut
    // immediately, even before a new writer takes over.
    let (scratch, parent) = root();
    let history = named_recording(&scratch.0, "recording");
    let source = Source::Files;
    let period = RetentionPeriod::from_seconds(60).unwrap();
    let mut store = start(&parent, source, period);
    save_pair(&mut store, &at(4)).unwrap();

    // Shortening the minute takes two syncs, ending the deletion one and writing the marker one.
    FAIL_SYNC.set(5);
    assert_eq!(store.stop(&at(62)), Err(Error::Storage));

    let early = history.lookup(source, || Ok(at(62)), PLACE, PROCESS, SECOND, |_, _| {});
    assert!(matches!(early, Err(Error::Expired)));
    let late = || history.lookup(source, || Ok(at(62)), LATER, PROCESS, 3 * SECOND, |_, _| {});
    assert_eq!(late().unwrap().unwrap().0.count, 1);
    drop(store);
    let resumed = Store::resume_in(&parent, source, &at(62), period).unwrap();
    assert!(resumed.unwrap().recording());
    assert_eq!(late().unwrap().unwrap().0.count, 1);
}
