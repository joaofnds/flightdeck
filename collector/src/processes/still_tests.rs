//! A process that has not run since the last sweep keeps the usage read then.
use super::*;
use crate::test_process::OwnedChild;
use std::process::{Command, Stdio};
use std::time::Duration;

/// A footprint no process has, so a reading that gives it kept the usage it was handed.
const KEPT: u64 = 1;

/// A child that sleeps, and a reading of it that nothing has changed since.
struct Sleeper {
    _child: OwnedChild,
    timebase: Timebase,
    last: Process,
}

impl Sleeper {
    fn new() -> Self {
        let child = OwnedChild::spawn(Command::new("/bin/sleep").arg("60").stdin(Stdio::null()));
        let timebase = Timebase::read().unwrap();
        let pid = child.child.id().cast_signed();
        for _attempt in 0..500 {
            let before = read(timebase, pid).unwrap().unwrap();
            std::thread::sleep(Duration::from_millis(10));
            let mut last = read(timebase, pid).unwrap().unwrap();
            if before == last {
                last.usage.footprint_bytes = KEPT;
                return Self {
                    _child: child,
                    timebase,
                    last,
                };
            }
        }
        panic!("the child never came to rest");
    }

    /// Whether a reading after `last` gives the usage of `last`.
    fn keeps(&self, last: &Process) -> bool {
        let read = read_since(self.timebase, last.pid, Some(last));
        read.unwrap().unwrap().usage.footprint_bytes == KEPT
    }
}

#[test]
fn a_process_that_has_not_run_keeps_its_last_usage() {
    // Goal: a sleeping process costs one kernel call a sweep fewer. Method: read a sleeping child
    // beside a last reading that carries a footprint only that reading has.
    let sleeper = Sleeper::new();

    let read = read_since(sleeper.timebase, sleeper.last.pid, Some(&sleeper.last));

    assert_eq!(read.unwrap().unwrap(), sleeper.last);
}

macro_rules! read_again {
    ($($name:ident, $($field:ident).+;)*) => {$(
        #[test]
        fn $name() {
            // Goal: any sign that a process ran has its usage read again. Method: give the last
            // reading of a sleeping child another count than the child has now.
            let sleeper = Sleeper::new();
            let mut last = sleeper.last;
            last.$($field).+ += 1;

            assert!(!sleeper.keeps(&last));
        }
    )*};
}

read_again! {
    other_user_time_has_the_usage_read_again, usage.user_ns;
    other_system_time_has_the_usage_read_again, usage.system_ns;
    another_resident_size_has_the_usage_read_again, usage.resident_bytes;
    another_thread_has_the_usage_read_again, task.threads;
    another_fault_has_the_usage_read_again, task.faults;
    another_context_switch_has_the_usage_read_again, task.context_switches;
    another_mach_call_has_the_usage_read_again, task.mach_syscalls;
    another_unix_call_has_the_usage_read_again, task.unix_syscalls;
}

#[test]
fn a_process_with_a_running_thread_never_stands_still() {
    // Goal: a thread that has not left its core yet keeps no usage of before. Method: compare a
    // child's own counters with its last reading, then the same ones with a thread running.
    let sleeper = Sleeper::new();
    let read = unsafe { pid_info::<ProcTaskinfo>(sleeper.last.pid) };
    let mut task = read.unwrap().unwrap();

    assert!(sleeper.last.stands_at(sleeper.timebase, &task));
    task.numrunning = 1;
    assert!(!sleeper.last.stands_at(sleeper.timebase, &task));
}

#[test]
fn a_process_gives_its_last_reading_in_nine_sweeps_of_ten() {
    // Goal: no usage stands longer than ten sweeps, and the processes take their turns apart.
    // Method: sweep two processes twenty-one times and note the sweeps in which each gives none.
    let mut sweep = Sweep::new(2);
    let mut none = [Vec::new(), Vec::new()];
    for index in 0..21 {
        sweep.begin();
        for (pid, none) in [40, 41].into_iter().zip(&mut none) {
            if index > 0 && sweep.last_of(pid).is_none() {
                none.push(index);
            }
            let mut process = read(Timebase::read().unwrap(), own_pid().unwrap())
                .unwrap()
                .unwrap();
            process.pid = pid;
            sweep.push_reading(pid, Ok(process));
        }
    }

    assert_eq!(none, [vec![9, 19], vec![10, 20]]);
}

#[test]
fn a_process_the_last_sweep_did_not_read_has_no_last_reading() {
    // Goal: no process takes the reading of another. Method: ask for a pid beside the one read,
    // and for that one two sweeps later.
    let sleeper = Sleeper::new();
    let mut sweep = Sweep::new(2);
    let pid = sleeper.last.pid;
    sweep.begin();
    sweep.push_reading(pid, Ok(sleeper.last));

    sweep.begin();
    assert_eq!(sweep.last_of(pid + 1), None);
    sweep.begin();
    assert_eq!(sweep.last_of(pid), None);
}
