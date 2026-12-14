use std::num::NonZeroU64;

use recording_files::exit as recorded;
use recording_files::second::{
    EventKind, ExitNoticed, PROGRAM_UNREAD, ProcessIdentity, SecondEvent,
};

use super::Image;
use crate::identity::{IdentityUnavailable, ProcessCreation};
use crate::processes::{ExitTimeUnavailable, Unreadable, Usage};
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

    /// `observed` is the user and system time the last live read of the watched process saw,
    /// which the extended evidence keeps as a minimum where the final read failed.
    pub(super) fn event(
        &self,
        row: &(ProcessIdentity, u32),
        extended: bool,
        observed: Option<[u64; 2]>,
    ) -> SecondEvent {
        if observed.is_some() {
            assert!(extended);
            assert!(self.cpu().is_err());
        }
        let noticed = match self.noticed {
            Noticed::OnExit => ExitNoticed::OnExit,
            Noticed::AlreadyExited => ExitNoticed::AlreadyExited,
        };
        let mut event = SecondEvent {
            number: self.event_number,
            kind: EventKind::Exit(noticed),
            identity: row.0,
            program: row.1,
            exit: None,
        };

        if extended {
            // The watch can confirm an image even without the clock needed for final usage.
            let watched = self.source.watched_creation().ok();
            event.identity = super::fill::identity_of(self.pid, watched, row.0.start_awake_ns);
            event.program = self.program().unwrap_or(PROGRAM_UNREAD);
            event.exit = Some(self.evidence(watched, observed));
        }

        event
    }

    fn evidence(
        &self,
        watched: Option<ProcessCreation>,
        observed: Option<[u64; 2]>,
    ) -> recorded::ExitEvidence {
        if observed.is_some() {
            assert!(self.source.watched_unique_id.is_some_and(|id| id != 0));
        }
        let parent = watched
            .and(self.source.parent)
            .map(|parent| recorded::Parent {
                unique_id: parent.unique_id,
                original_pid_version: parent.original_pid_version,
            });
        let exit_awake_ns = match watched {
            Some(_) => self.source.exit_awake_ns.map_err(|reason| match reason {
                ExitTimeUnavailable::Unread => recorded::ExitTimeUnavailable::Unread,
                ExitTimeUnavailable::Live => recorded::ExitTimeUnavailable::Live,
                ExitTimeUnavailable::Overflow => recorded::ExitTimeUnavailable::Overflow,
            }),
            None => Err(recorded::ExitTimeUnavailable::Unread),
        };
        // A failed usage read can hide that another creation ran at the pid, and then a live
        // read of the watched one says nothing of the process that exited.
        let watch_disputed = self.source.watched_creation() == Err(IdentityUnavailable::Changed);
        let cpu = match (self.cpu(), observed) {
            (Ok(cpu), _) => recorded::ExitCPU::Verified(recorded::FinalCPU {
                user_ns: cpu.user_ns.ok(),
                system_ns: cpu.system_ns.ok(),
                start_awake_ns: cpu.start_awake_ns.ok(),
            }),
            (Err(reason), Some([user_ns, system_ns])) if !watch_disputed => {
                recorded::ExitCPU::Minimum {
                    user_ns,
                    system_ns,
                    reason: Self::evidence_unavailable(reason),
                }
            }
            (Err(reason), _) => recorded::ExitCPU::Unavailable(Self::evidence_unavailable(reason)),
        };

        recorded::ExitEvidence {
            watched_unique_id: self.source.watched_unique_id.and_then(NonZeroU64::new),
            pid_version: watched.map(|id| id.pid_version),
            parent,
            exit_awake_ns,
            cpu,
            image: self.image.map(|image| recorded::Image {
                first_tick: image.first_tick,
                last_tick: image.last_tick,
            }),
        }
    }

    fn evidence_unavailable(reason: FinalCPUUnavailable) -> recorded::FinalCPUUnavailable {
        use recorded::FinalCPUUnavailable as Failure;

        match reason {
            FinalCPUUnavailable::Usage(Unreadable::Refused) => Failure::UsageRefused,
            FinalCPUUnavailable::Usage(Unreadable::Gone) => Failure::UsageGone,
            FinalCPUUnavailable::Creation(error) => {
                Failure::Creation(super::fill::program_unavailable(error))
            }
            FinalCPUUnavailable::NoExitWitness => Failure::NoExitWitness,
            FinalCPUUnavailable::UnverifiedWatch => Failure::UnverifiedWatch,
            FinalCPUUnavailable::DifferentCreation => Failure::DifferentCreation,
        }
    }
}
