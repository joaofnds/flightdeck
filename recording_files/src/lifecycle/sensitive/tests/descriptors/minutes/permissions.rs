use super::*;
use crate::lifecycle::sensitive::descriptors::minutes::History;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

fn recording(root: &Path) -> History {
    let path = root.join("files");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .unwrap();
    let metadata = path.metadata().unwrap();
    History::open(&path, (metadata.dev(), metadata.ino())).unwrap()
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
        &at(5),
        PLACE,
        PROCESS,
        SECOND,
        |_, _| panic!(),
    );
    assert!(matches!(result, Err(Error::Denied)));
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
        &at(62),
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
        &at(63),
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
            &at(5),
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
    assert!(matches!(inspect(), Err(Error::Busy)));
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
fn replacing_the_recording_cancels_the_held_and_the_new_read() {
    // Keep the original inode alive. Try both the original and the replacement incident.
    let (scratch, _) = root();
    let original = recording(&scratch.0);
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let (_, witness) = original
        .lookup(Source::Files, &at(5), PLACE, PROCESS, SECOND, |_, _| {})
        .unwrap()
        .unwrap();
    assert!(witness.valid());

    std::fs::rename(scratch.0.join("files"), scratch.0.join("old")).unwrap();
    let replacement = recording(&scratch.0);

    assert!(!witness.valid());
    for history in [original, replacement] {
        let held = history.lookup(
            Source::Files,
            &at(5),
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
            .lookup(Source::Files, &now, PLACE, PROCESS, SECOND, |fd, detail| {
                let Detail::File { path, .. } = detail else {
                    panic!()
                };
                found.push((fd, path == MARKER));
            })
            .unwrap()
            .unwrap();
        assert_eq!(reading.interval, FIRST);
        assert_eq!(found, [(9, true)]);
        assert_eq!(witness.check(&now, FIRST), Ok(()));
        assert_eq!(witness.check(&at(1), FIRST), Err(Error::Denied));

        now.continuous_ns += 1;

        assert_eq!(witness.check(&now, FIRST), Err(Error::Expired));
        let held = history.lookup(Source::Files, &now, PLACE, PROCESS, SECOND, |_, _| panic!());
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
        &at(3),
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

    let result = store.save_minute_checked(&store.enroll().unwrap(), &at(2), &[sample], || {
        assert!(scratch.0.join("trial-paths/pending").exists());
        cancel.withdraw()?;
        Ok(2 * SECOND)
    });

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
