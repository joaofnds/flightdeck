use super::*;
use crate::descriptors::{Choices, Coverage, Detail, Interval, Span, rows};
use recording_files::lifecycle::sensitive::descriptors::Store;
use recording_files::read::Place;
use recording_files::retention::RetentionPeriod;
use recording_files::second::ProcessIdentity;
use std::os::unix::fs::DirBuilderExt;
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
        files: Span {
            bytes,
            count: 1,
            full: false,
        },
        network: Span {
            bytes: 0..0,
            count: 0,
            full: false,
        },
    }
}

fn file_writer(root: &std::path::Path, control: Arc<Control>, clock: Arc<AtomicU64>) -> Writer {
    let mut store = Store::start_minutes(root, Source::Files, 1, &at(1)).unwrap();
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
        SECOND_NS,
        move || Some(clock.load(Ordering::Acquire)),
    )
    .unwrap()
}

#[test]
fn a_delayed_flush_rechecks_the_current_grant_and_both_deadlines() {
    // All four observations share one list. Delay the same flush across
    // retention, trial expiry or withdrawal. At second 63 only ticks 4 and 5 survive.
    for (second, revoked, expected) in [
        (6, false, Ok(())),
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
        if second == 63 {
            for (index, slot) in writer.queue.slots.iter().enumerate() {
                let slot = slot.try_lock().unwrap();
                assert!(!slot.bytes.is_empty());
                assert_eq!(slot.bytes.iter().all(|byte| *byte == 0), index < 2);
            }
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
