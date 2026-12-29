//! Allocation-free reaping of a process's children: the run report's marker children and the
//! runs that list footprints.
mod native;

use std::io;

#[derive(Debug, Clone, Copy)]
pub struct Finished {
    pub cpu_ns: u64,
    /// The status `wait4` gives, zero where the child exited without an error.
    pub status: i32,
}

/// Waits for this process's child `pid` to end and reaps it, giving how it finished.
pub fn reap(pid: i32) -> io::Result<Finished> {
    native::wait(pid)?.finished()
}

/// Reaps this process's child `pid` where it has ended, giving how it finished, or none while it
/// runs.
pub fn reap_ended(pid: i32) -> io::Result<Option<Finished>> {
    match native::wait_ended(pid)? {
        Some(reaped) => reaped.finished().map(Some),
        None => Ok(None),
    }
}
