//! A sweep keeps the program of a process that still runs it, rather than ask macOS for its path
//! again.
use crate::identity::{IdentityUnavailable, ProcessCreation, ProcessIdentity};
use crate::programs::acquisition::{ReadCalls, acquire_using};
use crate::programs::test_dictionary::TestDictionary;
use crate::programs::{CreationError, Parent, PathError, Readiness, ReadinessError};

use super::super::*;
use super::fixture::process;

const PID: i32 = 2;
const SHELL: &[u8] = b"/bin/sh";
const COMPILER: &[u8] = b"/bin/cc";
const FIRST: ProcessCreation = ProcessCreation {
    unique_id: 9,
    pid_version: 3,
};
const AFTER_EXEC: ProcessCreation = ProcessCreation {
    pid_version: 4,
    ..FIRST
};
const ANOTHER_PROCESS: ProcessCreation = ProcessCreation {
    unique_id: 10,
    ..FIRST
};

/// One process as macOS tells of it, and how often it was asked for the path.
struct Kernel {
    creation: ProcessCreation,
    /// The creation once the usage was read, where the process changes meanwhile.
    creation_after: Option<ProcessCreation>,
    path: &'static [u8],
    creation_read: bool,
    paths_read: u32,
    /// Whether the last sweep's reading was handed on, a sweep each.
    lent: Vec<bool>,
}

impl ReadCalls for Kernel {
    fn creation(
        &mut self,
        _pid: i32,
        _include_exited: bool,
        output: &mut Result<ProcessCreation, CreationError>,
    ) -> Option<Parent> {
        let after = self.creation_after.filter(|_| self.creation_read);
        *output = Ok(after.unwrap_or(self.creation));
        self.creation_read = true;
        None
    }

    fn readiness(
        &mut self,
        _pid: i32,
        _output: &mut Option<Readiness>,
    ) -> Result<(), ReadinessError> {
        Ok(())
    }

    fn path(&mut self, _pid: i32, scratch: &mut [u8; 4096]) -> Result<usize, PathError> {
        self.paths_read += 1;
        scratch[..self.path.len()].copy_from_slice(self.path);
        Ok(self.path.len())
    }
}

struct Mac {
    kernel: Kernel,
    dictionary: TestDictionary,
    sweep: Sweep,
    numeric: processes::Sweep,
}

impl Mac {
    /// A Mac whose one process runs the shell.
    fn new() -> Self {
        Self {
            kernel: Kernel {
                creation: FIRST,
                creation_after: None,
                path: SHELL,
                creation_read: false,
                paths_read: 0,
                lent: Vec::new(),
            },
            dictionary: TestDictionary::new(4),
            sweep: Sweep::new(4),
            numeric: processes::Sweep::new(4),
        }
    }

    /// Sweeps the process, and gives the identity the sweep observed.
    fn sweep(&mut self) -> ProcessIdentity {
        let mut pids = vec![PID];
        self.sweep.begin(&mut self.numeric, &mut pids);
        self.kernel.creation_read = false;
        let kernel = &mut self.kernel;
        self.sweep
            .run_with(
                &mut self.numeric,
                &pids,
                &mut self.dictionary,
                |pid, last, scratch, output| {
                    let mut lent = None;
                    acquire_using(kernel, pid, false, last.creation, scratch, output, |same| {
                        lent = last.reading.filter(|_| same).copied();
                    });
                    kernel.lent.push(lent == Some(process()));
                    Ok(Ok(process()))
                },
            )
            .unwrap();
        self.sweep.end(&self.numeric, &pids);

        self.sweep.observations()[0].identity
    }

    /// The executable's name the next sweep gives the process.
    fn program(&mut self) -> Vec<u8> {
        let ProcessIdentity::Measured { program, .. } = self.sweep() else {
            panic!("the process gave no program");
        };
        self.dictionary.program(program).0.to_vec()
    }
}

#[test]
fn a_program_two_sweeps_read_is_not_read_again() {
    // Goal: a process that goes on running one program costs no path a second.
    // Method: sweep it five times, and count the paths read and the names given.
    let mut mac = Mac::new();

    let names: Vec<_> = std::iter::repeat_with(|| mac.program()).take(5).collect();

    assert_eq!(names, vec![b"sh".to_vec(); 5]);
    assert_eq!(mac.kernel.paths_read, 2);
    assert_eq!(mac.sweep.diagnostics().measured, 1);
    assert_eq!(mac.sweep.diagnostics().readiness_unavailable, 0);
}

#[test]
fn a_process_two_sweeps_read_is_read_beside_its_last_reading() {
    // Goal: a usage is kept only for the same process running the same program. Method: sweep one
    // process five times, have it run another program, and sweep three times more.
    let mut mac = Mac::new();
    for _ in 0..5 {
        mac.sweep();
    }
    mac.kernel.creation = AFTER_EXEC;
    for _ in 0..3 {
        mac.sweep();
    }

    let expected = [false, false, true, true, true, false, false, true];
    assert_eq!(mac.kernel.lent, expected);
}

macro_rules! read_again {
    ($($name:ident, $creation:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: no process takes the program that another, or it itself, ran before.
            // Method: keep the shell's program, change who holds the pid, and sweep once more.
            let mut mac = Mac::new();
            for _ in 0..3 {
                mac.sweep();
            }
            mac.kernel.creation = $creation;
            mac.kernel.path = COMPILER;

            assert_eq!(mac.program(), b"cc");
        }
    )*};
}

read_again! {
    a_process_that_ran_another_program_is_read_again, AFTER_EXEC;
    a_process_that_took_the_pid_is_read_again, ANOTHER_PROCESS;
}

#[test]
fn a_path_read_in_the_middle_of_an_exec_is_not_kept() {
    // Goal: a process never goes by the program before its own for longer than one sweep.
    // Method: change the PID version a sweep before the path, as an exec does within an instant.
    let mut mac = Mac::new();
    mac.sweep();
    mac.kernel.creation = AFTER_EXEC;
    mac.sweep();
    mac.kernel.path = COMPILER;

    let names: Vec<_> = std::iter::repeat_with(|| mac.program()).take(3).collect();

    assert_eq!(names, vec![b"cc".to_vec(); 3]);
}

#[test]
fn an_exec_while_the_usage_is_read_leaves_a_kept_program_unnamed() {
    // Goal: a usage of two programs counts for neither.
    // Method: keep the shell's program, and change the PID version between the two reads of one
    // sweep.
    let mut mac = Mac::new();
    for _ in 0..3 {
        mac.sweep();
    }
    mac.kernel.creation_after = Some(AFTER_EXEC);

    let identity = mac.sweep();

    assert_eq!(
        identity,
        ProcessIdentity::Unavailable {
            creation: None,
            reason: IdentityUnavailable::Changed
        }
    );
}

#[test]
fn a_sweep_told_to_forget_reads_every_program_again() {
    // Goal: no program is named by a number the dictionary gave to another.
    // Method: keep the shell's program, forget it, and count the paths the next sweep reads.
    let mut mac = Mac::new();
    for _ in 0..3 {
        mac.sweep();
    }

    mac.sweep.forget_programs();
    mac.sweep();

    assert_eq!(mac.kernel.paths_read, 3);
}
