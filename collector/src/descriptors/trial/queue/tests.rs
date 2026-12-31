mod scale;
mod sleep;
mod spread;

use super::*;
use crate::descriptors::Trial;
use crate::descriptors::{Choices, Coverage, Detail, Interval, Span, rows};
use crate::test_process::OwnedChild;
use recording_files::lifecycle::sensitive::descriptors::Store;
use recording_files::read::Place;
use recording_files::retention::RetentionPeriod;
use recording_files::second::ProcessIdentity;
use std::os::unix::fs::DirBuilderExt;
use std::process::Stdio;
use std::sync::atomic::AtomicU64;

fn at(second: u64) -> ClockReading {
    ClockReading {
        boot: 1,
        continuous_ns: second * SECOND_NS,
        wall_ns: second * SECOND_NS,
    }
}

fn tick(second: u64, bytes: std::ops::Range<usize>) -> Snapshot {
    let time = at(second);
    Snapshot {
        place: Place {
            boot: time.boot,
            run: [3; 16],
            part: 0,
            tick: second,
            wall_ns: time.wall_ns,
        },
        identity: ProcessIdentity {
            pid: 321,
            unique_id: 46,
            pid_version: 2,
            start_awake_ns: 1,
        },
        sampled_ns: time.continuous_ns,
        interval: Interval {
            first_ns: time.continuous_ns,
            last_ns: time.continuous_ns + 5,
        },
        result: Ok(Coverage {
            listed: 1,
            ..Coverage::default()
        }),
        calls: None,
        files: Span {
            bytes,
            count: 1,
            gap: None,
        },
        network: Span {
            bytes: 0..0,
            count: 0,
            gap: None,
        },
    }
}

fn file_writer(root: &std::path::Path, control: Arc<Control>, clock: Arc<AtomicU64>) -> Writer {
    writer(root, Source::Files, control, Arc::default(), move || {
        Some(clock.load(Ordering::Acquire))
    })
}

fn writer(
    root: &std::path::Path,
    source: Source,
    control: Arc<Control>,
    saves: Arc<Saves>,
    clock: impl Fn() -> Option<u64> + Send + Sync + 'static,
) -> Writer {
    let mut store = Store::start_minutes(root, source, 1, &at(1)).unwrap();
    let period = RetentionPeriod::from_seconds(60).unwrap();
    store.maintain(&at(1), period).unwrap();
    let enrollment = store.enroll_minutes().unwrap();
    Writer::start(
        Destination {
            store,
            enrollment,
            next: 0,
        },
        control,
        saves,
        SECOND_NS,
        clock,
    )
    .unwrap()
}

#[test]
fn only_writers_in_the_same_trial_share_a_turn() {
    // Enroll both choices twice. A per-writer lock permits overlapping
    // saves and a global lock would let one trial stall another.
    let mut child = OwnedChild::spawn(std::process::Command::new("/bin/cat").stdin(Stdio::piped()));
    let [first, second] = ["first-trial", "second-trial"].map(|name| {
        let root = scratch::directory().join(name);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let files = Store::start_minutes(&root, Source::Files, 1, &at(1)).unwrap();
        let network = Store::start_minutes(&root, Source::Network, 2, &at(1)).unwrap();
        let trial = Trial::new([files, network], &mut [&mut child.child]).unwrap();
        let [files, network] = &trial.stores;
        assert!(Arc::ptr_eq(&files.queue.saves, &network.queue.saves));
        Arc::clone(&files.queue.saves)
    });

    assert!(!Arc::ptr_eq(&first, &second));
    drop(child.child.stdin.take());
    assert!(child.wait(WAIT).success());
}

#[test]
fn losing_the_only_offer_is_an_overflow_even_with_no_rows_to_save() {
    // Keep the first slot busy through the only offer in this batch.
    let clock = Arc::new(AtomicU64::new(at(5).continuous_ns));
    let (_, mut files, _) = waiting_writer("first-offer", clock);
    let queue = Arc::clone(&files.queue);
    let busy = queue.slots[0].lock().unwrap();
    files.offer(&mut [tick(2, 0..0)], &mut Vec::new(), 0);
    drop(busy);

    #[cfg(feature = "process-history")]
    assert!(files.pending());
    files.start_save(&at(5)).unwrap();
    assert_eq!(files.finish_save(), Err(SaveError::Gap(Gap::Full)));
    #[cfg(feature = "process-history")]
    assert!(!files.pending());
}

/// The seconds that name the minutes an archive of files holds.
fn saved_seconds(root: &std::path::Path) -> Vec<u64> {
    let entries = std::fs::read_dir(root.join("trial-paths")).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut seconds: Vec<_> = names
        .filter_map(|name| name.parse::<u64>().ok())
        .map(|time| time / SECOND_NS)
        .collect();
    seconds.sort_unstable();
    seconds
}

#[test]
fn a_tick_offered_after_a_cut_waits_for_the_save_after_it() {
    // Goal: a save that starts late still ends at its cut, so a minute keeps one file. Method:
    // offer a tick after the cut and before the start, and list the archive after each save.
    let clock = Arc::new(AtomicU64::new(at(6).continuous_ns));
    let (root, mut files, _) = waiting_writer("cut-before-start", clock);
    let offer = |files: &mut Writer, second| {
        let mut bytes = shared_file();
        files.offer(&mut [tick(second, 0..bytes.len())], &mut bytes, 0);
    };
    offer(&mut files, 2);
    files.cut_save().unwrap();
    offer(&mut files, 3);

    files.start_save(&at(6)).unwrap();
    files.finish_save().unwrap();
    let first = saved_seconds(&root);
    files.start_save(&at(6)).unwrap();
    files.finish_save().unwrap();

    assert_eq!(first, [2]);
    assert_eq!(saved_seconds(&root), [2, 3]);
}

#[test]
fn a_loss_before_a_cut_is_told_by_the_save_it_ends() {
    // Goal: a save tells of the ticks lost before its cut and of none lost after. Method: lose the
    // only offer before a cut, take one after it, and save twice.
    let clock = Arc::new(AtomicU64::new(at(6).continuous_ns));
    let (_, mut files, _) = waiting_writer("loss-before-cut", clock);
    let queue = Arc::clone(&files.queue);
    let busy = queue.slots[0].lock().unwrap();
    files.offer(&mut [tick(2, 0..0)], &mut Vec::new(), 0);
    drop(busy);
    files.cut_save().unwrap();
    #[cfg(feature = "process-history")]
    assert!(files.pending());
    let mut bytes = shared_file();
    files.offer(&mut [tick(3, 0..bytes.len())], &mut bytes, 0);

    let saves = [(); 2].map(|()| {
        files.start_save(&at(6)).unwrap();
        files.finish_save()
    });

    assert_eq!(saves, [Err(SaveError::Gap(Gap::Full)), Ok(())]);
}

#[test]
fn a_second_cut_is_refused_until_the_first_is_saved() {
    // Goal: no cut can move while its save is owed. Method: cut twice, then once more behind the
    // save.
    let clock = Arc::new(AtomicU64::new(at(6).continuous_ns));
    let (_, mut files, _) = waiting_writer("second-cut", clock);
    let mut bytes = shared_file();
    files.offer(&mut [tick(2, 0..bytes.len())], &mut bytes, 0);
    files.cut_save().unwrap();

    assert_eq!(files.cut_save(), Err(SaveError::Storage(Error::Busy)));
    files.start_save(&at(6)).unwrap();
    assert_eq!(files.cut_save(), Err(SaveError::Storage(Error::Busy)));
    files.finish_save().unwrap();
    assert_eq!(files.cut_save(), Ok(()));
}

#[test]
fn a_reply_timeout_preserves_the_pending_save_its_gap_and_the_next_byte_budget() {
    // Overflow the paused writer, then stall it behind a network save.
    // The later list fits only after the requested prefix is published.
    let clock = Arc::new(AtomicU64::new(at(12).continuous_ns));
    let (root, mut files, waiting) = waiting_writer("retry", clock);
    let (mut network, resume) = saving_network(&root, &files);
    let release = files.pause();
    offer_large(&mut files, 2);
    for second in 3..=10 {
        let mut empty = tick(second, 0..0);
        empty.files.count = 0;
        empty.result.as_mut().unwrap().listed = 0;
        files.offer(&mut [empty], &mut Vec::new(), 0);
    }
    assert!(files.overflow);
    files.start_save(&at(12)).unwrap();
    drop(release);
    waiting.recv_timeout(WAIT).unwrap();
    offer_large(&mut files, 11);

    assert_eq!(
        files.finish_save_within(Duration::ZERO),
        Err(SaveError::Storage(Error::Busy))
    );
    assert_eq!(files.queue.released.load(Ordering::Acquire), 0);
    resume.send(()).unwrap();
    network.finish_save().unwrap();
    assert_eq!(files.finish_save(), Err(SaveError::Gap(Gap::Full)));
    assert_eq!(files.queue.released.load(Ordering::Acquire), 8);
    files.start_save(&at(12)).unwrap();
    files.finish_save().unwrap();
    drop(files);
    check_large_list(&root, 11);
}

fn saving_network(root: &std::path::Path, files: &Writer) -> (Writer, SyncSender<()>) {
    let (ready, saving) = sync_channel(1);
    let (resume, paused) = sync_channel::<()>(1);
    let paused = Mutex::new(paused);
    let calls = Arc::new(AtomicUsize::new(2));
    let clock = Arc::clone(&calls);
    let mut network = writer(
        root,
        Source::Network,
        Arc::clone(&files.queue.control),
        Arc::clone(&files.queue.saves),
        move || {
            // After resuming, drain reads the clock once. Hold the next
            // read inside flush so an early release of the turn is visible.
            if clock.fetch_add(1, Ordering::Relaxed) == 1 {
                ready.send(()).unwrap();
                paused.lock().unwrap().recv_timeout(WAIT).unwrap();
            }
            Some(at(8).continuous_ns)
        },
    );
    let release = network.pause();
    calls.store(0, Ordering::Relaxed);
    network.offer(&mut [tick(2, 0..0)], &mut Vec::new(), 0);
    network.start_save(&at(8)).unwrap();
    drop(release);
    saving.recv_timeout(WAIT).unwrap();
    (network, resume)
}

#[test]
fn a_writer_rechecks_withdrawal_and_expiry_after_waiting_for_the_other_save() {
    // Change the grant only after the tick has drained and the writer is
    // waiting. Even an already accepted list must be withheld.
    for (name, expected) in [("withdraw", Gap::Off), ("expire", Gap::Expired)] {
        let clock = Arc::new(AtomicU64::new(at(6).continuous_ns));
        let (root, mut files, waiting) = waiting_writer(name, Arc::clone(&clock));
        let saves = Arc::clone(&files.queue.saves);
        let network = saves.begin(|| unreachable!()).unwrap();
        offer_large(&mut files, 2);
        files.start_save(&at(6)).unwrap();
        waiting.recv_timeout(WAIT).unwrap();
        if expected == Gap::Off {
            files.queue.control.revoke(Source::Files);
        } else {
            clock.store(at(601).continuous_ns, Ordering::Release);
        }
        assert_eq!(files.finish_save(), Err(SaveError::Gap(expected)));
        assert_eq!(
            std::fs::read_dir(root.join("trial-paths")).unwrap().count(),
            1
        );
        files.revoke().unwrap();
        drop(network);
        assert_eq!(
            std::fs::read_dir(root.join("trial-paths")).unwrap().count(),
            0
        );
    }
}

fn waiting_writer(name: &str, clock: Arc<AtomicU64>) -> (std::path::PathBuf, Writer, Receiver<()>) {
    let root = scratch::directory().join(name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: true,
    }));
    let (ready, waiting) = sync_channel(1);
    let saves = Arc::new(Saves {
        waiting: Some(ready),
        ..Saves::default()
    });
    let files = writer(&root, Source::Files, control, saves, move || {
        Some(clock.load(Ordering::Acquire))
    });
    (root, files, waiting)
}

#[test]
fn a_delayed_flush_rechecks_the_current_grant_and_both_deadlines() {
    // All four observations share one list. Delay the same flush across
    // retention, trial expiry or withdrawal. At 62 only the first tick of
    // the shared slot expires. At 63 both ticks in it expire.
    for (second, revoked, expected) in [
        (6, false, Ok(())),
        (62, false, Ok(())),
        (63, false, Ok(())),
        (65, false, Err(SaveError::Storage(Error::Expired))),
        (601, false, Err(SaveError::Gap(Gap::Expired))),
        (6, true, Err(SaveError::Gap(Gap::Off))),
    ] {
        let root = scratch::directory().join(format!("delay-{second}-{revoked}"));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let clock = Arc::new(AtomicU64::new(at(6).continuous_ns));
        let control = Arc::new(Control::new(Choices {
            files: true,
            network: false,
        }));
        let mut writer = file_writer(&root, Arc::clone(&control), Arc::clone(&clock));
        let mut bytes = Vec::with_capacity(512);
        let file = Detail::File {
            path: b"/fixture/test",
            device: 42,
            inode: 85,
        };
        let release = writer.pause();
        for index in 2..=5 {
            let start = bytes.len();
            assert!(rows::append(&mut bytes, 512, 9, file));
            writer.offer(&mut [tick(index, start..bytes.len())], &mut bytes, start);
        }
        writer.start_save(&at(6)).unwrap();

        if revoked {
            control.revoke(Source::Files);
        }
        clock.store(at(second).continuous_ns, Ordering::Release);
        writer.expire_queued(writer.floor());
        if matches!(second, 62 | 63) {
            let mut checked = 0;
            for slot in &writer.queue.slots {
                let slot = slot.try_lock().unwrap();
                for row in &slot.snapshots {
                    let bytes = &slot.bytes[row.bytes.clone()];
                    assert!(!bytes.is_empty());
                    assert_eq!(
                        bytes.iter().all(|byte| *byte == 0),
                        row.interval.first_ns < writer.floor()
                    );
                    checked += 1;
                }
            }
            assert_eq!(checked, 4);
        }
        drop(release);

        assert_eq!(writer.finish_save(), expected);
        drop(writer);
        let count = std::fs::read_dir(root.join("trial-paths")).unwrap().count();
        assert_eq!(count, if expected.is_ok() { 2 } else { 1 });
        if expected.is_ok() {
            check_held(&root, second, file);
        }
    }
}

fn check_held(root: &std::path::Path, second: u64, file: Detail<'_>) {
    let mut store = Store::open_minutes(
        root,
        Source::Files,
        1,
        &at(second),
        RetentionPeriod::from_seconds(60).unwrap(),
    )
    .unwrap();
    for index in 2..=5 {
        let row = tick(index, 0..0);
        if index + 60 <= second {
            let expired = store.lookup_interval(
                &at(second),
                row.place,
                row.identity,
                row.sampled_ns,
                |_, _| unreachable!(),
            );
            assert!(matches!(expired, Err(Error::Expired | Error::Missing)));
            continue;
        }
        let found = store
            .lookup_interval(
                &at(second),
                row.place,
                row.identity,
                row.sampled_ns,
                |number, detail| {
                    assert_eq!(number, 9);
                    assert!(detail == file);
                },
            )
            .unwrap();
        assert_eq!(found.count, 1);
    }
}

#[test]
fn a_lost_save_receiver_does_not_cancel_queued_deletion() {
    // The caller gave up on the save. The worker must still honor the
    // withdrawal queued behind it, including removal of the access marker.
    let root = scratch::directory().join("late-revoke");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let clock = Arc::new(AtomicU64::new(at(6).continuous_ns));
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: false,
    }));
    let mut writer = file_writer(&root, Arc::clone(&control), clock);
    let release = writer.pause();
    writer.start_save(&at(6)).unwrap();
    writer.replies = sync_channel(1).1;
    control.revoke(Source::Files);
    let (done, result) = sync_channel(1);
    assert!(writer.commands.try_send(Command::Revoke(done)).is_ok());

    drop(release);

    assert_eq!(result.recv_timeout(WAIT), Ok(Ok(())));
    assert_eq!(
        std::fs::read_dir(root.join("trial-paths")).unwrap().count(),
        0
    );
}

#[test]
fn a_saved_prefix_releases_only_lists_that_no_pending_tick_needs() {
    // The second tick introduces a list shared by the third. Release both
    // earlier ticks, append a changed list and then publish the rest.
    let mut pending = Pending::new();
    let mut slot = Buffer::new();
    let source = Source::Files;
    for (second, name) in [(1, b"old"), (2, b"new"), (3, b"new"), (4, b"end")] {
        assert!(slot.try_copy(source, &[tick(second, 0..name.len())], name));
        pending.append(&slot, || None);
        slot.clear();
        if second == 3 {
            assert_eq!(pending.data.bytes, b"oldnew");
            pending.discard(2);
            assert_eq!(pending.data.bytes, b"new");
        }
    }

    assert_eq!(pending.data.snapshots.len(), 2);
    for (index, expected) in [b"new", b"end"].into_iter().enumerate() {
        let row = &pending.data.snapshots[index];
        assert_eq!(&pending.data.bytes[row.bytes.clone()], expected);
    }
    pending.discard(2);
    assert!(pending.data.snapshots.is_empty());
    assert!(pending.data.bytes.is_empty());
    assert_eq!(pending.consumed, 4);
}

#[test]
fn the_next_batch_can_use_the_whole_byte_budget_during_a_save() {
    // Hold the writer across the save request. Either batch fits on its own,
    // but charging the second against the first would drop it.
    let root = scratch::directory().join("two-large-saves");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: false,
    }));
    let clock = Arc::new(AtomicU64::new(at(6).continuous_ns));
    let mut writer = file_writer(&root, control, clock);
    offer_large(&mut writer, 2);
    let release = writer.pause();
    // Tick 3 has room to share its slot with tick 4, but doing so would
    // charge both large lists to the first batch.
    let mut bytes = shared_file();
    writer.offer(&mut [tick(3, 0..bytes.len())], &mut bytes, 0);
    writer.start_save(&at(6)).unwrap();
    offer_large(&mut writer, 4);

    drop(release);
    writer.finish_save().unwrap();
    writer.start_save(&at(6)).unwrap();
    writer.finish_save().unwrap();

    drop(writer);
    let mut store = Store::open_minutes(
        &root,
        Source::Files,
        1,
        &at(6),
        RetentionPeriod::from_seconds(60).unwrap(),
    )
    .unwrap();
    for second in [2, 4] {
        let row = tick(second, 0..0);
        let reading = store
            .lookup_interval(
                &at(6),
                row.place,
                row.identity,
                row.sampled_ns,
                |_, detail| {
                    assert!(matches!(detail, Detail::File { inode, .. } if inode == second));
                },
            )
            .unwrap();
        assert_eq!(reading.count, 2100);
    }
}

#[test]
fn discarding_a_prefix_keeps_the_last_version_for_every_child() {
    // All children change their lists before a partial save. A repeat of the
    // newer tick must share those lists even when the index is at capacity.
    let mut pending = Pending::new();
    let mut slot = Buffer::new();
    for second in 1..=4 {
        let version = u8::try_from(second.min(3_u64)).unwrap();
        let rows = full_tick(second, 1);
        assert!(slot.try_copy(Source::Files, &rows, &[version]));
        pending.append(&slot, || None);
        slot.clear();
        if second == 3 {
            pending.discard(PROCESSES);
        }
    }

    assert_eq!(pending.data.bytes.len(), 2 * PROCESSES);
}

#[test]
fn expired_lists_give_back_their_space_before_the_next_scan() {
    // Move the grant deadline past a list while the scanner is idle.
    // The following tick needs the entire buffer, including the wiped prefix.
    let root = scratch::directory().join("idle-expiry");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let choices = Choices {
        files: true,
        network: false,
    };
    let clock = Arc::new(AtomicU64::new(at(62).continuous_ns));
    let mut writer = file_writer(&root, Arc::new(Control::new(choices)), clock);
    let mut history = History {
        control: Arc::new(Control::new(choices)),
        separate: choices,
        selection: crate::descriptors::selection::Selection::new(1),
        timebase: crate::clock::Timebase::read().unwrap(),
        began: Some(SECOND_NS),
        targets: Vec::new(),
        scanner: crate::descriptors::native::Scanner::new(),
        snapshots: vec![tick(2, 0..3)],
        files: b"old".to_vec(),
        network: Vec::new(),
    };

    writer.maintain(&mut history);
    assert!(history.files.is_empty());
}

fn large_list(second: u64) -> (Snapshot, Vec<u8>) {
    let mut bytes = Vec::with_capacity(BYTES);
    let file = Detail::File {
        path: &[b'x'; 1024],
        device: 42,
        inode: second,
    };
    for fd in 0..2100 {
        assert!(rows::append(&mut bytes, BYTES, fd, file));
    }
    let mut row = tick(second, 0..bytes.len());
    row.files.count = 2100;
    row.result.as_mut().unwrap().listed = 2100;
    (row, bytes)
}

fn offer_large(writer: &mut Writer, second: u64) {
    let (row, mut bytes) = large_list(second);
    writer.offer(&mut [row], &mut bytes, 0);
}

#[test]
fn an_expired_unsaved_batch_cannot_crowd_out_a_fresh_list() {
    // Let a large list expire while the writer is paused. The next one
    // must fit even when both minutes get the same save request.
    let root = scratch::directory().join("pending-expiry");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: false,
    }));
    let clock = Arc::new(AtomicU64::new(at(3).continuous_ns));
    let mut writer = file_writer(&root, control, Arc::clone(&clock));
    offer_large(&mut writer, 2);
    let release = writer.pause();

    clock.store(at(65).continuous_ns, Ordering::Release);
    offer_large(&mut writer, 64);
    writer.start_save(&at(65)).unwrap();
    drop(release);

    assert_eq!(
        writer.finish_save(),
        Err(SaveError::Storage(Error::Expired))
    );
    drop(writer);
    check_large_list(&root, 64);
}

fn check_large_list(root: &std::path::Path, second: u64) {
    let now = at(second + 1);
    let mut store = Store::open_minutes(
        root,
        Source::Files,
        1,
        &now,
        RetentionPeriod::from_seconds(60).unwrap(),
    )
    .unwrap();
    let row = tick(second, 0..0);
    let reading = store
        .lookup_interval(
            &now,
            row.place,
            row.identity,
            row.sampled_ns,
            |_, detail| {
                assert!(matches!(detail, Detail::File { inode, .. } if inode == second));
            },
        )
        .unwrap();
    assert_eq!(reading.count, 2100);
}

#[test]
fn an_empty_list_after_a_partial_save_keeps_the_expiry_boundary() {
    // At 120 only the first unsaved list expires. At 122 both expire at once.
    for now in [120, 122] {
        let mut pending = Pending::new();
        let mut slot = Buffer::new();
        let source = Source::Files;
        let mut empty = tick(61, 6..6);
        empty.files.count = 0;
        empty.result.as_mut().unwrap().listed = 0;
        for row in [tick(59, 0..3), tick(60, 3..6), empty] {
            assert!(slot.try_copy(source, &[row], b"oldnew"));
            pending.append(&slot, || Some(0));
            slot.clear();
        }
        pending.discard(1);

        pending.release_expired(at(now - 60).continuous_ns + 1);

        assert!(pending.data.bytes.is_empty());
        assert_eq!(pending.data.snapshots[1].bytes, 0..0);
    }
}

#[test]
fn draining_uses_the_deadline_of_the_newly_published_tick() {
    // Pause the real worker and drive a single drain after the scanner
    // advances the deadline. The previously pending list no longer counts.
    let root = scratch::directory().join("expiry-before-drain");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: false,
    }));
    let clock = Arc::new(AtomicU64::new(at(61).continuous_ns));
    let mut writer = file_writer(&root, control, Arc::clone(&clock));
    let _release = writer.pause();
    let mut pending = Pending::new();
    let mut received = 0;
    offer_large(&mut writer, 2);
    writer
        .queue
        .drain(&mut received, &mut pending, Source::Files);
    assert!(writer.queue.maintain(Source::Files, &mut pending));
    assert!(pending.data.bytes.len() > BYTES / 2);

    clock.store(at(65).continuous_ns, Ordering::Release);
    writer.expire_queued(writer.floor());
    offer_large(&mut writer, 64);
    writer
        .queue
        .drain(&mut received, &mut pending, Source::Files);

    assert_eq!(pending.data.snapshots[1].coverage.listed, 2100);
    assert_eq!(pending.data.snapshots[1].count, 2100);
    assert!(pending.data.snapshots[0].bytes.is_empty());
}

#[test]
fn expiry_during_the_first_copy_frees_room_for_the_second_tick_in_a_slot() {
    // At 62 seconds the pending list from tick 2 expires. Without
    // reclaiming it, only the first of the two queued lists fits.
    let mut pending = Pending::new();
    let mut slot = Buffer::new();
    let bytes = vec![1; BYTES / 2];
    let copy = |slot: &mut Buffer, time, size| {
        assert!(slot.try_copy(Source::Files, &[tick(time, 0..size)], &bytes));
    };
    copy(&mut slot, 2, bytes.len());
    pending.append(&slot, || Some(0));
    slot.clear();
    copy(&mut slot, 3, bytes.len() / 2);
    copy(&mut slot, 4, bytes.len());

    let floor = Cell::new(at(1).continuous_ns + 1);
    pending.append(&slot, || Some(floor.replace(at(2).continuous_ns + 1)));

    assert_eq!(pending.data.snapshots.len(), 3);
    assert!(pending.data.snapshots[0].bytes.is_empty());
    assert_eq!(pending.data.snapshots[1].bytes.len(), bytes.len() / 2);
    assert_eq!(pending.data.snapshots[2].bytes.len(), bytes.len());
}

#[test]
fn an_expired_tick_releases_all_its_lists_in_the_same_drain() {
    let root = scratch::directory().join("expiry-within-tick");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: false,
    }));
    let clock = Arc::new(AtomicU64::new(at(3).continuous_ns));
    let mut writer = file_writer(&root, control, Arc::clone(&clock));
    let release = writer.pause();
    // The verified empty scan expires exactly at 62. The archive uses that
    // boundary for the whole tick, including the list ten nanoseconds later.
    let mut first = tick(2, 0..0);
    first.files.count = 0;
    first.result = Ok(Coverage::default());
    let (mut later, mut bytes) = large_list(2);
    later.identity.pid += 1;
    later.identity.unique_id += 1;
    later.interval.first_ns += 10;
    later.interval.last_ns += 10;
    writer.offer(&mut [first, later], &mut bytes, 0);
    clock.store(at(62).continuous_ns, Ordering::Release);
    offer_large(&mut writer, 61);
    writer.start_save(&at(62)).unwrap();
    drop(release);

    assert_eq!(
        writer.finish_save(),
        Err(SaveError::Storage(Error::Expired))
    );
    drop(writer);
    check_large_list(&root, 61);
}

fn full_tick(second: u64, length: usize) -> Vec<Snapshot> {
    (0..PROCESSES)
        .map(|index| {
            let mut row = tick(second, 0..length);
            row.identity.pid += i32::try_from(index).unwrap();
            row.identity.unique_id += u64::try_from(index).unwrap();
            row
        })
        .collect()
}

fn full_minute() -> Pending {
    let mut pending = Pending::new();
    let mut slot = Buffer::new();
    for second in 60..120 {
        let rows = full_tick(second, 1);
        assert!(slot.try_copy(Source::Files, &rows, b"x"));
        pending.append(&slot, || None);
        slot.clear();
    }
    pending
}

#[test]
fn a_stable_minute_keeps_one_record_per_process_and_every_tick() {
    // Exercise every process slot over a minute, including repeated lists.
    let pending = full_minute();

    assert_eq!(pending.data.ticks.len(), 60);
    assert_eq!(pending.data.snapshots.len(), PROCESSES);
    assert_eq!(pending.data.indexes.len(), 60 * PROCESSES);
}

#[test]
fn preparing_a_full_minute_allocates_at_most_once_for_rows_and_once_for_samples() {
    // Stop at the clock check before storage so only preparation and cleanup count.
    let root = scratch::directory().join("minute-allocations");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let store = Store::start_minutes(&root, Source::Files, 1, &at(60)).unwrap();
    let mut destination = Destination {
        enrollment: store.enroll_minutes().unwrap(),
        store,
        next: 0,
    };
    let pending = full_minute();
    let batch = &pending.data;

    let calls = crate::allocator_count::allocator_calls_in(|| {
        let result = destination.save(&at(120), batch, batch.offered(), &|| Err(Error::Busy));
        assert_eq!(result, Err(SaveError::Storage(Error::Busy)));
    });

    assert!(calls <= 4, "{calls} allocator calls including frees");
}

#[test]
fn a_saved_interval_spans_only_the_verified_processes_in_the_tick() {
    // Two measured empty lists lie between two failed scans at distinct times.
    // A wholly missed tick must not shift the next verified list into this one.
    let root = scratch::directory().join("verified-interval");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: false,
    }));
    let clock = Arc::new(AtomicU64::new(at(5).continuous_ns));
    let mut writer = file_writer(&root, control, clock);
    let mut scans = [0, 1, 2, 3].map(|index| {
        let mut row = tick(2, 0..0);
        row.identity.pid += index;
        row.identity.unique_id += u64::try_from(index).unwrap();
        row.interval.first_ns += u64::try_from(index).unwrap() * 10;
        row.interval.last_ns = row.interval.first_ns + 5;
        row.files.count = 0;
        row.result = Ok(Coverage::default());
        row
    });
    scans[0].result = Err(crate::descriptors::Failure::Gone);
    scans[3].files.gap = Some(Gap::Full);
    let mut missed = tick(3, 0..0);
    missed.files.gap = Some(Gap::Missed);
    let mut later = tick(4, 0..0);
    later.files.count = 0;
    later.result = Ok(Coverage::default());

    writer.offer(&mut scans, &mut Vec::new(), 0);
    writer.offer(std::slice::from_mut(&mut missed), &mut Vec::new(), 0);
    writer.offer(std::slice::from_mut(&mut later), &mut Vec::new(), 0);
    writer.start_save(&at(5)).unwrap();
    assert_eq!(writer.finish_save(), Err(SaveError::Gap(Gap::Full)));
    drop(writer);

    let mut store = Store::open_minutes(
        &root,
        Source::Files,
        1,
        &at(5),
        RetentionPeriod::from_seconds(60).unwrap(),
    )
    .unwrap();
    let mut lookup = |row: &Snapshot| {
        store.lookup_interval(
            &at(5),
            row.place,
            row.identity,
            row.sampled_ns,
            |_, _| unreachable!(),
        )
    };
    for row in &scans[1..3] {
        let saved = lookup(row).unwrap();
        assert_eq!(saved.interval.first_ns, scans[1].interval.first_ns);
        assert_eq!(saved.interval.last_ns, scans[2].interval.last_ns);
        assert_eq!(saved.count, 0);
    }
    assert_eq!(lookup(&missed), Err(Error::Missing));
    assert_eq!(lookup(&later).unwrap().interval, later.interval);
}

#[test]
fn a_refused_scan_cannot_hide_a_later_tick_lost_to_overflow_or_expiry() {
    // Cross a minute in a single save. Even with no verified lists to publish,
    // the reply must report the lost tick after the vanished process.
    for (name, reason) in [("later-full", Gap::Full), ("later-expired", Gap::Expired)] {
        let mut destination = file_destination(name);
        let mut pending = Pending::new();
        let mut slot = Buffer::new();
        let mut gone = tick(59, 0..0);
        gone.result = Err(crate::descriptors::Failure::Gone);
        let mut lost = tick(60, 0..0);
        lost.files.gap = Some(reason);
        assert!(slot.try_copy(Source::Files, &[gone], &[]));
        assert!(slot.try_copy(Source::Files, &[lost], &[]));
        pending.append(&slot, || None);

        let saved = destination.save(&at(61), &pending.data, 2, &|| Ok(at(61).continuous_ns));

        assert_eq!(saved, Err(SaveError::Gap(reason)));
    }
}

#[test]
fn a_partial_save_preserves_identity_coverage_and_gaps_in_the_suffix() {
    // Drop the first two ticks. The suffix still uses the second list after
    // a gap, then has the same bytes with new coverage and a reused PID.
    let mut pending = Pending::new();
    let mut slot = Buffer::new();
    let rows = shared_file();
    let scan = |second| tick(second, 0..rows.len());
    let mut old = scan(2);
    let shared = scan(3);
    let mut missed = scan(4);
    let repeated = scan(5);
    let mut changed = scan(6);
    let mut reused = scan(7);
    old.identity.unique_id -= 1;
    missed.files.gap = Some(Gap::Full);
    changed.result.as_mut().unwrap().listed += 1;
    changed.result.as_mut().unwrap().denied = 1;
    reused.identity.unique_id += 1;
    for row in [&old, &shared, &missed, &repeated, &changed, &reused] {
        assert!(slot.try_copy(Source::Files, std::slice::from_ref(row), &rows));
        pending.append(&slot, || None);
        slot.clear();
    }
    let mut destination = file_destination("suffix");

    pending.discard(2);
    // A temporary resource refusal before publication must leave the suffix retryable.
    let looks = Cell::new(0);
    let first_attempt = destination.save(&at(8), &pending.data, 4, &|| {
        // The first comes as the save begins, and the last once the minute is staged.
        if looks.replace(looks.get() + 1) < 2 {
            Ok(at(8).continuous_ns)
        } else {
            Err(Error::Busy)
        }
    });
    assert_eq!(first_attempt, Err(SaveError::Storage(Error::Busy)));
    assert_eq!(destination.next, 0);
    pending.discard(destination.next);
    let result = destination.save(&at(8), &pending.data, 4, &|| Ok(at(8).continuous_ns));

    assert_eq!(result, Err(SaveError::Gap(Gap::Full)));
    assert_eq!(destination.next, 4);
    let mut lookup = |row: &Snapshot| {
        destination.store.lookup_interval(
            &at(8),
            row.place,
            row.identity,
            row.sampled_ns,
            |number, detail| {
                assert_eq!(number, 3);
                assert!(matches!(detail, Detail::File { inode: 23, .. }));
            },
        )
    };
    assert_eq!(lookup(&missed), Err(Error::Missing));
    for row in [&repeated, &changed, &reused] {
        let saved = lookup(row).unwrap();
        assert_eq!(saved.coverage, row.result.unwrap());
        assert_eq!(saved.interval, row.interval);
        assert_eq!(saved.count, 1);
    }
    reused.identity = shared.identity;
    assert_eq!(lookup(&reused), Err(Error::Missing));
}

fn file_destination(name: &str) -> Destination {
    let root = scratch::directory().join(name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let store = Store::start_minutes(&root, Source::Files, 1, &at(1)).unwrap();
    Destination {
        enrollment: store.enroll_minutes().unwrap(),
        store,
        next: 0,
    }
}

fn shared_file() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(128);
    let file = Detail::File {
        path: b"/shared",
        device: 42,
        inode: 23,
    };
    assert!(rows::append(&mut bytes, BYTES, 3, file));
    bytes
}

#[test]
fn every_list_can_change_until_the_pending_queue_is_full() {
    // Change every path at every tick and retain all scans up to the
    // save boundary plus the four slots of two the scanner can still offer.
    let mut pending = Pending::new();
    let mut slot = Buffer::new();
    for second in 1..=pending::ROWS / PROCESSES {
        let rows = full_tick(u64::try_from(second).unwrap(), 1);
        assert!(slot.try_copy(Source::Files, &rows, &[u8::try_from(second).unwrap()]));
        pending.append(&slot, || None);
        slot.clear();
    }

    assert_eq!(pending.data.indexes.len(), pending::ROWS);
    assert_eq!(pending.data.snapshots.len(), pending::ROWS);
    pending.discard(60 * PROCESSES);
    assert_eq!(pending.data.offered(), pending::LATER * PROCESSES);
    assert_eq!(pending.data.bytes.len(), pending::LATER * PROCESSES);
    assert_eq!(&pending.data.bytes[..PROCESSES], &[61; PROCESSES]);
}

#[test]
fn a_withdrawal_survives_exit_while_the_writer_is_blocked() {
    // Exit the child without running destructors. The first minute is on disk
    // and both the next save and deletion are queued behind a stalled writer.
    const CHILD: &str = "FLIGHTDECK_TEST_WITHDRAW_BEFORE_EXIT";
    const TEST: &str =
        "descriptors::trial::queue::tests::a_withdrawal_survives_exit_while_the_writer_is_blocked";
    if std::env::var_os(CHILD).is_some() {
        exit_during_save();
    }
    let root = scratch::directory().join("interrupted");
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .current_dir(scratch::directory())
        .env(CHILD, "1")
        .args(["--exact", TEST]);

    let mut child = OwnedChild::spawn(&mut command);
    assert_eq!(child.wait(WAIT).code(), Some(71));

    let paths = root.join("trial-paths");
    assert_eq!(std::fs::read_dir(&paths).unwrap().count(), 2);
    let restored = Store::restore_minutes(&root, Source::Files, &at(9), RetentionPeriod::DEFAULT);
    assert!(matches!(restored, Err(Error::Denied)));
    assert_eq!(std::fs::read_dir(&paths).unwrap().count(), 0);
    let peers =
        Store::restore_minutes(&root, Source::Network, &at(9), RetentionPeriod::DEFAULT).unwrap();
    assert!(peers.recording());
}

fn exit_during_save() -> ! {
    let path = std::path::Path::new("interrupted");
    std::fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    let control = Arc::new(Control::new(Choices {
        files: true,
        network: true,
    }));
    let _peers = Store::allow_minutes(path, Source::Network, &at(1)).unwrap();
    let mut files = file_writer(
        path,
        Arc::clone(&control),
        Arc::new(AtomicU64::new(at(8).continuous_ns)),
    );
    offer_large(&mut files, 2);
    files.start_save(&at(8)).unwrap();
    files.finish_save().unwrap();
    let _blocked = files.pause();
    offer_large(&mut files, 3);
    files.start_save(&at(8)).unwrap();
    control.revoke(Source::Files);
    assert_eq!(
        files.revoke_within(Duration::ZERO),
        Err(Error::PendingDeletion)
    );
    std::process::exit(71)
}

#[test]
fn only_the_scanner_can_own_withdrawal_during_a_trial() {
    // Retaining the handle outside the scanner would bypass its stop signal.
    let root = scratch::directory().join("held-withdrawal");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let mut store = Store::allow_minutes(&root, Source::Files, &at(1)).unwrap();
    let held = store.withdrawal().unwrap();
    let mut child = OwnedChild::spawn(std::process::Command::new("/bin/cat").stdin(Stdio::piped()));

    let result = Trial::new([store], &mut [&mut child.child]);

    assert!(result.is_err());
    assert_eq!(held.withdraw(), Err(Error::Denied));
    drop(child.child.stdin.take());
    assert!(child.wait(WAIT).success());
}
