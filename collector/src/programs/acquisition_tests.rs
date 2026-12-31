use std::cell::Cell;

use crate::identity::ProcessCreation;

use super::acquisition::{ReadCalls, acquire_seen_using, acquire_using};
use super::readiness::acquire_readiness_result;
use super::readiness_tests::{release, releases, reset_releases};
use super::{Acquisition, CreationError, Parent, PathError, Readiness, ReadinessError, Sighting};

struct Calls<'log, const READS: usize> {
    creations: [Result<ProcessCreation, CreationError>; READS],
    parents: [Option<Parent>; READS],
    creation_index: usize,
    include_exited: bool,
    gate_status: i32,
    path: Result<usize, PathError>,
    log: &'log Cell<u32>,
}

impl<const READS: usize> ReadCalls for Calls<'_, READS> {
    fn creation(
        &mut self,
        pid: i32,
        include_exited: bool,
        output: &mut Result<ProcessCreation, CreationError>,
    ) -> Option<Parent> {
        assert_eq!(pid, 42);
        assert_eq!(self.include_exited, include_exited);
        self.log.set(self.log.get() * 10 + 1);
        *output = self.creations[self.creation_index];
        let parent = self.parents[self.creation_index];
        self.creation_index += 1;

        parent
    }

    fn readiness(
        &mut self,
        pid: i32,
        output: &mut Option<Readiness>,
    ) -> Result<(), ReadinessError> {
        assert_eq!(pid, 42);
        self.log.set(self.log.get() * 10 + 2);
        acquire_readiness_result(self.gate_status, 7, output, release)
    }

    fn path(&mut self, pid: i32, scratch: &mut [u8; 4096]) -> Result<usize, PathError> {
        assert_eq!(pid, 42);
        self.log.set(self.log.get() * 10 + 4);
        scratch[..4].copy_from_slice(b"/x\xff\0");
        self.path
    }
}

const CREATION: ProcessCreation = ProcessCreation {
    unique_id: 71,
    pid_version: 9,
};

const PARENT: Parent = Parent {
    unique_id: std::num::NonZeroU64::MIN,
    original_pid_version: 11,
};

#[test]
fn keeps_the_child_creation_across_a_parent_change() {
    // Change only the parent between reads and require independent child attribution.
    reset_releases();
    let log = Cell::new(0);
    let mut calls = Calls {
        creations: [Ok(CREATION); 2],
        parents: [
            Some(PARENT),
            Some(Parent {
                unique_id: std::num::NonZeroU64::new(2).unwrap(),
                ..PARENT
            }),
        ],
        creation_index: 0,
        include_exited: true,
        gate_status: 0,
        path: Ok(3),
        log: &log,
    };
    let mut output = Acquisition::EMPTY;

    acquire_using(
        &mut calls,
        42,
        true,
        None,
        &mut [0; 4096],
        &mut output,
        |_| {},
    );

    assert!(output.candidate);
    assert_eq!(None, output.parent);
}

#[test]
fn rejects_a_changed_unique_id_after_the_path_read() {
    // Goal: a PID reuse bracket mismatch cannot yield an executable candidate.
    // Method: script a changed unique ID around a successful gate, numeric and path read.
    reset_releases();
    let log = Cell::new(0);
    let mut calls = Calls {
        creations: [
            Ok(CREATION),
            Ok(ProcessCreation {
                unique_id: 72,
                ..CREATION
            }),
        ],
        parents: [Some(PARENT); 2],
        creation_index: 0,
        include_exited: true,
        gate_status: 0,
        path: Ok(3),
        log: &log,
    };
    let mut scratch = [0; 4096];
    let mut output = Acquisition::EMPTY;
    let mut numeric = 0;

    acquire_using(
        &mut calls,
        42,
        true,
        None,
        &mut scratch,
        &mut output,
        |_| {
            log.set(log.get() * 10 + 3);
            numeric = 99;
        },
    );

    assert!(!output.candidate);
    assert_eq!(None, output.parent);
    assert_eq!(99, numeric);
    assert_eq!(12341, log.get());
    assert_eq!(1, releases());
}

/// Acquires pid 42, seen earlier as `CREATION`, where its next identity reads give `creations`.
/// Lists the calls made too, a digit each: 1 an identity, 2 the task, 3 the numbers and 4 the path.
fn acquire_seen<const READS: usize>(
    creations: [Result<ProcessCreation, CreationError>; READS],
) -> (Acquisition, u32) {
    let log = Cell::new(0);
    let mut calls = Calls {
        creations,
        parents: [Some(PARENT); READS],
        creation_index: 0,
        include_exited: false,
        gate_status: 0,
        path: Ok(3),
        log: &log,
    };
    let mut output = Acquisition::EMPTY;
    let seen = Sighting {
        creation: CREATION,
        parent: Some(PARENT),
    };

    acquire_seen_using(&mut calls, 42, seen, &mut [0; 4096], &mut output, |_| {
        log.set(log.get() * 10 + 3);
    });

    (output, log.get())
}

#[test]
fn a_process_seen_earlier_needs_one_identity_read() {
    // Goal: the read that found a process also opens the bracket around its path.
    // Method: hand over that read, and list the calls made after it.
    let (output, calls) = acquire_seen([Ok(CREATION)]);

    assert_eq!(2341, calls);
    assert!(output.candidate);
    assert_eq!(Ok(CREATION), output.creation_before);
    assert_eq!(Some(PARENT), output.parent);
}

#[test]
fn a_process_gone_since_it_was_seen_is_not_looked_for_again() {
    // Goal: a process that exited in between gives no path, and one failed read tells so.
    // Method: have the identity after the path say the pid is free.
    let gone = Err(CreationError::Gone(3));

    let (output, calls) = acquire_seen([gone]);

    assert_eq!(2341, calls);
    assert!(!output.candidate);
    assert_eq!(gone, output.creation_after);
    assert_eq!(None, output.parent);
}

#[test]
fn a_program_run_since_the_process_was_seen_is_read_afresh() {
    // Goal: a process that ran another program in between is named by the new one.
    // Method: have every identity after the first read hold a newer PID version, and list the
    // calls: a whole attempt follows the one that began with the earlier read.
    let newer = ProcessCreation {
        pid_version: 10,
        ..CREATION
    };

    let (output, calls) = acquire_seen([Ok(newer); 3]);

    assert_eq!(234_112_341, calls);
    assert!(output.candidate);
    assert_eq!(Ok(newer), output.creation_before);
    assert_eq!(Ok(newer), output.creation_after);
}

#[test]
fn a_process_that_took_the_pid_since_it_was_seen_is_read_afresh() {
    // Goal: a process never gets the identity of the one that had its pid before.
    // Method: have every identity after the first read name another process, whose PID version
    // happens to be the same, and list the calls.
    let other = ProcessCreation {
        unique_id: CREATION.unique_id + 1,
        ..CREATION
    };

    let (output, calls) = acquire_seen([Ok(other); 3]);

    assert_eq!(234_112_341, calls);
    assert!(output.candidate);
    assert_eq!(Ok(other), output.creation_before);
    assert_eq!(Ok(other), output.creation_after);
}

macro_rules! attempts {
    ($($name:ident, $before:expr, $after:expr, $gate:expr, $path:expr,
        $candidate:expr, $sequence:expr, $expected_path:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: each identity outcome preserves numeric data and independent creation.
            // Method: run one fixed bracket scenario and check order, output and right release.
            reset_releases();
            let log = Cell::new(0);
            let mut calls = Calls { creations: [$before, $after], creation_index: 0,
        include_exited: true,
                parents: [None; 2],
                gate_status: $gate, path: $path, log: &log };
            let mut scratch = [0; 4096];
            let mut output = Acquisition::EMPTY;
            let mut numeric = 0;

            acquire_using(&mut calls, 42, true, None, &mut scratch, &mut output, |_| {
                log.set(log.get() * 10 + 3);
                numeric = 99;
            });

            assert_eq!($candidate, output.candidate);
            assert_eq!(99, numeric);
            assert_eq!($sequence, log.get());
            assert_eq!($before, output.creation_before);
            assert_eq!($after, output.creation_after);
            assert_eq!($expected_path, output.path);
            assert_eq!(1, releases());
        }
    )*};
}

attempts! {
    accepts_an_unchanged_bracket, Ok(CREATION), Ok(CREATION), 0, Ok(3),
        true, 12341, Some(Ok(3));
    rejects_a_changed_pid_version, Ok(CREATION),
        Ok(ProcessCreation { pid_version: 10, ..CREATION }), 0, Ok(3),
        false, 12341, Some(Ok(3));
    retains_creation_before_when_after_is_refused, Ok(CREATION),
        Err(CreationError::Refused(1)), 0, Ok(3), false, 12341, Some(Ok(3));
    retains_numeric_when_path_is_refused, Ok(CREATION), Ok(CREATION), 0,
        Err(PathError::Refused(1)), false, 12341, Some(Err(PathError::Refused(1)));
    retains_numeric_when_the_gate_fails, Ok(CREATION), Ok(CREATION), 5, Ok(3),
        false, 1231, None;
    refuses_a_structurally_invalid_path, Ok(CREATION), Ok(CREATION), 0, Ok(1),
        false, 12341, Some(Err(PathError::EmptyBasename));
}

#[test]
fn a_missing_first_identity_leaves_only_the_independent_read() {
    // A replacement could supply a path and identity by the time the numeric read ends.
    let log = Cell::new(0);
    let mut calls = Calls {
        creations: [Err(CreationError::Gone(3)), Ok(CREATION)],
        parents: [None, Some(PARENT)],
        creation_index: 0,
        include_exited: true,
        gate_status: 0,
        path: Ok(3),
        log: &log,
    };
    let mut output = Acquisition {
        creation_after: Ok(CREATION),
        parent: Some(PARENT),
        readiness: Ok(()),
        path: Some(Ok(3)),
        candidate: true,
        ..Acquisition::EMPTY
    };

    acquire_using(
        &mut calls,
        42,
        true,
        None,
        &mut [0; 4096],
        &mut output,
        |_| {
            log.set(log.get() * 10 + 3);
        },
    );

    assert_eq!(13, log.get());
    assert_eq!(Err(CreationError::Gone(3)), output.creation_before);
    assert_eq!(Err(CreationError::NotRead), output.creation_after);
    assert_eq!(Err(ReadinessError::NotRead), output.readiness);
    assert_eq!(None, output.path);
    assert_eq!(None, output.parent);
    assert!(!output.candidate);
}

#[test]
fn acquisition_reuses_only_caller_owned_storage() {
    // Goal: the primitive coordinator allocates no dynamic memory on any repeated attempt.
    // Method: count allocation and free calls for successful and failed scripted attempts.
    let log = Cell::new(0);
    let mut scratch = [0; 4096];
    let mut output = Acquisition::EMPTY;
    let mut numeric = 0;
    let allocations = crate::allocator_count::allocator_calls_in(|| {
        for gate_status in [0, 5] {
            log.set(0);
            let mut calls = Calls {
                creations: [Ok(CREATION), Ok(CREATION)],
                parents: [Some(PARENT); 2],
                creation_index: 0,
                include_exited: true,
                gate_status,
                path: Ok(3),
                log: &log,
            };
            acquire_using(
                &mut calls,
                42,
                true,
                None,
                &mut scratch,
                &mut output,
                |_| {
                    numeric += 1;
                },
            );
        }
    });

    assert_eq!(0, allocations);
    assert_eq!(2, numeric);
}
