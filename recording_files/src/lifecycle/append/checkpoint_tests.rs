use std::cell::Cell;
use std::io;

use super::{Checkpoint, CheckpointSync};
use crate::directory::tests::Scratch;
use crate::directory::{Synced, file_sync};
use crate::lifecycle::harness::{Mac, Process, read_seconds, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::second::Second;

#[test]
fn a_failed_file_or_directory_sync_preserves_both_parts_across_restarts() {
    // Goal: a checkpoint never claims a partially flushed batch or loses a part on failure.
    // Method: interrupt either file or their directory sync, restart twice, and read each tick.
    for failed in 0..3 {
        let scratch = Scratch::new("checkpoint-failure");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(1_796_119_259);
        let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
        let mut batch = two_parts(&mut process, &mut mac);

        let mut index = 0;
        let mut completed_before_failure = 0;
        let files = Cell::new(0);
        let result = batch.sync_with(
            |file| {
                if index == failed {
                    completed_before_failure = files.get();
                    return Err(io::ErrorKind::StorageFull.into());
                }
                index += 1;
                file_sync(file)
            },
            |target| {
                assert_eq!(target, CheckpointSync::File);
                files.set(files.get() + 1);
                Ok(())
            },
        );

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
        assert_eq!(completed_before_failure, failed);
        assert_eq!(files.get(), failed);
        assert_eq!(batch.file_count(), 2);
        drop(batch);
        drop(process);
        for run in [2, 3] {
            let _restarted = Process::start(&path, &mac, [run; 16], &mut no_steps).unwrap();
            let recovered = read_seconds(&path, &|_| false);
            assert_eq!(recovered.len(), 3);
            assert_eq!(recovered[&([1; 16], 0, 1)], 1);
            assert_eq!(recovered[&([1; 16], 1, 2)], 1);
            assert_eq!(recovered[&([1; 16], 1, 3)], 1);
        }
    }
}

#[test]
fn a_single_plain_flush_marks_the_entire_batch_as_plain() {
    // Goal: even a successful directory sync cannot upgrade a weaker file sync.
    // Method: allow only a plain sync of the first of two parts and inspect the batch result.
    let scratch = Scratch::new("checkpoint-plain");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(1_796_119_259);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut batch = two_parts(&mut process, &mut mac);
    let mut first = true;

    let mut completed = Vec::new();
    let result = batch.sync_with(
        |file| {
            if std::mem::take(&mut first) {
                file.sync_all()?;
                return Ok(Synced::Plain);
            }
            file_sync(file)
        },
        |target| {
            completed.push(target);
            Ok(())
        },
    );

    assert_eq!(result.unwrap(), Synced::Plain);
    assert_eq!(
        completed,
        [
            CheckpointSync::File,
            CheckpointSync::File,
            CheckpointSync::Directory
        ]
    );
    assert_eq!(batch.file_count(), 0);
}

fn two_parts(process: &mut Process, mac: &mut Mac) -> Checkpoint {
    let mut batch = Checkpoint::new(&process.appender).unwrap();
    let mut second = Second::new();
    for tick in 1..=3 {
        second_at(&mut second, mac, tick, 1);
        assert_eq!(process.append(&second), Outcome::Written);
        batch.include(&process.appender).unwrap();
        mac.wait(1);
    }
    assert_eq!(batch.file_count(), 2);
    batch
}
