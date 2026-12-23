use super::*;
use std::path::Path;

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

#[test]
fn withdrawal_during_reveal_stops_at_the_first_row() {
    // The callback itself can cancel permission. Do not serve the second file.
    let (scratch, _) = root();
    let mut store = Store::allow_minutes(&scratch.0, Source::Files, &at(1)).unwrap();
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
