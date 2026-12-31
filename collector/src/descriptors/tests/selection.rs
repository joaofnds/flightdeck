use super::{ProcessIdentity, sample_enrolled};
#[cfg(feature = "incident-probe")]
use super::{counted, handoff};
use crate::descriptors::selection::Selection;
use recording_files::exit::{ExitCPU, ExitEvidence, ExitTimeUnavailable, FinalCPUUnavailable};
use recording_files::second::{EventKind, ExitNoticed, ProgramUnavailable, SecondEvent};
use std::num::NonZeroU64;

const FIRST: ProcessIdentity = ProcessIdentity {
    pid: 70,
    unique_id: 400,
    pid_version: 1,
    start_awake_ns: 1,
};

#[test]
fn only_the_replacement_survives_a_watched_exit_and_conflicting_rows() {
    // The old process left only its watch. A separate PID conflict overlaps an ID conflict.
    let replacement = ProcessIdentity {
        unique_id: 401,
        start_awake_ns: 2,
        ..FIRST
    };
    let rows = [
        FIRST,
        replacement,
        ProcessIdentity {
            pid: 71,
            unique_id: 402,
            ..FIRST
        },
        ProcessIdentity {
            pid: 72,
            unique_id: 402,
            ..FIRST
        },
        ProcessIdentity {
            pid: 72,
            unique_id: 403,
            ..FIRST
        },
        ProcessIdentity {
            pid: 73,
            unique_id: 0,
            ..FIRST
        },
        ProcessIdentity {
            pid: 0,
            unique_id: 404,
            ..FIRST
        },
    ];
    let (position, mut second) = sample_enrolled(&rows.map(Ok), 1);
    second.events.push(SecondEvent {
        number: 1,
        identity: ProcessIdentity {
            unique_id: 0,
            ..FIRST
        },
        kind: EventKind::Exit(ExitNoticed::OnExit),
        program: 0,
        exit: Some(ExitEvidence {
            watched_unique_id: NonZeroU64::new(FIRST.unique_id),
            pid_version: None,
            parent: None,
            exit_awake_ns: Err(ExitTimeUnavailable::Unread),
            cpu: ExitCPU::Unavailable(FinalCPUUnavailable::UsageGone),
            image: Err(ProgramUnavailable::Gone),
        }),
    });
    let mut selection = Selection::new(position.boot);

    let selected = selection.select(position, &second);

    assert!(selected.is_some());
    assert_eq!(selection.processes, [replacement]);
}

#[cfg(feature = "incident-probe")]
#[test]
fn an_appended_sample_in_flight_survives_scanner_replacement_only_under_an_existing_grant() {
    // The first sample has only file permission. The second has both
    // permissions but is already in transit when the scanner starts.
    use super::{
        Gap, PendingScans, Source, Timebase, Workload, check_file_rows, place_of, saved::now,
        target,
    };
    use recording_files::lifecycle::sensitive::{Error, descriptors::Store};
    use recording_files::retention::RetentionPeriod;
    let mut child = Workload::new();
    let identity = target(Timebase::read().unwrap(), child.child()).unwrap();
    let parent = history_directory("in-flight");
    let period = RetentionPeriod::DEFAULT;
    let resume = |source| Store::resume_in(&parent, source, &now(), period).unwrap();
    Store::enable_in(&parent, Source::Files, &now(), period).unwrap();
    let (before, old) = sample_enrolled(&[Ok(identity)], 1);
    Store::enable_in(&parent, Source::Network, &now(), period).unwrap();
    let (during, recent) = sample_enrolled(&[Ok(identity)], 2);
    let sources = [Source::Files, Source::Network];
    let stores = sources.map(|source| resume(source).unwrap());
    let mut scans = PendingScans::eligible(stores, during, 1).unwrap();

    handoff(&mut scans, before, &old, &[]);
    let earlier = place_of(before, &old).unwrap();
    for source in sources {
        assert_eq!(
            scans.confirmed().report(earlier, identity, source),
            Err(Gap::Missed)
        );
    }
    handoff(&mut scans, during, &recent, &[]);
    save_both(&mut scans);

    child.relisten();
    let (next, unsaved) = sample_enrolled(&[Ok(identity)], 3);
    handoff(&mut scans, next, &unsaved, &[]);
    for source in sources {
        // The worker drains the queue before it acknowledges a pause.
        drop(scans.pause_writer(source));
        let place = place_of(next, &unsaved).unwrap();
        let reading = scans.confirmed().report(place, identity, source).unwrap();
        assert!(reading.count > 0);
        assert!(scans.confirmed().pending(source));
    }

    assert_eq!(
        Store::disable_in(&parent, Source::Network),
        Err(Error::PendingDeletion)
    );
    scans.maintain();
    let mut trial = scans.finish();
    assert!(!trial.pending(Source::Network));
    trial.save(&now(), Source::Files).unwrap();
    trial.stop(&now()).unwrap();
    drop(trial);
    child.finish();

    assert!(resume(Source::Network).is_none());
    let mut files = resume(Source::Files).unwrap();
    for (position, sample) in [(during, recent), (next, unsaved)] {
        let place = place_of(position, &sample).unwrap();
        check_file_rows(&child, child.path(), |take| {
            files
                .lookup_interval(&now(), place, identity, sample.tick.continuous_ns, take)
                .unwrap()
        });
    }
}

#[cfg(feature = "incident-probe")]
#[test]
fn a_late_appended_tick_clears_the_previous_live_observation() {
    // Replay a delayed sample from within the same grant after a fresh scan.
    use super::{Gap, PendingScans, Source, Timebase, Workload, place_of, saved, target};
    use recording_files::lifecycle::sensitive::descriptors::Store;
    use recording_files::retention::RetentionPeriod;
    let mut child = Workload::new();
    let identity = target(Timebase::read().unwrap(), child.child()).unwrap();
    let parent = history_directory("late-append");
    let mut granted = saved::now();
    granted.continuous_ns -= 2_000_000_000;
    granted.wall_ns -= 2_000_000_000;
    let stores = [Source::Files, Source::Network].map(|source| {
        Store::enable_in(&parent, source, &granted, RetentionPeriod::DEFAULT).unwrap();
        Store::resume_in(&parent, source, &saved::now(), RetentionPeriod::DEFAULT)
            .unwrap()
            .unwrap()
    });
    let (delayed, mut late) = sample_enrolled(&[Ok(identity)], 1);
    late.tick.continuous_ns -= 1_000_000_000;
    late.tick.wall_ns -= 1_000_000_000;
    let (first, sample) = sample_enrolled(&[Ok(identity)], 2);
    let place = place_of(first, &sample).unwrap();
    let mut scans = PendingScans::eligible(stores, first, 1).unwrap();
    handoff(&mut scans, first, &sample, &[]);
    assert!(
        scans
            .confirmed()
            .report(place, identity, Source::Files)
            .is_ok()
    );
    handoff(&mut scans, delayed, &late, &[]);
    child.finish();

    for held in [place, place_of(delayed, &late).unwrap()] {
        assert_eq!(
            scans.confirmed().report(held, identity, Source::Files),
            Err(Gap::Missed)
        );
    }
}

#[cfg(feature = "incident-probe")]
fn save_both(scans: &mut super::PendingScans<2>) {
    for source in [super::Source::Files, super::Source::Network] {
        scans.start_save(&super::saved::now(), source).unwrap();
        // The worker acknowledges the pause only after answering the save.
        let barrier = scans.pause_writer(source);
        assert!(scans.poll_save(source).unwrap());
        drop(barrier);
        assert!(!scans.confirmed().pending(source));
    }
}

#[cfg(feature = "incident-probe")]
fn history_directory(name: &str) -> recording_files::directory::Directory {
    use recording_files::directory::Directory;
    use recording_files::names::Name;
    let root = Directory::open(scratch::directory()).unwrap();
    let name = Name::text(name);
    root.make_directory(&name).unwrap();
    let parent = root.open_real_directory(&name).unwrap();
    parent.make_directory(&Name::text("recording")).unwrap();
    parent
}

#[cfg(feature = "incident-probe")]
#[test]
fn the_trial_restricts_the_complete_selection_before_delivery() {
    // Hide an intervening sibling and both sides of a PID conflict, then
    // reuse the same storage for a sample with no allowed children.
    use crate::descriptors::stream::{Encoder, Samples, restrict};
    let rows = [(70, 400), (71, 401), (72, 402), (72, 403), (73, 404)].map(|(pid, unique_id)| {
        ProcessIdentity {
            pid,
            unique_id,
            ..FIRST
        }
    });
    let (position, second) = sample_enrolled(&rows.map(Ok), 1);
    let mut bytes = Encoder::buffer();
    Encoder::new(position.boot, None)
        .encode(position, &second, &[], &mut bytes)
        .unwrap();
    let mut seen = Vec::with_capacity(rows.len());

    let calls = crate::allocator_count::allocator_calls_in(|| {
        restrict(&mut bytes, |row| {
            seen.push(*row);
            row.unique_id != 401
        })
        .unwrap();
    });

    assert_eq!(calls, 0);
    assert_eq!(seen, [rows[0], rows[1], rows[4]]);
    for expected in [&[rows[0], rows[4]][..], &[]] {
        let mut input = bytes.as_slice();
        let mut samples = Samples::empty();
        assert_eq!(
            samples.read(&mut input).unwrap(),
            Some((second.tick, position.part.unwrap()))
        );
        assert_eq!(samples.rows(), expected);
        assert!(input.is_empty());
        restrict(&mut bytes, |_| false).unwrap();
    }
    bytes.pop();
    assert!(restrict(&mut bytes, |_| true).is_err());
}

#[cfg(feature = "incident-probe")]
#[test]
fn the_handoff_preserves_only_the_requested_lifetime_and_the_appended_time() {
    // The chosen process sorts last. A sibling and a future tick must never
    // enter the first frame, even when the frame storage is reused.
    use crate::descriptors::stream::{Encoder, Samples};
    let sibling = ProcessIdentity {
        pid: 5,
        unique_id: 402,
        ..FIRST
    };
    let (position, mut second) = sample_enrolled(&[Ok(FIRST), Ok(sibling)], 2);
    second.tick.awake_ns = 30;
    second.tick.elapsed_ns = Some(20);
    second.tick.sources = 1;
    let mut encoder = Encoder::new(position.boot, NonZeroU64::new(FIRST.unique_id));
    let mut bytes = Encoder::buffer();
    let mut samples = Samples::empty();

    let calls = crate::allocator_count::allocator_calls_in(|| {
        encoder.encode(position, &second, &[], &mut bytes).unwrap();
    });
    let decoded = samples.read(&mut bytes.as_slice()).unwrap();

    assert_eq!(calls, 0);
    assert_eq!(decoded, Some((second.tick, position.part.unwrap())));
    assert_eq!(samples.rows(), &[FIRST]);
    assert!(samples.read(&mut bytes.as_slice()).is_err());
    assert!(encoder.encode(position, &second, &[], &mut bytes).is_err());
    assert_eq!(samples.read(&mut &[0; 8][..]).unwrap(), None);
}

#[cfg(feature = "incident-probe")]
#[test]
fn the_handoff_refuses_a_torn_or_oversized_sample() {
    use crate::descriptors::stream::{Encoder, Samples};
    let (position, second) = sample_enrolled(&[Ok(FIRST)], 1);
    let mut bytes = Encoder::buffer();
    Encoder::new(position.boot, None)
        .encode(position, &second, &[], &mut bytes)
        .unwrap();
    let mut samples = Samples::empty();

    for end in 0..bytes.len() {
        let error = samples.read(&mut &bytes[..end]).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    }
    bytes[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    let error = samples.read(&mut bytes.as_slice()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[cfg(feature = "incident-probe")]
#[test]
fn modeled_lifetimes_rotate_without_ever_targeting_a_synthetic_pid_or_a_replacement() {
    // Occupy the first candidate PID range, then replace the chosen child.
    use crate::descriptors::stream::{Encoder, Samples};
    let sibling = ProcessIdentity {
        pid: 50_123,
        unique_id: 401,
        ..FIRST
    };
    let replacement = ProcessIdentity {
        unique_id: 402,
        ..FIRST
    };
    let mut samples = Samples::empty();
    let mut bytes = Encoder::buffer();
    let mut handoff = |tick, holder| {
        let (position, sample) = sample_enrolled(&[Ok(holder), Ok(sibling)], tick);
        Encoder::new(position.boot, None)
            .encode(position, &sample, &[], &mut bytes)
            .unwrap();
        samples.read(&mut bytes.as_slice()).unwrap().unwrap();
        let calls = crate::allocator_count::allocator_calls_in(|| {
            samples
                .model(NonZeroU64::new(FIRST.unique_id).unwrap())
                .unwrap();
        });
        assert_eq!(calls, 0);
        let rows = samples.rows();
        assert_eq!(rows[..2], [holder, sibling]);
        assert_eq!(samples.target(&sibling), sibling);
        assert!(rows.windows(2).all(|pair| pair[0].pid < pair[1].pid));
        assert!(rows[2..].iter().all(|row| samples.target(row) == FIRST));
        rows[2..].to_vec()
    };
    // At the 66th replacement, the fourteen slots wrap past the last PID.
    let before = handoff(66, FIRST);
    let after = handoff(67, FIRST);
    assert_eq!(before.len(), 915);
    assert_eq!(after.len(), 915);
    assert_eq!(before[9..910], after[9..910]);
    assert_eq!(
        before
            .iter()
            .zip(after)
            .filter(|(old, new)| **old != *new)
            .count(),
        14
    );
    assert!(handoff(68, replacement).is_empty());
}

#[cfg(feature = "incident-probe")]
#[test]
fn benchmark_readback_requires_both_archives_every_tick_and_the_expected_list_sizes() {
    // Save 915 independently constructed identities with measured empty lists.
    use super::{Source, place_of, saved::now};
    use crate::descriptors::stream::check_models;
    use recording_files::lifecycle::sensitive::descriptors::Store;
    use recording_files::lifecycle::sensitive::descriptors::minutes::{
        Interval, Observation, Sample,
    };
    use recording_files::retention::RetentionPeriod;
    let parent = history_directory("model-audit");
    let period = RetentionPeriod::DEFAULT;
    let mut stores = [Source::Files, Source::Network].map(|source| {
        Store::enable_in(&parent, source, &now(), period).unwrap();
        Store::resume_in(&parent, source, &now(), period)
            .unwrap()
            .unwrap()
    });
    let (position, second) = sample_enrolled(&[Ok(FIRST)], 5);
    // At tick five, four rotations have replaced the first 56 of 915 lifetimes.
    let replaced = (0..56).map(|i| (i, 915, 2));
    let original = (56..915).map(|i| (i, 0, 1));
    let processes: Vec<_> = replaced
        .chain(original)
        .map(|(i, offset, version)| Observation {
            identity: ProcessIdentity {
                pid: 50_000 + i,
                unique_id: (1 << 59) + u64::try_from(i + offset).unwrap(),
                pid_version: version,
                start_awake_ns: u64::try_from(version).unwrap(),
            },
            coverage: crate::descriptors::Coverage::default(),
            count: 0,
            rows: &[],
        })
        .collect();
    let at = second.tick.continuous_ns;
    let samples = [Sample {
        place: place_of(position, &second).unwrap(),
        sampled_ns: at,
        interval: Interval {
            first_ns: at,
            last_ns: at,
        },
        processes: &processes,
    }];
    for store in &mut stores {
        let enrollment = store.enroll_minutes().unwrap();
        store.save_minute(&enrollment, &now(), &samples).unwrap();
    }
    drop(stores);
    let audit = |ticks, counts| check_models(&parent, &now(), ticks, &[FIRST.pid], counts);
    assert_eq!(audit(5, [0, 0]).unwrap(), [(samples[0].place, at)]);
    assert!(audit(6, [0, 0]).is_err());
    assert!(audit(5, [1, 0]).is_err());
    assert!(audit(5, [0, 1]).is_err());
    Store::disable_in(&parent, Source::Network).unwrap();
    assert!(audit(5, [0, 0]).is_err());
}

#[cfg(feature = "incident-probe")]
#[test]
fn half_of_the_modeled_processes_call_the_kernel_at_every_tick() {
    // Goal: the benchmark cannot pass on a population that sleeps, and modeling it moves no real
    // count. Method: count the modeled processes whose calls changed between two ticks, between a
    // child and a sibling past their PIDs that both slept.
    use crate::descriptors::stream::{Encoder, Samples};
    let sibling = ProcessIdentity {
        pid: 60_000,
        unique_id: 401,
        ..FIRST
    };
    let readings = [counted(FIRST.pid, 3), counted(sibling.pid, 4)];
    let mut samples = Samples::empty();
    let mut bytes = Encoder::buffer();
    let mut counts = |tick| {
        let (position, sample) = sample_enrolled(&[Ok(FIRST), Ok(sibling)], tick);
        Encoder::new(position.boot, None)
            .encode(position, &sample, &readings, &mut bytes)
            .unwrap();
        samples.read(&mut bytes.as_slice()).unwrap().unwrap();
        samples
            .model(NonZeroU64::new(FIRST.unique_id).unwrap())
            .unwrap();
        let rows = samples.rows().iter();
        rows.map(|row| samples.calls(row.pid).unwrap())
            .collect::<Vec<_>>()
    };

    let before = counts(1);
    let after = counts(2);

    let changed = before.iter().zip(&after).filter(|(old, new)| old != new);
    // Forty-six runs of ten busy processes, and none of the other 455.
    assert_eq!(changed.count(), 460);
    assert_eq!(after.len(), 917);
    assert_eq!([after[0], after[916]], [3, 4]);
}

#[cfg(feature = "incident-probe")]
#[test]
fn a_sample_carries_the_calls_of_each_process_the_sweep_read() {
    // Goal: a count reaches the scanner beside its own process, and one macOS refused reaches it
    // as unread. Method: send three processes where the sweep read one, a process between them
    // that the sample leaves out, and one at the count the kernel stops at. Then restrict the
    // sample to the last two.
    use crate::descriptors::Failure;
    use crate::descriptors::stream::{Encoder, Samples, restrict};
    let [refused, read, full] = [71, 73, 74].map(|pid| ProcessIdentity {
        pid,
        unique_id: u64::from(pid.unsigned_abs()),
        ..FIRST
    });
    let readings = [counted(72, 5), counted(73, 6), counted(74, i32::MAX)];
    let (position, second) = sample_enrolled(&[Ok(refused), Ok(read), Ok(full)], 1);
    let mut bytes = Encoder::buffer();
    Encoder::new(position.boot, None)
        .encode(position, &second, &readings, &mut bytes)
        .unwrap();
    let mut samples = Samples::empty();

    samples.read(&mut bytes.as_slice()).unwrap().unwrap();

    let unread = Err(Failure::Unreadable);
    let sent = [71, 72, 73, 74].map(|pid| samples.calls(pid));
    assert_eq!(sent, [unread, unread, Ok(6), Ok(i32::MAX)]);
    restrict(&mut bytes, |row| row.pid != refused.pid).unwrap();
    let mut samples = Samples::empty();
    samples.read(&mut bytes.as_slice()).unwrap().unwrap();

    assert_eq!(samples.rows(), [read, full]);
    let sent = [71, 73, 74].map(|pid| samples.calls(pid));
    assert_eq!(sent, [unread, Ok(6), Ok(i32::MAX)]);
}
