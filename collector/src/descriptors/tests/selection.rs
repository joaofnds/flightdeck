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
