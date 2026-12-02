use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};

use super::Termination;

#[test]
fn sigterm_calls_back_on_the_run_loop_instead_of_ending_the_process() {
    // Goal: launchd's SIGTERM reaches the agent as a request it answers with a Quit, never as
    // the end of the process.
    // Method: install, send this process SIGTERM, and run this thread's run loop until the
    // callback has run, for at most 5 s.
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

    assert!(terminated.get());
    drop(termination);
}
