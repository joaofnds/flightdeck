use super::{MORNING, Mac, Process, no_steps, notices_of, open_part, recording_path, run, seconds};
use crate::directory::FAIL_SYNC;
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::read_seconds;
use crate::lifecycle::{Notice, Recording, StartRefusal, recovery_tests::InterruptedSeal};
use crate::lifecycle::{Step, harness::files};

#[test]
fn an_unreadable_header_is_kept_for_repair() {
    // Goal: a damaged header must not cause the only copy of a minute to be deleted.
    // Method: damage the magic of a five-second open file and look for the exact bytes twice.
    let scratch = Scratch::new("bad-header");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 5, 1);
    drop(process);
    let source = open_part(&path, 0);
    let mut damaged = std::fs::read(&source).unwrap();
    damaged[0] ^= 1;
    std::fs::write(&source, &damaged).unwrap();

    drop(Process::start(&path, &mac, run(2), &mut no_steps).unwrap());
    drop(Process::start(&path, &mac, run(3), &mut no_steps).unwrap());

    assert!(
        std::fs::read_dir(path.join("damaged"))
            .unwrap()
            .flatten()
            .any(|entry| { std::fs::read(entry.path()).is_ok_and(|bytes| bytes == damaged) })
    );
}

#[test]
fn a_newly_renamed_minute_is_checked_before_retiring_its_source() {
    // Goal: the new copy must still hold the readings when the seal retires their source.
    // Method: truncate the minute just after rename and check the open file before a retry.
    let scratch = Scratch::new("damaged-rename");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 61, 1);
    let source = open_part(&path, 0);
    let mut damage = |step| {
        if step == Step::MinuteRenamed {
            let (day, name) = files(&path)
                .into_iter()
                .find(|(_, n)| n.ends_with(".minute"))
                .unwrap();
            std::fs::write(path.join(day).join(name), [0; 64]).unwrap();
        }
        Ok(())
    };

    process.sealer.pass(&mac.reading(), &mut damage).unwrap();

    assert!(source.exists());
}

#[test]
fn a_double_failure_saves_both_originals_and_reports_the_last_whole_tick() {
    // Goal: neither damaged copy is expendable. The good prefix and next part stay readable.
    // Method: tear the last record and truncate its replacement. Check the diagnostics, both
    // isolated files and every readable identity on two starts.
    let seal = InterruptedSeal::new();
    let mut source = std::fs::read(&seal.source).unwrap();
    source.pop();
    std::fs::write(&seal.source, &source).unwrap();
    let minute = [7; 64];
    std::fs::write(&seal.minute, minute).unwrap();

    let mut process = Process::start(&seal.path, &seal.mac, run(2), &mut no_steps).unwrap();
    let notices = notices_of(&mut process);
    drop(process);

    assert!(notices.contains(&Notice::DamageExtentUnknown {
        run: run(1),
        part: 0,
        last_whole_tick: Some(58),
    }));
    let saved: Vec<_> = std::fs::read_dir(seal.path.join("damaged"))
        .unwrap()
        .map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
        .collect();
    assert!(saved.contains(&source));
    assert!(saved.contains(&minute.to_vec()));
    for start in [3, 4] {
        drop(Process::start(&seal.path, &seal.mac, run(start), &mut no_steps).unwrap());
        let points = read_seconds(&seal.path, &|_| false);
        assert_eq!(points.len(), 89);
        for tick in (0..59).chain(60..90) {
            assert_eq!(points[&(run(1), u32::from(tick >= 60), tick)], 1);
        }
    }
}

#[test]
fn a_new_day_retries_the_parent_sync_before_publication() {
    // Goal: an existing day directory does not bypass a failed parent sync.
    // Method: fail the first sync on two successive passes. Both must leave the source.
    let scratch = Scratch::new("new-day-sync");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 61, 1);
    let source = open_part(&path, 0);

    for _ in 0..2 {
        FAIL_SYNC.set(1);
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

        assert!(source.exists());
        assert!(files(&path).is_empty());
    }
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(!source.exists());
}

#[test]
fn invalidation_must_sync_before_a_late_minute_retires_its_source() {
    // Goal: an outdated hour cannot hide the late minute after a restart.
    // Method: fail the next sync after the minute directory sync, then inspect the rebuilt hour.
    let late = super::LateMinute::recorded();
    let mut fail = |step| {
        if step == Step::MinuteDirectorySynced {
            FAIL_SYNC.set(1);
        }
        Ok(())
    };

    let mut process = Process::start(&late.path, &late.mac, run(3), &mut fail).unwrap();
    let notices = notices_of(&mut process);
    drop(process);

    assert!(
        notices
            .iter()
            .any(|n| matches!(n, Notice::SealFailed { .. }))
    );
    assert!(open_part(&late.path, 3).exists());
    let (_, hour) = late.recovered(None);
    assert_eq!(hour, Some(0b1111));
}

#[test]
fn a_second_failed_repair_keeps_the_first_evidence_and_recovers_the_prefix() {
    // Goal: a previously isolated inode cannot block the next repair.
    // Method: tear both originals, damage the first rebuild at rename, and start again.
    let seal = InterruptedSeal::new();
    let mut source = std::fs::read(&seal.source).unwrap();
    source.pop();
    std::fs::write(&seal.source, source).unwrap();
    std::fs::write(&seal.minute, [7; 64]).unwrap();
    let mut damage_once = |step| {
        if step == Step::MinuteRenamed {
            let (day, file) = files(&seal.path).into_iter().next().unwrap();
            std::fs::write(seal.path.join(day).join(file), [8; 64]).unwrap();
            return Err(crate::lifecycle::Crash);
        }
        Ok(())
    };
    assert!(Process::start(&seal.path, &seal.mac, run(2), &mut damage_once).is_err());

    drop(Process::start(&seal.path, &seal.mac, run(3), &mut no_steps).unwrap());

    assert_eq!(read_seconds(&seal.path, &|_| false).len(), 89);
    let saved = std::fs::read_dir(seal.path.join("damaged")).unwrap();
    assert!(
        saved
            .flatten()
            .any(|entry| std::fs::read(entry.path()).unwrap() == [7; 64])
    );
}

#[test]
fn an_unrelated_filename_cannot_set_the_expiry_of_damaged_history() {
    // Goal: only a real link to the damaged inode may supply its original isolation time.
    // Method: put another file under a forged old name, then damage the sole source.
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let scratch = Scratch::new("bad-inode");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 5, 1);
    drop(process);
    let source = open_part(&path, 0);
    let inode = std::fs::metadata(&source).unwrap().ino();
    let folder = path.join("damaged");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&folder)
        .unwrap();
    let name = crate::names::Name::damaged(run(9), 0, inode, 0);
    std::fs::write(folder.join(name.as_str()), b"foreign").unwrap();
    let mut bytes = std::fs::read(&source).unwrap();
    bytes[0] ^= 1;
    std::fs::write(&source, &bytes).unwrap();

    let mut process = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(
        std::fs::read(folder.join(name.as_str())).unwrap(),
        b"foreign"
    );
    assert!(
        std::fs::read_dir(folder)
            .unwrap()
            .flatten()
            .any(|entry| { std::fs::read(entry.path()).unwrap() == bytes })
    );
}

#[test]
fn a_failed_isolation_sync_preserves_one_link_per_inode_on_retry() {
    // Goal: an interrupted isolation cannot multiply the evidence or renew its expiry.
    // Method: tear the source, then fail its file, isolation directory and root syncs in turn.
    for sync in 4..=6 {
        let mut seal = InterruptedSeal::new();
        let mut source = std::fs::read(&seal.source).unwrap();
        source.pop();
        std::fs::write(&seal.source, source).unwrap();
        FAIL_SYNC.set(sync);

        drop(Process::start(&seal.path, &seal.mac, run(2), &mut no_steps).unwrap());
        assert!(seal.source.exists());
        seal.mac.wait(5);
        seal.check_restarts();

        assert_eq!(
            std::fs::read_dir(seal.path.join("damaged"))
                .unwrap()
                .count(),
            1
        );
    }
}

#[test]
fn a_plain_sync_does_not_authorize_retiring_an_open_part() {
    // Goal: a filesystem with weaker flushes cannot confirm the replacement.
    // Method: downgrade the startup sync and the interrupted minute sync independently.
    for sync in [1, 4, 5] {
        let seal = InterruptedSeal::new();
        crate::directory::PLAIN_SYNC.set(sync);

        let attempt = Process::start(&seal.path, &seal.mac, run(2), &mut no_steps);
        assert_eq!(attempt.is_err(), sync == 1);
        drop(attempt);

        assert!(seal.source.exists());
        seal.check_restarts();
    }
}

#[test]
fn a_failed_startup_sync_is_retried_even_if_the_directories_already_exist() {
    // Goal: the recording cannot claim a durable part under an unsynced parent.
    // Method: fail each startup directory sync once, then recover the interrupted seal twice.
    for sync in 1..=3 {
        let seal = InterruptedSeal::new();
        FAIL_SYNC.set(sync);

        let attempt = Recording::open(&seal.path);

        assert!(matches!(attempt, Err(StartRefusal::Io(_))));
        seal.check_restarts();
    }
}

#[test]
fn every_file_and_directory_sync_of_a_recovered_minute_can_be_retried() {
    // Goal: a failed sync loses nothing on either the resume or the rebuild path.
    // Method: after three startup syncs, fail the file, day and open syncs of each of the
    // two minutes in turn. Verify a diagnostic and read the complete history twice.
    for damaged in [false, true] {
        for sync in 4..=if damaged { 12 } else { 9 } {
            let seal = InterruptedSeal::new();
            if damaged {
                std::fs::write(&seal.minute, [0; 64]).unwrap();
            }
            FAIL_SYNC.set(sync);

            let mut process = Process::start(&seal.path, &seal.mac, run(2), &mut no_steps).unwrap();
            let notices = notices_of(&mut process);
            drop(process);

            assert_eq!(FAIL_SYNC.get(), 0);
            let part = u32::from(sync >= if damaged { 10 } else { 7 });
            assert!(
                notices.contains(&Notice::SealFailed {
                    part,
                    error: std::io::ErrorKind::StorageFull,
                }),
                "sync {sync}, notices {notices:?}"
            );
            if part == 0 && sync < if damaged { 9 } else { 6 } {
                assert!(seal.source.exists());
            }
            seal.check_restarts();
        }
    }
}
