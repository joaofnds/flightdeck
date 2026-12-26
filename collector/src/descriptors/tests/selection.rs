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
