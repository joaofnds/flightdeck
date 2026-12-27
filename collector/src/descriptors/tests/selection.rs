use super::{ProcessIdentity, sample_enrolled};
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

    handoff(&mut scans, before, &old);
    let earlier = place_of(before, &old).unwrap();
    for source in sources {
        assert_eq!(
            scans.confirmed().report(earlier, identity, source),
            Err(Gap::Missed)
        );
    }
    handoff(&mut scans, during, &recent);
    save_both(&mut scans);

    child.relisten();
    let (next, unsaved) = sample_enrolled(&[Ok(identity)], 3);
    handoff(&mut scans, next, &unsaved);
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
    handoff(&mut scans, first, &sample);
    assert!(
        scans
            .confirmed()
            .report(place, identity, Source::Files)
            .is_ok()
    );
    handoff(&mut scans, delayed, &late);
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
fn handoff(
    scans: &mut super::PendingScans<2>,
    position: super::AppendPosition,
    sample: &super::Second,
) {
    use crate::descriptors::stream::{Encoder, Samples};
    let mut bytes = Encoder::buffer();
    Encoder::new(position.boot, None)
        .encode(position, sample, &mut bytes)
        .unwrap();
    let mut samples = Samples::empty();
    let (tick, part) = samples.read(&mut bytes.as_slice()).unwrap().unwrap();
    scans.scan_appended(&tick, part, &samples).unwrap();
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
        encoder.encode(position, &second, &mut bytes).unwrap();
    });
    let decoded = samples.read(&mut bytes.as_slice()).unwrap();

    assert_eq!(calls, 0);
    assert_eq!(decoded, Some((second.tick, position.part.unwrap())));
    assert_eq!(samples.rows(), &[FIRST]);
    assert!(samples.read(&mut bytes.as_slice()).is_err());
    assert!(encoder.encode(position, &second, &mut bytes).is_err());
    assert_eq!(samples.read(&mut &[0; 8][..]).unwrap(), None);
}

#[cfg(feature = "incident-probe")]
#[test]
fn the_handoff_refuses_a_torn_or_oversized_sample() {
    use crate::descriptors::stream::{Encoder, Samples};
    let (position, second) = sample_enrolled(&[Ok(FIRST)], 1);
    let mut bytes = Encoder::buffer();
    Encoder::new(position.boot, None)
        .encode(position, &second, &mut bytes)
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
