use super::Image;
use crate::processes::{Unreadable, Usage};
use crate::tracker::{ExitSource, FinalCPUUnavailable, Noticed};

/// One admitted exit. Its event in the same second carries the last observed program
/// and the tick supplies the observation clocks. Neither identifies the owner of all CPU.
#[derive(Debug, PartialEq, Eq)]
pub struct ExitCPU {
    pub event_number: u64,
    pub pid: i32,
    pub noticed: Noticed,
    pub source: ExitSource,
    /// Bounds of actual name readings. The exit itself need not have read a path.
    pub image: Result<Image, model::apps::ProgramUnavailable>,
    counters: Result<[u64; 3], FinalCPUUnavailable>,
}

/// Cumulative `proc_pid_rusage` counters. Never add these to sampled changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinalCPU {
    pub user_ns: Result<u64, TimeOverflow>,
    pub system_ns: Result<u64, TimeOverflow>,
    pub start_awake_ns: Result<u64, TimeOverflow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeOverflow;

impl TimeOverflow {
    fn reading(value: u64, overflow: bool) -> Result<u64, Self> {
        if overflow { Err(Self) } else { Ok(value) }
    }
}

const _: () = assert!(size_of::<ExitCPU>() <= 160);

impl ExitCPU {
    pub(super) fn new(
        event_number: u64,
        pid: i32,
        noticed: Noticed,
        source: &ExitSource,
        last: &Result<Usage, Unreadable>,
        image: Result<Image, model::apps::ProgramUnavailable>,
    ) -> Self {
        let counters = match last {
            Err(reason) => Err(FinalCPUUnavailable::Usage(*reason)),
            Ok(usage) => source
                .verified()
                .map(|_| [usage.user_ns, usage.system_ns, usage.awake_ns_at_start]),
        };

        Self {
            event_number,
            pid,
            noticed,
            source: *source,
            image,
            counters,
        }
    }

    pub fn program(&self) -> Result<u32, model::apps::ProgramUnavailable> {
        self.image.map(|image| image.program)
    }

    pub fn cpu(&self) -> Result<FinalCPU, FinalCPUUnavailable> {
        let [user, system, start] = self.counters?;
        let overflow = self.source.overflow;

        Ok(FinalCPU {
            user_ns: TimeOverflow::reading(user, overflow.user),
            system_ns: TimeOverflow::reading(system, overflow.system),
            start_awake_ns: TimeOverflow::reading(start, overflow.start),
        })
    }
}
