use super::*;
use crate::allocator_count::allocator_calls_in;

#[test]
fn the_first_wait_for_a_cut_block_does_not_allocate() {
    // Keep capture alive with no block ready so the writer must ask the
    // recycler to check the cut. Count the writer's calls through wakeup.
    let recording = super::super::tests::trial("wait");
    let (_capture, blocks) = crate::tracker::stream::channel(1).unwrap();
    let mut pending = Pending::start(recording.trial_directory(), blocks).unwrap();

    let calls = allocator_calls_in(|| {
        let error = pending.next(1, |_| unreachable!()).unwrap_err();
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
                .next(u64::from(number), |records| {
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
fn a_full_spill_file_refuses_the_next_block_without_overwriting_unread_bytes() {
    // Leave two bytes free before the oldest unread record. Inspect that
    // record directly after the refusal, even if the offset did not move.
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

    let refused = recycler.push(3, &mut packed, 1, 2).unwrap_err();

    assert!(refused.to_string().contains("buffer is full"));
    let mut oldest = [0; 2];
    pending.store.file.read_exact_at(&mut oldest, 2).unwrap();
    assert_eq!(oldest, [1, 17]);
    assert_eq!(pending.store.lock().used, BYTES);
    assert_eq!(pending.store.lock().entries.len(), 2);
    pending.next(1, |_| Ok(())).unwrap();
    pending
        .next(2, |read| {
            assert_eq!(read.bytes, &[42]);
            Ok(())
        })
        .unwrap();
}
