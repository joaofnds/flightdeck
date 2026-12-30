//! A sweep keeps the program of a process that still runs it, rather than ask macOS for its path
//! again.
use std::cell::Cell;
use std::rc::Rc;

use crate::identity::{ProcessCreation, ProcessIdentity};
use crate::programs::acquisition::{ReadCalls, acquire_using};
use crate::programs::test_dictionary::TestDictionary;
use crate::programs::{CreationError, Parent, PathError, Readiness, ReadinessError};

use super::super::*;
use super::fixture::process;

const PID: i32 = 2;
const SHELL: &[u8] = b"/bin/sh";
const COMPILER: &[u8] = b"/bin/cc";
const EDITOR: &[u8] = b"/Applications/Editor.app/Contents/MacOS/Editor";
const EDITOR_HELPER: &[u8] = b"/Applications/Editor.app/Contents/Helpers/Helper";
const EDITOR_MOVED: &[u8] = b"/Users/ada/Editor.app/Contents/MacOS/Editor";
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
    /// None once the file of its program was deleted.
    path: Option<&'static [u8]>,
    usage_read: Rc<Cell<bool>>,
    creations_read: u32,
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
        let after = self.creation_after.filter(|_| self.usage_read.get());
        *output = Ok(after.unwrap_or(self.creation));
        self.creations_read += 1;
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
        const ENOENT: i32 = 2;
        self.paths_read += 1;
        let path = self.path.ok_or(PathError::Gone(ENOENT))?;
        scratch[..path.len()].copy_from_slice(path);
        Ok(path.len())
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
        Self::running(SHELL)
    }

    /// A Mac whose one process runs the program at `path`.
    fn running(path: &'static [u8]) -> Self {
        Self {
            kernel: Kernel {
                creation: FIRST,
                creation_after: None,
                path: Some(path),
                usage_read: Rc::default(),
                creations_read: 0,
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
        self.kernel.usage_read.set(false);
        let kernel = &mut self.kernel;
        self.sweep
            .run_with(
                &mut self.numeric,
                &pids,
                &mut self.dictionary,
                |pid, last, scratch, output| {
                    let mut lent = None;
                    let usage_read = Rc::clone(&kernel.usage_read);
                    acquire_using(kernel, pid, false, last.creation, scratch, output, |same| {
                        lent = last.reading.filter(|_| same).copied();
                        usage_read.set(true);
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

    /// The path of the App the next sweep counts the process for.
    fn app(&mut self) -> Vec<u8> {
        let ProcessIdentity::Measured { program, .. } = self.sweep() else {
            panic!("the process gave no program");
        };
        self.dictionary.program(program).1.unwrap().to_vec()
    }

    /// Which of the next two minutes' sweeps ask macOS for the path.
    fn sweeps_that_read_a_path(&mut self) -> Vec<usize> {
        let mut before = self.kernel.paths_read;
        let sweeps = (0..120).filter(|_| {
            self.sweep();
            let read = self.kernel.paths_read > before;
            before = self.kernel.paths_read;
            read
        });
        sweeps.collect()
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
fn an_app_moved_while_it_runs_goes_by_its_new_path_within_a_minute() {
    // Goal: a kept program does not name an App by a path it left. Method: keep the program of an
    // App, move the App, and sweep once a second for a minute.
    let mut mac = Mac::running(EDITOR);
    for _ in 0..3 {
        mac.sweep();
    }
    mac.kernel.path = Some(EDITOR_MOVED);

    let app = std::iter::repeat_with(|| mac.app()).take(60).last();

    assert_eq!(app.unwrap(), b"/Users/ada/Editor.app");
}

#[test]
fn a_program_whose_file_was_deleted_keeps_its_name() {
    // Goal: an App that an update replaced goes by its name for as long as it runs. macOS gives no
    // path for a program whose file is gone. Method: keep the program of an App, delete its file,
    // and sweep once a second for two minutes.
    let mut mac = Mac::running(EDITOR);
    for _ in 0..3 {
        mac.sweep();
    }
    mac.kernel.path = None;

    let apps: Vec<_> = std::iter::repeat_with(|| mac.app()).take(120).collect();

    assert_eq!(apps, vec![b"/Applications/Editor.app".to_vec(); 120]);
}

#[test]
fn a_program_that_ran_from_a_deleted_file_takes_no_name_of_the_one_before() {
    // Goal: a process with no path never goes by what it ran before. Method: keep the shell's
    // program, and have the process run another whose file is gone.
    let mut mac = Mac::new();
    for _ in 0..3 {
        mac.sweep();
    }
    mac.kernel.creation = AFTER_EXEC;
    mac.kernel.path = None;

    let identities: Vec<_> = std::iter::repeat_with(|| mac.sweep()).take(3).collect();

    let unnamed = ProcessIdentity::Unavailable {
        creation: Some(AFTER_EXEC),
        reason: IdentityUnavailable::Gone,
    };
    assert_eq!(identities, vec![unnamed; 3]);
}

#[test]
fn a_path_read_once_before_its_file_was_deleted_names_nothing_after() {
    // Goal: a path read in the middle of an exec, which can be that of the program before, never
    // names the process for the rest of its run. Method: read a path once, then delete its file.
    let mut mac = Mac::running(EDITOR);
    mac.sweep();
    mac.kernel.path = None;

    let identity = mac.sweep();

    let unnamed = ProcessIdentity::Unavailable {
        creation: Some(FIRST),
        reason: IdentityUnavailable::Gone,
    };
    assert_eq!(identity, unnamed);
}

#[test]
fn a_program_is_read_again_once_a_minute() {
    // Goal: the read that finds a moved App costs one path a minute.
    // Method: keep a program, and list the sweeps of two minutes that read its path.
    let mut mac = Mac::running(EDITOR);
    for _ in 0..3 {
        mac.sweep();
    }

    let read = mac.sweeps_that_read_a_path();

    let [first, second] = read[..] else {
        panic!("{read:?}");
    };
    assert_eq!(second - first, 60);
}

#[test]
fn the_programs_of_an_app_are_read_again_in_one_sweep() {
    // Goal: the processes of an App moved while it runs take its new path together.
    // Method: list the sweeps that read the path of each of two programs of one App.
    let [editor, helper] = [EDITOR, EDITOR_HELPER].map(|path| {
        let mut mac = Mac::running(path);
        for _ in 0..3 {
            mac.sweep();
        }
        mac.sweeps_that_read_a_path()
    });

    assert_eq!(editor, helper);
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
            mac.kernel.path = Some(COMPILER);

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
    mac.kernel.path = Some(COMPILER);

    let names: Vec<_> = std::iter::repeat_with(|| mac.program()).take(3).collect();

    assert_eq!(names, vec![b"cc".to_vec(); 3]);
}

#[test]
fn a_kept_process_is_identified_once_a_sweep() {
    // Goal: one identity read after the usage tells a process that goes on running one program.
    // Method: count the identities read in three sweeps of a kept process.
    let mut mac = Mac::new();
    mac.sweep();
    mac.sweep();
    let before = mac.kernel.creations_read;

    for _ in 0..3 {
        mac.sweep();
    }

    assert_eq!(mac.kernel.creations_read - before, 3);
}

#[test]
fn an_exec_while_the_usage_of_a_kept_process_is_read_has_it_read_again() {
    // Goal: a usage of two programs counts for neither.
    // Method: keep the shell's program, and have it run the compiler while one sweep reads its
    // usage.
    let mut mac = Mac::new();
    for _ in 0..3 {
        mac.sweep();
    }
    mac.kernel.creation_after = Some(AFTER_EXEC);
    mac.kernel.path = Some(COMPILER);

    let program = mac.program();

    assert_eq!(program, b"cc");
    assert_eq!(mac.sweep.observations()[0].creation(), Some(&AFTER_EXEC));
    assert_eq!(mac.kernel.lent.last(), Some(&false));
}

#[test]
fn a_sweep_told_to_forget_reads_every_program_again() {
    // Goal: a dictionary that lasts one tick names every program it meets.
    // Method: keep the shell's program, forget it, and count the paths the next sweep reads.
    let mut mac = Mac::new();
    for _ in 0..3 {
        mac.sweep();
    }

    mac.sweep.forget_programs();
    mac.sweep();

    assert_eq!(mac.kernel.paths_read, 3);
}
