use std::cell::Cell;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};

use super::Termination;

/// Set in the process the test below starts, so the child's half runs only there.
const CHILD: &str = "FLIGHTDECK_TERMINATION_CHILD";
const CHILD_TEST: &str = "agent::termination::tests::sigterm_child";
/// The child's status where its callback never ran within its wait.
const NOT_CALLED_BACK: i32 = 2;

#[test]
fn sigterm_calls_back_on_the_run_loop_instead_of_ending_the_process() {
    // Goal: launchd's SIGTERM reaches the agent as a request it answers with a Quit, never as
    // the end of the process.
    // Method: run the child half in a process of its own, which installs, sends itself SIGTERM
    // and exits 0 once called back, so a missing handler ends that process alone, by the signal.
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", CHILD_TEST, "--nocapture"])
        .env(CHILD, "1")
        .status()
        .unwrap();

    assert_eq!(status.code(), Some(0), "{status:?}");
}

#[test]
fn sigterm_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let terminated = Rc::new(Cell::new(false));
    let seen = Rc::clone(&terminated);
    let termination = Termination::install(Box::new(move || seen.set(true))).unwrap();

    // SAFETY: raise sends a signal whose handler is installed above.
    assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
    let started = Instant::now();
    while !terminated.get() && started.elapsed() < Duration::from_secs(5) {
        // SAFETY: the default mode is a constant of CoreFoundation's.
        CFRunLoop::run_in_mode(
            unsafe { kCFRunLoopDefaultMode },
            Duration::from_millis(50),
            true,
        );
    }

    drop(termination);
    std::process::exit(if terminated.get() { 0 } else { NOT_CALLED_BACK });
}
