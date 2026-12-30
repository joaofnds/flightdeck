//! Only a system call of its own gives one of a process's numbers another file, so the files of a
//! process that made none are still the ones an earlier scan read. Another process can rename
//! one, and only a fresh read shows that.

use super::{Failure, SECOND_NS};
use crate::processes::{self, Unreadable};

/// The seconds a file another process renamed can keep its old name.
const RENAME_SECONDS: u64 = 10;

/// How many Unix system calls a process had made at one scan, and what that says of its files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Calls {
    count: Result<i32, Failure>,
    repeated: bool,
    files_read_ns: u64,
    files_stand: bool,
}

impl Calls {
    /// A call under way when one count was read can still give a number another file, so files
    /// stand only once a second scan has read that count again.
    pub(super) fn after(
        previous: Option<&Self>,
        count: Result<i32, Failure>,
        unique_id: u64,
        sampled_ns: u64,
    ) -> Self {
        let changed = Self {
            count,
            repeated: false,
            files_read_ns: sampled_ns,
            files_stand: false,
        };
        let Some(previous) = previous else {
            return changed;
        };
        if count != previous.count || count.is_err() || count == Ok(i32::MAX) {
            return changed;
        }

        let repeated = Self {
            repeated: true,
            ..changed
        };
        if !previous.repeated || reread_due(previous.files_read_ns, unique_id, sampled_ns) {
            return repeated;
        }

        Self {
            files_read_ns: previous.files_read_ns,
            files_stand: true,
            ..repeated
        }
    }

    /// Whether the files of the scan before are still the process's own.
    pub(super) fn files_stand(&self) -> bool {
        self.files_stand
    }
}

/// Each process has its turn in one second of ten, so the reads spread out. Missed ticks can skip
/// a turn, so the time since the last read also counts.
fn reread_due(files_read_ns: u64, unique_id: u64, sampled_ns: u64) -> bool {
    let second = sampled_ns / SECOND_NS; // Floors to the second the scan is in.
    let turn = (second + unique_id % RENAME_SECONDS).is_multiple_of(RENAME_SECONDS);

    turn || sampled_ns.saturating_sub(files_read_ns) >= RENAME_SECONDS * SECOND_NS
}

#[cfg(test)]
thread_local! {
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn read(pid: i32) -> Result<i32, Failure> {
    #[cfg(test)]
    READS.set(READS.get() + 1);

    match processes::unix_syscalls(pid) {
        Ok(Ok(count)) => Ok(count),
        Ok(Err(Unreadable::Refused)) => Err(Failure::Denied),
        Ok(Err(Unreadable::Gone)) => Err(Failure::Gone),
        Err(_) => Err(Failure::Unreadable),
    }
}

#[cfg(test)]
mod tests;
