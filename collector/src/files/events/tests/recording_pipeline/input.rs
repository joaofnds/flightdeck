use super::*;
use crate::collector::SweptChunk;
use crate::files::tests::process;
use crate::identity::{IdentityObservation, ProcessCreation, ProcessIdentity, UsageAvailability};
use crate::processes::Process;
use crate::tracker::{EventCreation, EventIdentity, ExitSource, Noticed, Tracker};
use recording_files::second::ProcessIdentity as Recorded;

#[derive(Clone, Copy, Debug)]
pub(super) enum Workload {
    Small,
    Busy,
}

impl Workload {
    pub(super) fn live(self) -> usize {
        match self {
            Self::Small => 16,
            Self::Busy => 915,
        }
    }

    pub(super) fn events(self, tick: u64) -> usize {
        match (self, tick) {
            (_, 1 | 61 | 62) => 0,
            (Self::Small, 59) => 21_282,
            (Self::Busy, 58) => 100_000,
            (Self::Busy, 59) => 200_000,
            (Self::Busy, 60) => 300_000,
            (Self::Small, _) => 3,
            (Self::Busy, _) => 1_800,
        }
    }

    // Rotate through the live PIDs, giving replacements a new creation time.
    pub(super) fn live_identity(self, tick: u64, index: usize) -> Recorded {
        let live = crate::u64_from_usize(self.live());
        let index = crate::u64_from_usize(index);
        let per_tick = (live / 64).max(1);
        let replaced = (tick - 1) * per_tick;
        let generation = (replaced + live - 1 - index) / live;
        let started = if generation == 0 {
            0
        } else {
            1 + ((generation - 1) * live + index) / per_tick
        };
        Recorded {
            pid: i32::try_from(index + 1).unwrap(),
            unique_id: generation * live + index + 1,
            pid_version: i32::try_from(generation + 1).unwrap(),
            start_awake_ns: started * SECOND_NS,
        }
    }
}

pub(super) struct Input {
    processes: Vec<Process>,
    identities: Vec<IdentityObservation>,
    listing: Vec<i32>,
    events: Vec<Event>,
    sources: Vec<EventIdentity>,
    swept: [SweptChunk; 1],
    before: Option<u64>,
    next: u64,
}

impl Input {
    pub(super) fn new(work: Workload) -> Self {
        let last_pid = i32::try_from(work.live()).unwrap();
        Self {
            processes: Vec::with_capacity(work.live()),
            identities: Vec::with_capacity(work.live()),
            listing: (1..=last_pid).collect(),
            events: Vec::with_capacity(EVENTS_PER_TICK_MAX),
            sources: Vec::with_capacity(EVENTS_PER_TICK_MAX),
            swept: [SweptChunk {
                last_pid,
                events_admitted: 0,
            }],
            before: None,
            next: 0,
        }
    }

    pub(super) fn replay(
        &mut self,
        work: Workload,
        tick: u64,
        tracker: &mut Tracker,
    ) -> ProcessesRead<'_> {
        self.events.clear();
        self.sources.clear();
        for _ in 0..work.events(tick) {
            replay::admit(tracker, notification(self.next, tick));
            self.next += 1;
        }
        for observation in tracker.drain_observations() {
            self.events.push(observation.event);
            self.sources.push(observation.identity);
        }
        self.swept[0].events_admitted = self.events.len();

        self.processes.clear();
        self.identities.clear();
        for index in 0..work.live() {
            let identity = work.live_identity(tick, index);
            let mut row = process(identity.pid, tick * 100);
            row.usage.awake_ns_at_start = identity.start_awake_ns;
            self.processes.push(row);
            self.identities.push(IdentityObservation {
                pid: identity.pid,
                usage: UsageAvailability::Measured,
                identity: measured(identity),
            });
        }
        ProcessesRead {
            processes: &self.processes,
            identities: &self.identities,
            listing: &self.listing,
            events: &self.events,
            event_identities: &self.sources,
            swept: &self.swept,
            before_awake_ns: self.before.replace(tick * SECOND_NS),
        }
    }
}

fn measured(identity: Recorded) -> ProcessIdentity {
    ProcessIdentity::Measured {
        creation: ProcessCreation {
            unique_id: identity.unique_id,
            pid_version: identity.pid_version,
        },
        program: ProgramReference::entry(0),
    }
}

// One continuous sequence, so a lifetime can straddle a page, a tick or a part.
pub(super) fn event_identity(index: u64) -> Recorded {
    let lifetime = index / 3;
    Recorded {
        pid: 2000 + i32::try_from(lifetime % 10_000).unwrap(),
        unique_id: 10_000 + lifetime,
        pid_version: if index.is_multiple_of(3) { 1 } else { 2 },
        start_awake_ns: 0,
    }
}

fn notification(index: u64, tick: u64) -> EventObservation {
    let identity = event_identity(index);
    let pid = identity.pid;
    let program = EventCreation::Program(measured(identity), None);
    let (event, creation) = match index % 3 {
        0 => (
            Event::Start {
                pid,
                coalition: None,
            },
            program,
        ),
        1 => (Event::Exec { pid }, program),
        _ => {
            let mut exit = ExitSource::unwatched(Ok(ProcessCreation {
                unique_id: identity.unique_id,
                pid_version: identity.pid_version,
            }));
            exit.watched_unique_id = Some(identity.unique_id);
            exit.exit_awake_ns = Ok(tick * SECOND_NS - 1);
            (
                Event::Exit {
                    pid,
                    last: Ok(process(pid, 100).usage),
                    noticed: Noticed::OnExit,
                },
                EventCreation::Exit(exit),
            )
        }
    };
    EventObservation {
        event,
        identity: EventIdentity { pid, creation },
    }
}
