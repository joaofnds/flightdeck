use super::{Error, GRANT, MARKER, SECOND, at, root};
use crate::lifecycle::sensitive::descriptors::{Coverage, Detail, Report, Source, Store, rows};
use crate::read::Place;
use crate::retention::RetentionPeriod;
use crate::second::ProcessIdentity;

const PLACE: Place = Place {
    wall_ns: 10_001 * SECOND,
    boot: 1,
    run: [3; 16],
    part: 7,
    tick: 2,
};
const PROCESS: ProcessIdentity = ProcessIdentity {
    pid: 321,
    unique_id: 46,
    pid_version: 2,
    start_awake_ns: 1,
};
const FILE: Detail<'static> = Detail::File {
    path: MARKER,
    device: 42,
    inode: 85,
};
const REPORT: Report = Report {
    continuous_ns: SECOND + 5,
    coverage: Coverage {
        listed: 4,
        missed: 1,
        denied: 1,
        unsupported: 1,
        truncated: false,
    },
    count: 1,
};

const LATER: Place = Place {
    tick: 4,
    wall_ns: 10_003 * SECOND,
    ..PLACE
};
const REPEAT: Report = Report {
    continuous_ns: 3 * SECOND + 7,
    coverage: Coverage {
        listed: 1,
        denied: 0,
        missed: 0,
        unsupported: 0,
        truncated: false,
    },
    count: 1,
};

#[test]
fn an_unchanged_list_is_saved_once_with_each_scan_and_no_inferred_seconds() {
    // Leave a hole between two observations with different coverage and reopen the store.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    let bytes = one_file();
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &bytes)
        .unwrap();
    store
        .save(&enrollment, &at(4), LATER, PROCESS, &REPEAT, &bytes)
        .unwrap();
    drop(store);

    let now = at(5);
    let mut held = Store::open(
        &scratch.0,
        Source::Files,
        GRANT,
        &now,
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    let mut found = Vec::new();
    let first = held.lookup(&now, PLACE, PROCESS, SECOND, |number, detail| {
        found.push((number, detail == FILE));
    });
    let missed = Place {
        tick: 3,
        wall_ns: 10_002 * SECOND,
        ..PLACE
    };
    let gap = held.lookup(&now, missed, PROCESS, 2 * SECOND, |_, _| {
        panic!("unobserved")
    });
    let last = held.lookup(&now, LATER, PROCESS, 3 * SECOND, |number, detail| {
        found.push((number, detail == FILE));
    });

    assert_eq!(first, Ok(REPORT));
    assert_eq!(gap, Err(Error::Missing));
    assert_eq!(last, Ok(REPEAT));
    assert_eq!(found, [(9, true), (9, true)]);
    assert_eq!(super::copies(&scratch.0, MARKER), 1);
}

#[test]
fn the_recorded_path_and_coverage_survive_a_stop_and_reopen() {
    // The scan starts just after the sampled tick. Find it again six hours later.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    assert!(store.recording());
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();
    store.stop(&at(2)).unwrap();
    drop(store);

    let now = at(21_601);
    let mut resumed = Store::open(
        &scratch.0,
        Source::Files,
        GRANT,
        &now,
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    assert!(!resumed.recording());
    let mut found = Vec::new();
    let recovered = resumed.lookup(&now, PLACE, PROCESS, SECOND, |number, detail| {
        found.push((number, detail == FILE));
    });

    assert_eq!(recovered, Ok(REPORT));
    assert_eq!(found, [(9, true)]);

    resumed.revoke().unwrap();
    assert_eq!(super::copies(&scratch.0, MARKER), 0);
}

fn one_file() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(128);
    assert!(rows::append(&mut bytes, 128, 9, FILE));
    bytes
}

#[test]
fn the_source_must_cover_every_row_before_any_can_be_saved() {
    // Place a network observation after a valid path, then try the same path twice.
    let (scratch, _) = root();
    let mut files = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = files.enroll().unwrap();
    let mut report = REPORT;
    report.count += 1;
    report.coverage.listed += 1;
    let network = Detail::Internet {
        local: ([127, 0, 0, 1], 1234).into(),
        peer: None,
        transport: 17,
        state: None,
    };
    for (number, detail) in [(7, network), (9, FILE)] {
        let mut bytes = one_file();
        assert!(rows::append(&mut bytes, 128, number, detail));

        let saved = files.save(&enrollment, &at(2), PLACE, PROCESS, &report, &bytes);

        assert_eq!(saved, Err(Error::Damaged));
        assert_eq!(super::copies(&scratch.0, MARKER), 0);
    }
}

#[test]
fn damage_after_a_complete_row_hides_the_entire_scan() {
    // Append a fragment but recompute the outer checksum so the row parser sees it.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();
    let path = scratch.0.join("trial-paths").join("0");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.truncate(bytes.len() - 4);
    bytes.push(1);
    bytes.extend_from_slice(&crate::crc32c(&bytes).to_le_bytes());
    std::fs::write(path, bytes).unwrap();

    let result = store.lookup(&at(2), PLACE, PROCESS, SECOND, |_, _| {
        panic!("partial reveal")
    });

    assert_eq!(result, Err(Error::Damaged));
}

#[test]
fn the_same_process_and_tick_cannot_choose_between_two_observations() {
    // Save two scans a nanosecond apart within the same tick.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    let mut next = REPORT;
    next.continuous_ns += 1;
    for report in [REPORT, next] {
        store
            .save(&enrollment, &at(2), PLACE, PROCESS, &report, &one_file())
            .unwrap();
    }

    let result = store.lookup(&at(2), PLACE, PROCESS, SECOND, |_, _| {
        panic!("ambiguous reveal")
    });

    assert_eq!(result, Err(Error::Damaged));
}

#[test]
fn a_reused_pid_cannot_replace_or_reveal_a_saved_scan() {
    // Keep the PID and observation time unchanged but replace the process incarnation.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    let now = at(2);
    let replacement = ProcessIdentity {
        pid_version: 3,
        ..PROCESS
    };
    let bytes = one_file();
    store
        .save(&enrollment, &now, PLACE, PROCESS, &REPORT, &bytes)
        .unwrap();
    assert_eq!(
        store.save(&enrollment, &now, PLACE, replacement, &REPORT, &bytes),
        Err(Error::Storage)
    );

    let later = Place { tick: 3, ..PLACE };
    for (place, process) in [(PLACE, replacement), (later, PROCESS)] {
        let result = store.lookup(&now, place, process, SECOND, |_, _| panic!("wrong scan"));
        assert_eq!(result, Err(Error::Missing));
    }

    assert_eq!(
        store.lookup(&now, PLACE, PROCESS, SECOND, |_, detail| assert!(
            detail == FILE
        )),
        Ok(REPORT)
    );
}

#[test]
fn the_sample_window_includes_its_first_instant_and_excludes_the_next_second() {
    // Ask for the same scan on either side of both ends of the lookup interval.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(0)).unwrap();
    let enrollment = store.enroll().unwrap();
    let now = at(2);
    store
        .save(&enrollment, &now, PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();

    let time = REPORT.continuous_ns;
    for sample in [time - SECOND, time + 1] {
        let result = store.lookup(&now, PLACE, PROCESS, sample, |_, _| panic!("outside tick"));
        assert_eq!(result, Err(Error::Missing));
    }
    for sample in [time - SECOND + 1, time] {
        let result = store.lookup(&now, PLACE, PROCESS, sample, |_, detail| {
            assert!(detail == FILE);
        });
        assert_eq!(result, Ok(REPORT));
    }
}

#[test]
fn a_new_grant_cannot_save_a_pending_scan_even_at_the_same_instant() {
    // Replace both the directory and the grant after the scan, without advancing time.
    let (first, _) = root();
    let mut old = Store::start(&first.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = old.enroll().unwrap();
    let bytes = one_file();
    old.revoke().unwrap();
    let (second, _) = root();
    let mut fresh = Store::start(&second.0, Source::Files, GRANT + 1, &at(1)).unwrap();

    let result = fresh.save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &bytes);

    assert_eq!(result, Err(Error::Denied));
    assert_eq!(super::copies(&second.0, MARKER), 0);
}

#[test]
fn an_expired_sample_is_distinct_from_a_time_before_the_grant() {
    // Reopen after the entire scan window expires and compare the preceding second.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();
    drop(store);

    let now = at(super::LIMIT + 2);
    let mut resumed = Store::open(
        &scratch.0,
        Source::Files,
        GRANT,
        &now,
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    let before = resumed.lookup(&now, PLACE, PROCESS, 0, |_, _| panic!("before grant"));
    let expired = resumed.lookup(&now, PLACE, PROCESS, SECOND, |_, _| panic!("expired"));

    assert_eq!(before, Err(Error::Missing));
    assert_eq!(expired, Err(Error::Expired));
}

#[test]
fn a_revealed_scan_loses_its_witness_on_revocation() {
    // Drop the reader and take the same lock again while its witness remains in use.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    let now = at(2);
    store
        .save(&enrollment, &now, PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();
    store
        .lookup(&now, PLACE, PROCESS, SECOND, |_, detail| {
            assert!(detail == FILE);
        })
        .unwrap();
    let first = store.witness().unwrap();
    drop(store);
    assert!(first.valid());

    let mut resumed = Store::open(
        &scratch.0,
        Source::Files,
        GRANT,
        &now,
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    assert!(!first.valid());
    let current = resumed.witness().unwrap();
    assert!(current.valid());
    resumed.revoke().unwrap();

    assert!(!current.valid());
    assert!(matches!(resumed.witness(), Err(Error::Denied)));
}

#[test]
fn an_observation_whose_list_disappears_cannot_attach_to_a_later_save() {
    // Lose the immutable list between scans and try to save the same bytes again.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    let bytes = one_file();
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &bytes)
        .unwrap();
    std::fs::remove_file(scratch.0.join("trial-paths/0")).unwrap();

    let result = store.save(&enrollment, &at(4), LATER, PROCESS, &REPEAT, &bytes);

    assert_eq!(result, Err(Error::PendingDeletion));
    assert_eq!(super::copies(&scratch.0, MARKER), 0);
    assert_eq!(
        store.lookup(&at(4), PLACE, PROCESS, SECOND, |_, _| panic!("reattached")),
        Err(Error::Missing)
    );
}

#[test]
fn damaged_scan_times_cannot_keep_a_private_list_past_its_cutoff() {
    // Damage the observation record so no age can be established during cleanup.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();
    let index = scratch
        .0
        .join("trial-paths")
        .join(super::super::storage::SLOTS.to_string());
    std::fs::write(&index, b"torn").unwrap();

    let result = store.maintain(&at(super::LIMIT + 2), RetentionPeriod::DEFAULT);

    assert_eq!(result, Err(Error::PendingDeletion));
    assert_eq!(super::copies(&scratch.0, MARKER), 0);
    assert!(!index.try_exists().unwrap());
}

#[test]
fn a_retention_cut_removes_only_the_expired_uses_of_a_list() {
    // At 62 seconds only the second scan is young enough. Lengthening cannot restore the first.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    let bytes = one_file();
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &bytes)
        .unwrap();
    store
        .save(&enrollment, &at(4), LATER, PROCESS, &REPEAT, &bytes)
        .unwrap();
    let minute = RetentionPeriod::from_seconds(60).unwrap();

    store.maintain(&at(62), minute).unwrap();
    drop(store);
    let mut resumed = Store::open(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(63),
        RetentionPeriod::DEFAULT,
    )
    .unwrap();

    assert_eq!(super::copies(&scratch.0, &PLACE.wall_ns.to_le_bytes()), 0);
    assert_eq!(super::copies(&scratch.0, MARKER), 1);
    assert_eq!(
        resumed.lookup(&at(63), PLACE, PROCESS, SECOND, |_, _| panic!("expired")),
        Err(Error::Expired)
    );
    assert_eq!(
        resumed.lookup(&at(63), LATER, PROCESS, 3 * SECOND, |_, detail| assert!(
            detail == FILE
        )),
        Ok(REPEAT)
    );
    resumed.maintain(&at(64), minute).unwrap();
    assert_eq!(super::copies(&scratch.0, MARKER), 0);
}

#[test]
fn a_list_without_published_observations_is_removed_before_replay() {
    // Simulate interruption between the two renames. Neither file may survive recovery.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();
    drop(store);
    let folder = scratch.0.join("trial-paths");
    std::fs::rename(
        folder.join(super::super::storage::SLOTS.to_string()),
        folder.join("pending"),
    )
    .unwrap();

    let mut resumed = Store::open(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(3),
        RetentionPeriod::DEFAULT,
    )
    .unwrap();

    assert_eq!(
        resumed.lookup(&at(3), PLACE, PROCESS, SECOND, |_, _| panic!(
            "not published"
        )),
        Err(Error::Missing)
    );
    assert_eq!(super::copies(&scratch.0, MARKER), 0);
    assert!(!folder.join("pending").try_exists().unwrap());
}

#[test]
fn changing_an_inode_keeps_both_versions_of_the_same_path() {
    // Replace a file without changing the displayed path or the descriptor number.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    let replacement = Detail::File {
        path: MARKER,
        device: 42,
        inode: 86,
    };
    let mut bytes = Vec::with_capacity(128);
    assert!(rows::append(&mut bytes, 128, 9, replacement));

    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();
    store
        .save(&enrollment, &at(4), LATER, PROCESS, &REPEAT, &bytes)
        .unwrap();

    assert_eq!(super::copies(&scratch.0, MARKER), 2);
    assert_eq!(
        store.lookup(&at(4), PLACE, PROCESS, SECOND, |_, detail| assert!(
            detail == FILE
        )),
        Ok(REPORT)
    );
    assert_eq!(
        store.lookup(&at(4), LATER, PROCESS, 3 * SECOND, |_, detail| assert!(
            detail == replacement
        )),
        Ok(REPEAT)
    );
}

#[test]
fn an_unrelated_file_cannot_prevent_expiry_of_a_known_list() {
    // Cleanup must remove both private files without treating a foreign file as ours.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();
    let other = scratch.0.join("trial-paths/.DS_Store");
    std::fs::write(&other, b"other").unwrap();

    let result = store.maintain(&at(super::LIMIT + 2), RetentionPeriod::DEFAULT);

    assert_eq!(result, Err(Error::PendingDeletion));
    assert_eq!(super::copies(&scratch.0, MARKER), 0);
    assert_eq!(std::fs::read(other).unwrap(), b"other");
}

#[test]
fn an_older_list_cannot_replace_the_new_occupant_of_its_slot() {
    // Restore a complete, correctly checksummed file from a previous use of slot zero.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    store
        .save(&enrollment, &at(2), PLACE, PROCESS, &REPORT, &one_file())
        .unwrap();
    let path = scratch.0.join("trial-paths/0");
    let old = std::fs::read(&path).unwrap();
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    store.maintain(&at(62), minute).unwrap();
    let new = Report {
        continuous_ns: 62 * SECOND,
        ..REPORT
    };
    store
        .save(&enrollment, &at(62), LATER, PROCESS, &new, &one_file())
        .unwrap();

    std::fs::write(path, old).unwrap();
    let result = store.maintain(&at(63), minute);

    assert_eq!(result, Err(Error::PendingDeletion));
    assert_eq!(super::copies(&scratch.0, MARKER), 0);
}

#[test]
fn a_full_store_still_accepts_new_observations_of_a_known_list() {
    // Use the same path under distinct process identities. Every identity needs a separate slot.
    let (scratch, _) = root();
    let mut store = Store::start(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let enrollment = store.enroll().unwrap();
    let rows = one_file();
    for index in 0..crate::convert::u64_from_usize(super::super::storage::SLOTS) {
        let process = ProcessIdentity {
            unique_id: PROCESS.unique_id + index,
            ..PROCESS
        };
        let report = Report {
            continuous_ns: REPORT.continuous_ns + index,
            ..REPORT
        };
        store
            .save(&enrollment, &at(2), PLACE, process, &report, &rows)
            .unwrap();
    }
    let different = ProcessIdentity {
        pid_version: 99,
        ..PROCESS
    };

    let refused = store.save(&enrollment, &at(4), LATER, different, &REPEAT, &rows);
    let repeat = store.save(&enrollment, &at(4), LATER, PROCESS, &REPEAT, &rows);

    assert_eq!(refused, Err(Error::Full));
    assert_eq!(repeat, Ok(()));
    assert_eq!(
        store.lookup(&at(4), LATER, PROCESS, 3 * SECOND, |_, detail| assert!(
            detail == FILE
        )),
        Ok(REPEAT)
    );
    assert_eq!(
        store.lookup(&at(4), LATER, different, 3 * SECOND, |_, _| panic!(
            "unrecorded"
        )),
        Err(Error::Missing)
    );
}

mod minutes;
