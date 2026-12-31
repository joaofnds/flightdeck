use std::cell::Cell;

use super::*;

const CREATION: ProcessCreation = ProcessCreation {
    unique_id: 71,
    pid_version: 9,
};

#[test]
fn retains_creation_that_brackets_final_usage() {
    // Goal: an exited process keeps verified creation without requiring path or task readiness.
    // Method: acquire final numeric data between stable exited-inclusive source reads.
    let numeric = Cell::new(0);
    let mut output = ExitAcquisition::EMPTY;

    acquire_exit_using(
        42,
        None,
        &mut output,
        |pid, include_exited, creation| {
            assert_eq!(42, pid);
            assert!(include_exited);
            *creation = Ok(CREATION);
            None
        },
        || {
            numeric.set(99);
            Some(true)
        },
    );

    assert_eq!(99, numeric.get());
    assert_eq!(Ok(CREATION), output.creation());
}

macro_rules! bracket_cases {
    ($($name:ident, $before:expr, $after:expr, $expected:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: identity failure never discards final numeric data or invents creation.
            // Method: change source state at the numeric boundary and retain raw failures.
            let numeric = Cell::new(0);
            let mut output = ExitAcquisition::EMPTY;
            let before: Result<ProcessCreation, CreationError> = $before;

            acquire_exit_using(42, None, &mut output, |pid, include_exited, creation| {
                assert_eq!(42, pid);
                assert!(include_exited);
                *creation = if numeric.get() == 0 {
                    before
                } else {
                    assert!(before.is_ok());
                    $after
                };
                None
            }, || { numeric.set(numeric.get() + 1); Some(true) });

            assert_eq!(1, numeric.get());
            assert_eq!(Some(true), output.exited);
            assert_eq!($before, output.creation_before);
            assert_eq!($after, output.creation_after);
            assert_eq!($expected, output.creation());
        }
    )*};
}

bracket_cases! {
    rejects_unique_id_reuse_during_final_read, Ok(CREATION),
        Ok(ProcessCreation { unique_id: 72, ..CREATION }), Err(IdentityUnavailable::Changed);
    rejects_exec_during_final_read, Ok(CREATION),
        Ok(ProcessCreation { pid_version: 10, ..CREATION }), Err(IdentityUnavailable::Changed);
    retains_numeric_after_a_refused_first_identity, Err(CreationError::Refused(1)),
        Err(CreationError::NotRead), Err(IdentityUnavailable::Refused);
    retains_numeric_after_a_gone_first_identity, Err(CreationError::Gone(3)),
        Err(CreationError::NotRead), Err(IdentityUnavailable::Gone);
    rejects_a_gone_second_identity, Ok(CREATION), Err(CreationError::Gone(3)),
        Err(IdentityUnavailable::Gone);
    rejects_a_refused_second_identity, Ok(CREATION), Err(CreationError::Refused(13)),
        Err(IdentityUnavailable::Refused);
    retains_numeric_when_identity_is_unsupported, Err(CreationError::Unsupported(22)),
        Err(CreationError::NotRead), Err(IdentityUnavailable::Unsupported);
    retains_invalid_native_width, Err(CreationError::Size(55)), Err(CreationError::NotRead),
        Err(IdentityUnavailable::Invalid);
    retains_unexpected_syscall_statuses, Ok(CREATION), Err(CreationError::Syscall(14)),
        Err(IdentityUnavailable::Unsupported);
}

#[test]
fn brackets_final_numeric_reads_without_heap_activity() {
    // Goal: source bracketing requires no dynamic storage after startup.
    // Method: count heap calls across repeated successful and gone source outcomes.
    let mut output = ExitAcquisition::EMPTY;
    let mut numeric = 0;

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        for source in [Ok(CREATION), Err(CreationError::Gone(3))] {
            acquire_exit_using(
                42,
                None,
                &mut output,
                |_, _, creation| {
                    *creation = source;
                    None
                },
                || {
                    numeric += 1;
                    Some(true)
                },
            );
        }
    });

    assert_eq!(0, allocations);
    assert_eq!(2, numeric);
}

#[test]
fn rejects_a_live_replacement_with_stable_creation_brackets() {
    // Goal: a stale exit notice cannot turn a reused live PID into verified final usage.
    // Method: keep creation stable but return the same numeric sample's false exit witness.
    let mut output = ExitAcquisition::EMPTY;

    acquire_exit_using(
        42,
        None,
        &mut output,
        |_, _, creation| {
            *creation = Ok(CREATION);
            None
        },
        || Some(false),
    );

    assert_eq!(Err(IdentityUnavailable::Changed), output.creation());
}

#[test]
fn leaves_creation_unavailable_when_final_usage_cannot_witness_exit() {
    // Goal: unreadable final counters cannot establish the current PID is the exited process.
    // Method: keep both creation reads stable while the numeric read has no exit witness.
    let mut output = ExitAcquisition::EMPTY;
    acquire_exit_using(
        42,
        None,
        &mut output,
        |_, _, creation| {
            *creation = Ok(CREATION);
            Some(PARENT)
        },
        || None,
    );

    assert_eq!(Ok(CREATION), output.bracket());
    assert_eq!(Some(PARENT), output.parent);
    assert_eq!(Err(IdentityUnavailable::Unsupported), output.creation());
}

const PARENT: crate::programs::Parent = crate::programs::Parent {
    unique_id: std::num::NonZeroU64::MIN,
    original_pid_version: 3,
};

/// The calls of an exit whose watch followed `CREATION`, 1 for an identity read and 2 for the final
/// usage, where each identity read gives the next of `creations`.
fn watched_calls(
    creations: &[Result<ProcessCreation, CreationError>],
) -> (Vec<u8>, ExitAcquisition) {
    let calls = std::cell::RefCell::new(Vec::new());
    let mut creations = creations.iter();
    let mut output = ExitAcquisition::EMPTY;
    acquire_exit_using(
        42,
        Some(CREATION.unique_id),
        &mut output,
        |pid, include_exited, creation| {
            assert_eq!(42, pid);
            assert!(include_exited);
            calls.borrow_mut().push(1);
            *creation = *creations.next().unwrap();
            creation.is_ok().then_some(PARENT)
        },
        || {
            calls.borrow_mut().push(2);
            Some(true)
        },
    );
    (calls.into_inner(), output)
}

#[test]
fn a_watched_exit_needs_no_identity_read_before_its_usage() {
    // Goal: the watch already named the process, so one read after the usage covers it.
    // Method: read the watched process back and look at the calls made.
    let (calls, output) = watched_calls(&[Ok(CREATION)]);

    assert_eq!(calls, [2, 1]);
    assert_eq!(Ok(CREATION), output.creation());
    assert_eq!(Some(PARENT), output.parent);
}

#[test]
fn a_watched_exit_that_was_reaped_is_gone() {
    // Goal: a reaped process keeps no creation, and costs no second look.
    // Method: refuse the read after the usage as macOS does for a reaped process.
    let (calls, output) = watched_calls(&[Err(CreationError::Gone(3))]);

    assert_eq!(calls, [2, 1]);
    assert_eq!(Err(IdentityUnavailable::Gone), output.creation());
}

#[test]
fn a_process_that_took_the_pid_of_a_watched_exit_is_read_between_two_identities() {
    // Goal: usage read of another process than the watched one is never left unbracketed.
    // Method: give the pid to another process, and look at the calls made.
    let other = ProcessCreation {
        unique_id: 72,
        ..CREATION
    };

    let (calls, output) = watched_calls(&[Ok(other); 3]);

    assert_eq!(calls, [2, 1, 1, 2, 1]);
    assert_eq!(Ok(other), output.creation());
}
