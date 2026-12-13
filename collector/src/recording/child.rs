//! Allocation-free reaping of a process's children: the run report's marker children.
mod native;

use std::io;

#[derive(Debug, Clone, Copy)]
pub struct Finished {
    pub cpu_ns: u64,
}

/// Waits for this process's child `pid` to end and reaps it, giving how it finished.
pub fn reap(pid: i32) -> io::Result<Finished> {
    native::wait(pid)?.finished()
}
