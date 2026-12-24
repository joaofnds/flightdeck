use super::*;
use crate::tracker::stream::{self, BLOCK_EVENTS, Blocks};

#[test]
fn full_blocks_leave_the_tracker_before_the_sample_and_keep_the_overflow() {
    // Delay the reader for a whole burst. Only the ordinary sample should lose its tail.
    let (mut tracker, mut blocks) = following(6);
    let mut next = 1;
    let before = tracker.counts();

    let calls = crate::allocator_count::allocator_calls_in(|| {
        execs(&mut tracker, 21_282);
        assert_eq!(tracker.stream_position(), Some(21_282));
        read(&mut blocks, &mut next);
        assert_eq!(next, 1 + 5 * BLOCK_EVENTS);
        let interval = tracker.end_interval().unwrap().unwrap();
        assert_eq!(interval.before, 0);
        assert_eq!(interval.through, 21_282);
        assert_eq!(interval.dropped_execs, 0);
        assert_eq!(tracker.drain_observations().count(), EVENTS_PER_TICK_MAX);
        read(&mut blocks, &mut next);
    });

    assert_eq!(calls, 0);
    assert_eq!(next, 21_283);
    assert_eq!(tracker.counts().since(&before).dropped_execs, 546);
}

fn following(count: usize) -> (Tracker, Blocks) {
    let mut tracker = tracker_with_event_capacity(EVENTS_PER_TICK_MAX);
    let (capture, blocks) = stream::channel(count).unwrap();
    tracker.attach(capture);
    (tracker, blocks)
}

#[test]
fn each_reader_keeps_the_names_it_still_needs() {
    // One block holds the first name. Only the sample gets the second.
    let (mut tracker, mut blocks) = following(1);
    named_exec(&mut tracker, 1);
    tracker.end_interval().unwrap();
    tracker.drain_observations().for_each(drop);
    named_exec(&mut tracker, 2);

    blocks
        .try_read(|_, _| {
            assert!(tracker.unread_programs().any(|number| number == 1));
            assert!(tracker.unread_programs().any(|number| number == 2));
        })
        .unwrap()
        .unwrap();
    assert!(tracker.unread_programs().eq([2]));
    assert_eq!(tracker.end_interval().unwrap().unwrap().dropped_execs, 1);
    tracker.drain_observations().for_each(drop);
    assert!(tracker.unread_programs().next().is_none());
}

fn named_exec(tracker: &mut Tracker, number: u32) {
    let first = tracker.events.len();
    let mut observation = EventObservation::from(Event::Exec { pid: 73 });
    let identity = ProcessIdentity::Measured {
        creation: ProcessCreation {
            unique_id: 45,
            pid_version: 1,
        },
        program: crate::identity::ProgramReference::entry(number),
    };
    observation.identity.creation = EventCreation::Program(identity, None);
    record_event(&mut tracker.events, &mut tracker.counts, observation);
    tracker.batch_complete(first).unwrap();
}

fn execs(tracker: &mut Tracker, count: usize) {
    let mut meter = Meter::default();
    for start in (0..count).step_by(EVENTS_PER_WAIT_MAX) {
        let size = (count - start).min(EVENTS_PER_WAIT_MAX);
        tracker
            .follow_until_wake(&mut meter, None, |tracker| {
                for (index, event) in tracker.eventlist[..size].iter_mut().enumerate() {
                    *event = process_event(1 + start + index, NOTE_EXEC);
                }
                Ok(size)
            })
            .unwrap();
    }
}

fn read(blocks: &mut Blocks, next: &mut usize) {
    for _ in 0..6 {
        let received = blocks
            .try_read(|first, records| {
                assert_eq!(first, crate::u64_from_usize(*next));
                records
                    .visit(|observation| {
                        assert_eq!(
                            observation.event,
                            Event::Exec {
                                pid: i32::try_from(*next).unwrap()
                            }
                        );
                        *next += 1;
                    })
                    .unwrap();
            })
            .unwrap();
        if received.is_none() {
            return;
        }
    }
}

#[test]
fn a_reader_holding_the_only_block_causes_a_numbered_gap_then_capture_resumes() {
    // Hold a full block across a cut while the tracker sees three more events.
    let (mut tracker, mut blocks) = following(1);
    execs(&mut tracker, BLOCK_EVENTS);
    let initial = tracker.end_interval().unwrap().unwrap();
    assert_eq!(initial.through, crate::u64_from_usize(BLOCK_EVENTS));

    let lost = std::thread::scope(|scope| {
        let (entered, busy) = std::sync::mpsc::sync_channel(1);
        let (release, wait) = std::sync::mpsc::sync_channel(1);
        let reader = scope.spawn(|| {
            blocks
                .try_read(move |first, records| {
                    entered.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                    assert_eq!(first, 1);
                    assert_eq!(records.lengths.len(), BLOCK_EVENTS);
                })
                .unwrap()
                .unwrap();
        });
        busy.recv_timeout(Duration::from_secs(5)).unwrap();
        execs(&mut tracker, 3);
        let lost = tracker.end_interval().unwrap().unwrap();
        release.send(()).unwrap();
        reader.join().unwrap();
        lost
    });

    assert_eq!(lost.before, initial.through);
    assert_eq!(lost.through, lost.before + 3);
    assert_eq!(lost.dropped_execs, 3);
    execs(&mut tracker, 1);
    let resumed = tracker.end_interval().unwrap().unwrap();
    assert_eq!(resumed.before, lost.through);
    assert_eq!(resumed.dropped_execs, 0);
    assert_eq!(
        blocks.try_read(|first, _| first).unwrap(),
        Some(lost.through + 1)
    );
}

#[test]
fn quiet_samples_need_no_block_and_keep_the_next_number() {
    // Leave the first sample unread across the quiet interval.
    let (mut tracker, mut blocks) = following(2);
    execs(&mut tracker, 1);
    tracker.end_interval().unwrap().unwrap();
    tracker.drain_observations().for_each(drop);

    let quiet = tracker.end_interval().unwrap().unwrap();
    execs(&mut tracker, 2);
    let next = tracker.end_interval().unwrap().unwrap();

    assert_eq!(
        quiet,
        stream::Interval {
            before: 1,
            through: 1,
            ..Default::default()
        }
    );
    assert_eq!(
        next,
        stream::Interval {
            before: 1,
            through: 3,
            ..Default::default()
        }
    );
    assert_eq!(blocks.try_read(|first, _| first).unwrap(), Some(1));
    assert_eq!(blocks.try_read(|first, _| first).unwrap(), Some(2));
}

#[test]
fn a_start_and_exit_survive_a_sample_with_no_room() {
    // A registration for a child already gone delivers both events before the first wait.
    let (mut tracker, mut blocks) = following(1);
    tracker.set_event_room(0);
    let mut child = ExitChild(processes::child_that_has_exited());
    let pid = child.0.id().cast_signed();

    tracker.observe(&[pid], &mut Meter::default()).unwrap();
    child.0.wait().unwrap();
    assert!(!tracker.drained());
    let interval = tracker.end_interval().unwrap().unwrap();

    assert_eq!(interval.through, 2);
    assert!(tracker.drained());
    let mut events = Vec::new();
    blocks
        .try_read(|_, records| {
            records.visit(|item| {
                assert_eq!(item.identity.pid, pid);
                events.push(EventKind::of(&item.event));
            })
        })
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        events.as_slice(),
        [EventKind::Start, EventKind::Exit]
    ));
}

#[test]
fn loss_of_the_reader_fails_the_sample_with_an_unpublished_tail() {
    // Disconnect after admission and before publishing the last partial block.
    let (mut tracker, blocks) = following(1);
    execs(&mut tracker, 1);

    drop(blocks);

    assert_eq!(
        tracker.end_interval().unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[test]
fn a_signal_cannot_abandon_observations_held_only_in_the_stream() {
    // A reduced sample allowance cannot end the wait early on shutdown.
    let (mut tracker, _blocks) = following(1);
    tracker.set_event_room(0);
    execs(&mut tracker, 1);
    let mut interrupt = true;

    let result = tracker.follow_until_wake_through_signals(|_| {
        if std::mem::take(&mut interrupt) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(0)
    });

    assert_eq!(result.unwrap(), 0);
}

#[test]
fn losing_a_reader_with_a_full_block_fails_the_sample_too() {
    // The full block has left the producer, but its consumer never read it.
    let (mut tracker, blocks) = following(1);
    execs(&mut tracker, BLOCK_EVENTS);

    drop(blocks);

    assert_eq!(
        tracker.end_interval().unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[test]
fn one_block_can_carry_three_hundred_thousand_events_between_samples() {
    // Recycle one block after each full group of waits. Check every position and PID.
    let (mut tracker, mut blocks) = following(1);
    let mut received = 0;
    let total = 300_000;

    let calls = crate::allocator_count::allocator_calls_in(|| {
        for start in (0..total).step_by(BLOCK_EVENTS) {
            let count = (total - start).min(BLOCK_EVENTS);
            execs(&mut tracker, count);
            if start + count == total {
                let interval = tracker.end_interval().unwrap().unwrap();
                assert_eq!(interval.through, crate::u64_from_usize(total));
                assert_eq!(interval.dropped_execs, 0);
            }
            blocks
                .try_read(|first, records| {
                    assert_eq!(first, crate::u64_from_usize(received) + 1);
                    records
                        .visit(|item| {
                            let pid = i32::try_from(received - start + 1).unwrap();
                            assert_eq!(item.event, Event::Exec { pid });
                            received += 1;
                        })
                        .unwrap();
                })
                .unwrap()
                .unwrap();
        }
    });

    assert_eq!(calls, 0);
    assert_eq!(received, total);
}
