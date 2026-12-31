use super::*;
use crate::lifecycle::sensitive::descriptors::minutes::{
    IndexedSample, Interval, Observation, Sample,
};
use std::cell::Cell;

const OTHER: ProcessIdentity = ProcessIdentity {
    pid: 322,
    unique_id: 47,
    ..PROCESS
};
const FIRST: Interval = Interval {
    first_ns: SECOND + 5,
    last_ns: SECOND + 12,
};

#[test]
fn two_processes_share_a_verified_interval_after_restart() {
    // An observed empty list and a file belong to different processes at the same tick.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let bytes = one_file();
    let processes = [
        Observation {
            identity: PROCESS,
            coverage: REPORT.coverage,
            count: 1,
            rows: &bytes,
        },
        Observation {
            identity: OTHER,
            coverage: Coverage::default(),
            count: 0,
            rows: &[],
        },
    ];
    let sample = Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: FIRST,
        processes: &processes,
    };
    store
        .save_minute(&store.enroll().unwrap(), &at(2), &[sample])
        .unwrap();
    drop(store);

    let mut held = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(3),
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    let mut found = Vec::new();
    let first = held
        .lookup_interval(&at(3), PLACE, PROCESS, SECOND, |number, detail| {
            found.push((number, detail == FILE));
        })
        .unwrap();
    let empty = held
        .lookup_interval(&at(3), PLACE, OTHER, SECOND, |_, _| panic!())
        .unwrap();

    assert_eq!(found, [(9, true)]);
    assert_eq!(first.interval, FIRST);
    assert_eq!(first.coverage, REPORT.coverage);
    assert_eq!(first.count, 1);
    assert_eq!(empty.interval, FIRST);
    assert_eq!(empty.count, 0);
}

const LAST: Interval = Interval {
    first_ns: 3 * SECOND + 7,
    last_ns: 3 * SECOND + 19,
};
const NEW: &[u8] = b"/fictional/changed";
const SHARED: &[u8] = b"/fictional/unchanged";

fn observation<'a>(
    identity: ProcessIdentity,
    path: &[u8],
    bytes: &'a mut Vec<u8>,
) -> Observation<'a> {
    let file = Detail::File {
        path,
        device: 42,
        inode: 9,
    };
    assert!(rows::append(bytes, 128, 9, file));
    Observation {
        identity,
        coverage: REPEAT.coverage,
        count: 1,
        rows: bytes,
    }
}

fn save_pair(store: &mut Store, now: &crate::retention::ClockReading) -> Result<(), Error> {
    let mut before = Vec::with_capacity(128);
    let mut after = Vec::with_capacity(128);
    let mut shared = Vec::with_capacity(128);
    let same = observation(OTHER, SHARED, &mut shared);
    let early = [
        observation(PROCESS, MARKER, &mut before),
        Observation { ..same },
    ];
    let late = [observation(PROCESS, NEW, &mut after), same];
    let samples = [
        Sample {
            place: PLACE,
            sampled_ns: SECOND,
            interval: FIRST,
            processes: &early,
        },
        Sample {
            place: LATER,
            sampled_ns: 3 * SECOND,
            interval: LAST,
            processes: &late,
        },
    ];

    store.save_minute(&store.enroll()?, now, &samples)
}

fn cutoff() -> crate::retention::ClockReading {
    let mut now = at(61);
    now.continuous_ns += 5;
    now
}

#[test]
fn malformed_indexes_never_publish_the_valid_prefix() {
    // Omit every observation, repeat one PID, or address past the table in the last tick.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();

    for indexes in [&[][..], &[2, 2], &[1, 2], &[2, 3], &[u32::MAX]] {
        let result = save_indexed_pair(&mut store, indexes, 4 * SECOND);
        assert_eq!(result, Err(Error::Damaged), "indexes {indexes:?}");
    }

    save_pair(&mut store, &at(4)).unwrap();
}

#[test]
fn an_expired_first_index_cannot_publish_its_file_on_retry() {
    // Cross the first tick's deadline during sync. Keep only the two later observations.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    store
        .maintain(&at(1), RetentionPeriod::from_seconds(60).unwrap())
        .unwrap();

    save_indexed_pair(&mut store, &[2, 0], 62 * SECOND).unwrap();
    drop(store);

    let bytes = saved_bytes(&scratch.0);
    assert_eq!(copies(&bytes, MARKER), 0);
    assert_eq!(copies(&bytes, NEW), 1);
    assert_eq!(copies(&bytes, SHARED), 1);
}

#[test]
fn shared_process_indexes_write_the_same_minute_as_separate_observations() {
    // The shared process comes first in memory but second in both recorded ticks.
    let (plain, _) = root();
    let mut store = Store::start_minutes(&plain.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let (indexed, _) = root();
    let mut store = Store::start_minutes(&indexed.0, Source::Files, GRANT, &at(1)).unwrap();

    save_indexed_pair(&mut store, &[2, 0], 4 * SECOND).unwrap();
    drop(store);

    assert_eq!(saved_bytes(&indexed.0), saved_bytes(&plain.0));
}

#[test]
fn the_same_index_in_different_tables_keeps_each_ticks_file() {
    // Both ticks point at slot zero, but the process replaced its open file.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut before = Vec::with_capacity(128);
    let mut after = Vec::with_capacity(128);
    let early = [observation(PROCESS, MARKER, &mut before)];
    let late = [observation(PROCESS, NEW, &mut after)];
    let samples = [
        IndexedSample {
            sample: Sample {
                place: PLACE,
                sampled_ns: SECOND,
                interval: FIRST,
                processes: &early,
            },
            indexes: &[0],
        },
        IndexedSample {
            sample: Sample {
                place: LATER,
                sampled_ns: 3 * SECOND,
                interval: LAST,
                processes: &late,
            },
            indexes: &[0],
        },
    ];

    store
        .save_indexed_minute_checked(&store.enroll_minutes().unwrap(), &at(4), &samples, &|| {
            Ok(4 * SECOND)
        })
        .unwrap();
    drop(store);

    let bytes = saved_bytes(&scratch.0);
    assert_eq!(copies(&bytes, MARKER), 1);
    assert_eq!(copies(&bytes, NEW), 1);
}

fn save_indexed_pair(store: &mut Store, last: &[u32], publication_ns: u64) -> Result<(), Error> {
    let mut before = Vec::with_capacity(128);
    let mut after = Vec::with_capacity(128);
    let mut shared = Vec::with_capacity(128);
    let processes = [
        observation(OTHER, SHARED, &mut shared),
        observation(PROCESS, MARKER, &mut before),
        observation(PROCESS, NEW, &mut after),
    ];
    let samples = [
        IndexedSample {
            sample: Sample {
                place: PLACE,
                sampled_ns: SECOND,
                interval: FIRST,
                processes: &processes,
            },
            indexes: &[1, 0],
        },
        IndexedSample {
            sample: Sample {
                place: LATER,
                sampled_ns: 3 * SECOND,
                interval: LAST,
                processes: &processes,
            },
            indexes: last,
        },
    ];
    store.save_indexed_minute_checked(&store.enroll_minutes()?, &at(4), &samples, &|| {
        Ok(publication_ns)
    })
}

fn saved_bytes(root: &std::path::Path) -> Vec<u8> {
    saved_at(root, LAST.first_ns)
}

fn saved_at(root: &std::path::Path, key: u64) -> Vec<u8> {
    use crate::compression::Decompressor;
    use crate::directory::Directory;
    use crate::lifecycle::sensitive::storage::{Layout, Storage};

    let directory = Directory::open(root).unwrap();
    let mut storage = Storage::open(&directory, Source::Files, Layout::Minutes).unwrap();
    assert_eq!(storage.times().unwrap(), (vec![key], true));
    let state = storage.saved().unwrap().unwrap();
    storage
        .reveal(&state, key, |frame| {
            let length = u32::from_le_bytes(*frame.first_chunk().unwrap());
            assert!(length < 4096);
            let mut bytes = vec![0; usize::try_from(length).unwrap()];
            Decompressor::new()
                .decompress(&frame[4..], &mut bytes)
                .unwrap();
            bytes
        })
        .unwrap()
}

fn copies(bytes: &[u8], path: &[u8]) -> usize {
    bytes
        .windows(path.len())
        .filter(|part| *part == path)
        .count()
}

#[test]
fn a_cut_inside_the_interval_forgets_only_the_expired_lists() {
    // Decompress the actual file so filtering a hold cannot hide expired bytes.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    assert_eq!(copies(&saved_bytes(&scratch.0), SHARED), 1);

    let period = RetentionPeriod::from_seconds(60).unwrap();
    let mut store =
        Store::open_minutes(&scratch.0, Source::Files, GRANT, &cutoff(), period).unwrap();
    let mut paths = Vec::new();
    store
        .lookup_interval(&cutoff(), LATER, OTHER, 3 * SECOND, |_, detail| {
            let Detail::File { path, .. } = detail else {
                panic!()
            };
            paths.push(path.to_vec());
        })
        .unwrap();
    drop(store);
    let bytes = saved_bytes(&scratch.0);

    assert_eq!(paths, [SHARED]);
    assert_eq!(copies(&bytes, MARKER), 0);
    assert_eq!(copies(&bytes, NEW), 1);
    assert_eq!(copies(&bytes, SHARED), 1);
}

#[test]
fn a_delayed_batch_cannot_restore_an_expired_path_after_lengthening() {
    // Let retention cut the queued batch before the first publication.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let short = RetentionPeriod::from_seconds(60).unwrap();
    store.maintain(&cutoff(), short).unwrap();
    store.maintain(&cutoff(), RetentionPeriod::DEFAULT).unwrap();

    save_pair(&mut store, &at(100)).unwrap();
    drop(store);
    let bytes = saved_bytes(&scratch.0);

    assert_eq!(copies(&bytes, MARKER), 0);
    assert_eq!(copies(&bytes, NEW), 1);
    assert_eq!(copies(&bytes, SHARED), 1);
}

#[test]
fn opening_the_single_scan_store_cannot_erase_minutes() {
    // Even the correct grant cannot change the layout of an existing source.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);

    let wrong = Store::open(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(4),
        RetentionPeriod::DEFAULT,
    );

    assert!(matches!(wrong, Err(Error::Denied)));
    assert_eq!(copies(&saved_bytes(&scratch.0), NEW), 1);
}

#[test]
fn a_new_enrollment_cannot_publish_the_same_tick_with_a_different_interval() {
    // A restart cannot give a held sample two answers for the same process.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let mut store = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(4),
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    let processes = [Observation {
        identity: PROCESS,
        coverage: Coverage::default(),
        count: 0,
        rows: &[],
    }];
    let duplicate = Sample {
        place: LATER,
        sampled_ns: 3 * SECOND,
        interval: Interval {
            first_ns: 3 * SECOND + 20,
            last_ns: 3 * SECOND + 22,
        },
        processes: &processes,
    };

    let result = store.save_minute(&store.enroll().unwrap(), &at(4), &[duplicate]);

    assert_eq!(result, Err(Error::Damaged));
}

#[test]
fn the_next_second_cannot_supply_the_end_of_a_scan() {
    // A scan beginning inside the tick must finish strictly before its upper boundary.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let processes = [Observation {
        identity: PROCESS,
        coverage: Coverage::default(),
        count: 0,
        rows: &[],
    }];
    let late = Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: Interval {
            last_ns: 2 * SECOND,
            ..FIRST
        },
        processes: &processes,
    };

    let result = store.save_minute(&store.enroll().unwrap(), &at(3), &[late]);

    assert_eq!(result, Err(Error::Damaged));
}

#[test]
fn an_interrupted_replacement_is_discarded_and_the_saved_cut_reapplied() {
    // Leave the old minute in place after saving the floor and staging a replacement.
    use crate::lifecycle::sensitive::storage::{Layout, Storage};
    let (scratch, directory) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let storage = Storage::open(&directory, Source::Files, Layout::Minutes).unwrap();
    let mut state = storage.saved().unwrap().unwrap();
    state.earliest_ns = FIRST.first_ns + 1;
    state.last_ns = cutoff().continuous_ns;
    storage.save(Some(&state)).unwrap();
    let pending = scratch.0.join("trial-paths/pending");
    std::fs::write(&pending, MARKER).unwrap();
    drop(storage);

    let opened = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(80),
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    drop(opened);

    assert!(!pending.exists());
    assert_eq!(copies(&saved_bytes(&scratch.0), MARKER), 0);
}

#[test]
fn missing_seconds_and_different_images_never_inherit_a_list() {
    // Keep an identical list before and after the gap. Then change only the PID version.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let missed = Place {
        tick: 3,
        wall_ns: 10_002 * SECOND,
        ..PLACE
    };
    let image = ProcessIdentity {
        pid_version: 3,
        ..OTHER
    };

    let gap = store.lookup_interval(&at(4), missed, OTHER, 2 * SECOND, |_, _| panic!());
    let changed = store.lookup_interval(&at(4), LATER, image, 3 * SECOND, |_, _| panic!());

    assert_eq!(gap, Err(Error::Missing));
    assert_eq!(changed, Err(Error::Missing));
}

#[test]
fn renaming_a_minute_cannot_extend_its_retention() {
    // A name well beyond the cut must still agree with its sealed observation time.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    drop(store);
    let paths = scratch.0.join("trial-paths");
    let later = paths.join((90 * SECOND).to_string());
    std::fs::rename(paths.join(LAST.first_ns.to_string()), &later).unwrap();

    let period = RetentionPeriod::from_seconds(90).unwrap();
    let result = Store::open_minutes(&scratch.0, Source::Files, GRANT, &at(100), period);

    assert!(matches!(result, Err(Error::PendingDeletion)));
    assert!(!later.exists());
}

#[test]
fn the_next_batch_cannot_overlap_the_preceding_scan() {
    // Sample just after the earlier lower bound but before verification finished.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let processes = [Observation {
        identity: PROCESS,
        coverage: Coverage::default(),
        count: 0,
        rows: &[],
    }];
    let duplicate = Sample {
        place: Place { tick: 5, ..LATER },
        sampled_ns: 3 * SECOND + 10,
        interval: Interval {
            first_ns: 3 * SECOND + 11,
            last_ns: 3 * SECOND + 16,
        },
        processes: &processes,
    };

    let result = store.save_minute(&store.enroll().unwrap(), &at(4), &[duplicate]);

    assert_eq!(result, Err(Error::Damaged));
}

#[test]
fn the_first_lookup_after_a_boot_change_revokes_old_holds() {
    // The held place still names the previous boot when the clock reports the new one.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    let witness = store.witness().unwrap();
    let mut reboot = at(5);
    reboot.boot = 2;

    let result = store.lookup_interval(&reboot, PLACE, PROCESS, SECOND, |_, _| panic!());

    assert_eq!(result, Err(Error::Denied));
    assert!(!witness.valid());
    assert!(!store.recording());
}

#[test]
fn a_wholly_expired_sample_is_distinct_from_a_missing_scan() {
    // Advance past the last possible instant of the sample after stopping.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_pair(&mut store, &at(4)).unwrap();
    store.stop(&at(4)).unwrap();
    store
        .maintain(&at(62), RetentionPeriod::from_seconds(60).unwrap())
        .unwrap();

    let result = store.lookup_interval(&at(62), PLACE, PROCESS, SECOND, |_, _| panic!());

    assert_eq!(result, Err(Error::Expired));
}

fn replace_minute(directory: &crate::directory::Directory, key: u64, bytes: &[u8]) {
    use crate::compression::Compressor;
    use crate::lifecycle::sensitive::storage::{Layout, Storage};

    let mut packed = vec![0; 8192];
    let length = Compressor::new(1, 4096)
        .compress(bytes, &mut packed[4..])
        .unwrap();
    packed[..4].copy_from_slice(&u32::try_from(bytes.len()).unwrap().to_le_bytes());
    let storage = Storage::open(directory, Source::Files, Layout::Minutes).unwrap();
    let state = storage.saved().unwrap().unwrap();
    storage.replace(&state, key, &packed[..4 + length]).unwrap();
}

fn damaged(mutate: impl FnOnce(&mut Vec<u8>)) {
    refuses(|store| save_pair(store, &at(4)).unwrap(), mutate);
}

/// Saves a minute, damages it on the disk and has the store that opens it delete it.
fn refuses(save: impl FnOnce(&mut Store), mutate: impl FnOnce(&mut Vec<u8>)) {
    let (scratch, directory) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save(&mut store);
    drop(store);
    let mut bytes = saved_bytes(&scratch.0);
    mutate(&mut bytes);
    replace_minute(&directory, LAST.first_ns, &bytes);

    let result = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(4),
        RetentionPeriod::DEFAULT,
    );

    assert!(matches!(result, Err(Error::PendingDeletion)));
    let minute = LAST.first_ns.to_string();
    assert!(!scratch.0.join("trial-paths").join(minute).exists());
}

fn save_empty_list(store: &mut Store, second: u64) -> Result<(), Error> {
    save_empty_list_at(store, second, &at(second))
}

fn save_empty_list_at(
    store: &mut Store,
    second: u64,
    now: &crate::retention::ClockReading,
) -> Result<(), Error> {
    let time = at(second);
    let sample = Sample {
        place: Place {
            tick: second,
            wall_ns: time.wall_ns,
            ..PLACE
        },
        sampled_ns: time.continuous_ns,
        interval: Interval {
            first_ns: time.continuous_ns,
            last_ns: time.continuous_ns,
        },
        processes: &[Observation {
            identity: PROCESS,
            coverage: Coverage::default(),
            count: 0,
            rows: &[],
        }],
    };
    store.save_minute(&store.enroll()?, now, &[sample])
}

#[test]
fn appending_checks_the_owner_even_when_no_previous_rows_are_kept() {
    // Far from expiry, maintenance checks only the envelope. Keep it valid
    // but clear the PID after the run, tick, step, list ordinal and report.
    let (scratch, directory) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_empty_list(&mut store, 90).unwrap();
    drop(store);
    let key = 90 * SECOND;
    let mut bytes = saved_at(&scratch.0, key);
    let pid = 16 + 48 + 12 + 4 + 21;
    assert_eq!(&bytes[pid..pid + 4], &PROCESS.pid.to_le_bytes());
    bytes[pid..pid + 4].fill(0);
    replace_minute(&directory, key, &bytes);
    let mut store = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(91),
        RetentionPeriod::DEFAULT,
    )
    .unwrap();

    let result = save_empty_list(&mut store, 150);

    assert_eq!(result, Err(Error::Damaged));
}

#[test]
fn a_complete_minute_rejects_trailing_bytes() {
    // A valid first tick cannot make a partial final tick readable.
    damaged(|bytes| bytes.push(1));
}

#[test]
fn an_impossible_interval_refuses_the_whole_minute() {
    // The first lower bound follows the run, part, tick and two clocks.
    damaged(|bytes| bytes[44..52].fill(0));
}

#[test]
fn a_files_grant_cannot_publish_or_delete_network_observations() {
    // Publish a TCP listener, then withdraw files under the same grant and time.
    let (scratch, _) = root();
    let mut files = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut network = Store::start_minutes(&scratch.0, Source::Network, GRANT, &at(1)).unwrap();
    let listener = Detail::Internet {
        local: ([127, 0, 0, 1], 8080).into(),
        peer: None,
        transport: 6,
        state: Some(1),
    };
    let mut bytes = Vec::with_capacity(128);
    assert!(rows::append(&mut bytes, 128, 8, listener));
    let processes = [Observation {
        identity: PROCESS,
        coverage: REPEAT.coverage,
        count: 1,
        rows: &bytes,
    }];
    let samples = [Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: FIRST,
        processes: &processes,
    }];
    let wrong = files.enroll().unwrap();

    assert_eq!(
        network.save_minute(&wrong, &at(2), &samples),
        Err(Error::Denied)
    );
    assert_eq!(
        files.save_minute(&wrong, &at(2), &samples),
        Err(Error::Damaged)
    );
    network
        .save_minute(&network.enroll().unwrap(), &at(2), &samples)
        .unwrap();
    files.revoke().unwrap();
    let mut found = Vec::new();
    network
        .lookup_interval(&at(3), PLACE, PROCESS, SECOND, |number, detail| {
            found.push((number, detail == listener));
        })
        .unwrap();

    assert_eq!(found, [(8, true)]);
    assert_eq!(
        files.save_minute(&wrong, &at(3), &samples),
        Err(Error::Denied)
    );
}

#[cfg(feature = "capacity")]
mod capacity;

#[test]
fn a_failed_minute_mapping_leaves_the_store_usable() {
    // Fail the write before publication, retry it and fail a read without losing the minute.
    use crate::open_file::FAIL_MAP;
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    FAIL_MAP.set(1);
    assert_eq!(save_pair(&mut store, &at(4)), Err(Error::Busy));
    save_pair(&mut store, &at(4)).unwrap();
    // Let retention check the minute first, then refuse the actual lookup.
    FAIL_MAP.set(2);

    let result = store.lookup_interval(&at(4), PLACE, PROCESS, SECOND, |_, _| panic!());
    drop(store);

    assert_eq!(result, Err(Error::Busy));
    assert_eq!(copies(&saved_bytes(&scratch.0), NEW), 1);
}

/// Whether a save has written its minute and not yet published it.
fn staged(parent: &std::path::Path) -> bool {
    parent.join("trial-paths/pending").exists()
}

#[test]
fn a_prepared_minute_cannot_outlive_the_grant_or_the_retention_window() {
    // Change permission or time once the staging file is written. Neither it
    // nor a readable minute may survive the refusal.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut bytes = Vec::with_capacity(128);
    let processes = [observation(PROCESS, SHARED, &mut bytes)];
    let samples = [Sample {
        place: PLACE,
        sampled_ns: SECOND,
        interval: FIRST,
        processes: &processes,
    }];
    let grant = store.enroll_minutes().unwrap();
    for expected in [Error::Denied, Error::Expired] {
        let result = store.save_minute_checked(&grant, &at(2), &samples, &|| {
            if !staged(&scratch.0) {
                Ok(2 * SECOND)
            } else if expected == Error::Denied {
                Err(Error::Denied)
            } else {
                Ok(50_000 * SECOND)
            }
        });
        assert_eq!(result, Err(expected));
        assert_eq!(
            std::fs::read_dir(scratch.0.join("trial-paths"))
                .unwrap()
                .count(),
            1
        );
    }
}

#[test]
fn expiry_during_staging_preserves_the_unexpired_suffix() {
    // At second 62, which comes once the staging file is written, only the first of the two
    // observations is too old.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let period = RetentionPeriod::from_seconds(60).unwrap();
    store.maintain(&at(1), period).unwrap();
    let mut bytes = Vec::with_capacity(128);
    let processes = [observation(PROCESS, SHARED, &mut bytes)];
    let samples = [
        Sample {
            place: PLACE,
            sampled_ns: SECOND,
            interval: FIRST,
            processes: &processes,
        },
        Sample {
            place: LATER,
            sampled_ns: 3 * SECOND,
            interval: LAST,
            processes: &processes,
        },
    ];

    let second = Cell::new(4);

    store
        .save_minute_checked(&store.enroll_minutes().unwrap(), &at(4), &samples, &|| {
            if staged(&scratch.0) {
                second.set(62);
            }
            Ok(second.get() * SECOND)
        })
        .unwrap();
    drop(store);

    let mut held = Store::open_minutes(&scratch.0, Source::Files, GRANT, &at(62), period).unwrap();
    assert!(matches!(
        held.lookup_interval(&at(62), PLACE, PROCESS, SECOND, |_, _| unreachable!()),
        Err(Error::Expired | Error::Missing)
    ));
    let found = held
        .lookup_interval(&at(62), LATER, PROCESS, 3 * SECOND, |_, _| {})
        .unwrap();
    assert_eq!(found.interval, LAST);
}

mod borrowed;
mod bound;
mod checked;
mod order;
mod owners;
mod permissions;
mod rests;
mod steps;
