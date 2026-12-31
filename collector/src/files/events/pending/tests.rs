use super::*;
use crate::allocator_count::allocator_calls_in;
use recording_files::full_disk::{Disk, fill, free};
use recording_files::lifecycle::Recording;

#[test]
fn the_first_wait_for_a_cut_block_does_not_allocate() {
    // Keep capture alive with no block ready so the writer must ask the
    // recycler to check the cut. Count the writer's calls through wakeup.
    let recording = super::super::tests::trial("wait");
    let (_capture, blocks) = crate::tracker::stream::channel(1).unwrap();
    let mut pending = Pending::start(recording.trial_directory(), blocks).unwrap();

    let calls = allocator_calls_in(|| {
        let error = pending.next(1, 1, |_| unreachable!()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    });

    assert_eq!(calls, 0);
    assert_eq!(
        pending.finish().unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}

#[test]
fn spill_across_the_end_leaves_the_head_and_following_block_in_order() {
    // Start three bytes before wrap and interleave a memory handoff and
    // two spills. Count the calls on both sides without scheduling a thread.
    let recording = super::super::tests::trial("wrap");
    let (mut pending, mut recycler) =
        Pending::pair(temporary(recording.trial_directory()).unwrap());
    pending.offset = BYTES - 3;
    recycler.offset = BYTES - 3;

    let mut packed = buffer();
    let calls = allocator_calls_in(|| {
        for number in 1..=3_u8 {
            packed[..5].copy_from_slice(&[4, number, number, number, number]);
            recycler.push(u64::from(number), &mut packed, 1, 5).unwrap();
            recycler.through = u64::from(number);
        }
        assert_eq!(pending.store.lock().used, 10);
        for number in 1..=3_u8 {
            pending
                .next(u64::from(number), 1, |records| {
                    assert_eq!(records.lengths, &[4]);
                    assert_eq!(records.bytes, &[number; 4]);
                    Ok(())
                })
                .unwrap();
        }
    });

    assert_eq!(calls, 0);
    assert_eq!(pending.store.lock().used, 0);
    assert_eq!(pending.offset, 7);
    assert_eq!(recycler.offset, 7);
}

#[test]
fn a_block_that_finds_no_room_in_the_file_is_lost_without_overwriting_unread_bytes() {
    // Goal: a burst too large for what room is left costs its own pages and never the run.
    // Method: leave two bytes free before the oldest unread record, spill two records of two, and
    // inspect the oldest one directly, since the offset need not move to overwrite it.
    let recording = super::super::tests::trial("full");
    let (mut pending, mut recycler) =
        Pending::pair(temporary(recording.trial_directory()).unwrap());
    let mut packed = buffer();
    packed[..2].copy_from_slice(&[1, 42]);
    recycler.push(1, &mut packed, 1, 2).unwrap();
    recycler.through = 1;
    pending.store.file.write_all_at(&[1, 17], 2).unwrap();
    pending.store.lock().used = BYTES - 2;
    packed[..2].copy_from_slice(&[1, 42]);
    recycler.push(2, &mut packed, 1, 2).unwrap();
    recycler.through = 2;

    recycler.push(3, &mut packed, 1, 2).unwrap();

    let mut oldest = [0; 2];
    pending.store.file.read_exact_at(&mut oldest, 2).unwrap();
    assert_eq!(oldest, [1, 17]);
    assert_eq!(pending.store.lock().used, BYTES);
    pending.next(1, 1, |_| Ok(())).unwrap();
    pending
        .next(2, 1, |read| {
            assert_eq!(read.bytes, &[42]);
            Ok(())
        })
        .unwrap();
    assert!(!pending.next(3, 1, |_| unreachable!()).unwrap());
}

#[test]
fn what_waits_crowds_the_file_from_half_its_room() {
    // Goal: a burst stops waiting while the file still has room for as much again.
    // Method: spill one byte up to half the file, then one more.
    let recording = super::super::tests::trial("crowded");
    let (pending, mut recycler) = Pending::pair(temporary(recording.trial_directory()).unwrap());
    let mut packed = buffer();
    recycler.push(1, &mut packed, 1, 1).unwrap();
    recycler.through = 1;
    pending.store.lock().used = BYTES / 2 - 2;
    recycler.push(2, &mut packed, 1, 1).unwrap();
    recycler.through = 2;
    let before = pending.crowded();

    recycler.push(3, &mut packed, 1, 1).unwrap();

    assert!(!before);
    assert!(pending.crowded());
}

#[test]
fn a_block_a_full_disk_refuses_takes_no_room_from_the_next() {
    // Goal: the blocks after a lost one come back whole and in order.
    // Method: refuse a second block on a full disk, free the disk, spill a third block and take
    // all three.
    let disk = Disk::attached("event-buffer", 2).unwrap();
    let recording = Recording::open(&disk.mount().join("recording")).unwrap();
    let (mut pending, mut recycler) =
        Pending::pair(temporary(recording.event_directory()).unwrap());
    let filler = disk.mount().join("filler");
    let mut packed = buffer();
    let mut push = |number: u8, bytes: usize| {
        packed[0] = u8::try_from(bytes - 1).unwrap_or(u8::MAX);
        packed[1..bytes].fill(number);
        recycler
            .push(u64::from(number), &mut packed, 1, bytes)
            .unwrap();
        recycler.through = u64::from(number);
    };

    push(1, 5);
    fill(&filler).unwrap();
    push(2, 8192);
    free(&filler).unwrap();
    push(3, 5);

    assert_eq!(pending.store.lock().used, 5);
    let mut taken = Vec::new();
    let mut lent = Vec::new();
    for number in 1..=3 {
        lent.push(
            pending
                .next(number, 1, |records| {
                    taken.push(records.bytes.to_vec());
                    Ok(())
                })
                .unwrap(),
        );
    }
    assert_eq!(lent, [true, false, true]);
    assert_eq!(taken, [[1; 4], [3; 4]]);
}

#[test]
fn a_block_refused_for_another_reason_is_an_error_and_not_a_loss() {
    // Goal: a failure that is no full disk ends the run instead of passing for one.
    // Method: spill to a file nobody may write.
    let (_pending, mut recycler) = Pending::pair(File::open("/dev/null").unwrap());
    let mut packed = buffer();
    recycler.push(1, &mut packed, 1, 5).unwrap();
    recycler.through = 1;

    let refused = recycler.push(2, &mut packed, 1, 5).unwrap_err();

    assert!(!disk_full(&refused));
}

#[test]
fn a_block_of_another_length_than_the_tick_counts_is_refused() {
    // Goal: a block never stands for more or fewer events than the tick says it holds.
    // Method: ask for two events of a block of one.
    let (mut pending, mut recycler) = Pending::pair(File::open("/dev/null").unwrap());
    recycler.push(1, &mut buffer(), 1, 5).unwrap();

    let refused = pending.next(1, 2, |_| unreachable!()).unwrap_err();

    assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
}
