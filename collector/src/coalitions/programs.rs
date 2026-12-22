//! The program of each coalition that gave a tick no process row with a reading. macOS refuses
//! the usage of another user's process and still gives its coalition's totals, which a reader
//! counts for the App of the program named here. A coalition with a process the tick read has
//! none, since that process's row already counts part of its totals.
use std::io;

use super::coalition_of;
use crate::identity::{
    IdentityObservation, ProcessCreation, ProcessIdentity, ProgramBytes, ProgramReference,
    UsageAvailability,
};
use crate::processes;
use crate::programs::{self, CreationError, ProgramDictionary, split_program};
use crate::push_without_growing;
use crate::tracker::{EVENTS_PER_TICK_MAX, Event, EventCreation, EventIdentity};

/// The kernel's own process, whose path macOS does not give.
const KERNEL_PID: i32 = 0;
const KERNEL: ProgramBytes<'static> = ProgramBytes {
    executable_name: b"kernel_task",
    app_path: None,
};

pub(crate) struct CoalitionPrograms {
    /// The processes the last sweep met and those that started since, so an exit finds the
    /// coalition macOS no longer gives, and a process asks for its coalition once.
    known: Vec<Known>,
    known_next: Vec<Known>,
    /// The pids of the processes that exited in the tick with their final usage read, sorted.
    exited: Vec<i32>,
    /// Each process that ran since the tick before, by coalition and then by age.
    members: Vec<Member>,
    /// The coalitions the last tick named, by id.
    leaders: Vec<Leader>,
    leaders_next: Vec<Leader>,
    scratch: [u8; 4096],
}

#[derive(Clone, Copy)]
struct Known {
    pid: i32,
    creation: Option<ProcessCreation>,
    coalition: u64,
    /// Whether the tick being named saw the process start.
    started: bool,
}

#[derive(Clone, Copy)]
struct Member {
    coalition: u64,
    pid: i32,
    creation: Option<ProcessCreation>,
    /// Whether a process row counts what the process used in the tick.
    read: bool,
}

/// The oldest process of a coalition, whose program names it.
#[derive(Clone, Copy)]
struct Leader {
    coalition: u64,
    creation: ProcessCreation,
    program: ProgramReference,
}

/// What this reads of a process whose usage macOS may refuse.
trait ProcessCalls {
    fn coalition(&mut self, pid: i32) -> io::Result<Option<u64>>;
    /// Whether macOS gives the usage of `pid`, false for a pid no process holds.
    fn readable(&mut self, pid: i32) -> io::Result<bool>;
    fn creation(&mut self, pid: i32) -> Option<ProcessCreation>;
    /// The length of the path of `pid` in `scratch`, none where macOS gives none.
    fn path(&mut self, pid: i32, scratch: &mut [u8; 4096]) -> Option<usize>;
}

impl CoalitionPrograms {
    /// Takes room for the processes of `process_limit` and two ticks' starts once, here.
    pub(crate) fn new(process_limit: usize) -> Self {
        assert!(process_limit > 0);
        let known = process_limit + 2 * EVENTS_PER_TICK_MAX;
        let members = process_limit + known;

        Self {
            known: Vec::with_capacity(known),
            known_next: Vec::with_capacity(known),
            exited: Vec::with_capacity(EVENTS_PER_TICK_MAX),
            members: Vec::with_capacity(members),
            leaders: Vec::with_capacity(members),
            leaders_next: Vec::with_capacity(members),
            scratch: [0; 4096],
        }
    }

    /// Forgets the programs named so far, so the next tick names each coalition again. A
    /// dictionary that reclaims its entries can give their numbers to other programs.
    pub(crate) fn clear(&mut self) {
        self.leaders.clear();
    }

    /// The program of `coalition` in the last tick.
    pub(crate) fn program_of(&self, coalition: u64) -> Option<ProgramReference> {
        leader_of(&self.leaders, coalition).map(|leader| leader.program)
    }

    /// Names the coalitions of the tick that swept `swept` and drained `events` with their
    /// identities.
    pub(crate) fn update(
        &mut self,
        swept: &[IdentityObservation],
        events: (&[Event], &[EventIdentity]),
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        self.update_with(&mut Native, swept, events, dictionary)
    }

    fn update_with(
        &mut self,
        calls: &mut impl ProcessCalls,
        swept: &[IdentityObservation],
        (events, identities): (&[Event], &[EventIdentity]),
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        assert_eq!(events.len(), identities.len());
        assert!(events.len() <= EVENTS_PER_TICK_MAX);

        self.exited.clear();
        for event in events {
            if let Event::Exit {
                pid, last: Ok(_), ..
            } = event
            {
                push_without_growing(&mut self.exited, *pid);
            }
        }
        self.exited.sort_unstable();
        for start in starts_of(events, identities) {
            push_without_growing(&mut self.known, start);
        }
        self.known.sort_unstable_by_key(|known| known.pid);

        self.members.clear();
        self.known_next.clear();
        for observation in swept {
            self.update_swept(calls, observation)?;
        }
        self.update_unswept(calls, swept)?;
        std::mem::swap(&mut self.known, &mut self.known_next);

        self.update_leaders(calls, dictionary);
        std::mem::swap(&mut self.leaders, &mut self.leaders_next);
        Ok(())
    }

    /// Adds the process of `observation` to its coalition's members.
    fn update_swept(
        &mut self,
        calls: &mut impl ProcessCalls,
        observation: &IdentityObservation,
    ) -> io::Result<()> {
        let read = match observation.usage {
            UsageAvailability::Measured => true,
            UsageAvailability::Refused => false,
            UsageAvailability::Gone | UsageAvailability::NotApplicable => return Ok(()),
        };
        let pid = observation.pid;
        let creation = observation.creation().copied();
        let known = known_of(&self.known, pid, creation);
        let coalition = match known {
            Some(known) if known.creation == creation => Some(known.coalition),
            // An exec changes the creation, and macOS no longer answers for a process gone since.
            _ => calls.coalition(pid)?.or(known.map(|known| known.coalition)),
        };
        let Some(coalition) = coalition else {
            return Ok(());
        };

        push_without_growing(
            &mut self.known_next,
            Known {
                pid,
                creation,
                coalition,
                started: false,
            },
        );
        push_without_growing(
            &mut self.members,
            Member {
                coalition,
                pid,
                creation,
                read,
            },
        );
        Ok(())
    }

    /// Adds each process that ran since the tick before and that `swept` lacks, since its
    /// coalition's totals of the tick hold what it used, and each that exited with its usage
    /// read, whose pid `swept` can give another process. The next tick counts a process this one
    /// saw start and did not read from its start, so one macOS lets it read counts as read now.
    fn update_unswept(
        &mut self,
        calls: &mut impl ProcessCalls,
        swept: &[IdentityObservation],
    ) -> io::Result<()> {
        for known in &self.known {
            let exited = self.exited.binary_search(&known.pid).is_ok();
            let alive = is_alive(swept, known);
            let started = known.started && !alive;
            let read = exited || (started && calls.readable(known.pid)?);
            if read || !alive {
                push_without_growing(
                    &mut self.members,
                    Member {
                        coalition: known.coalition,
                        pid: known.pid,
                        creation: known.creation,
                        read,
                    },
                );
            }
            if started {
                push_without_growing(
                    &mut self.known_next,
                    Known {
                        started: false,
                        ..*known
                    },
                );
            }
        }
        Ok(())
    }

    /// Fills the next leaders from the members, asking for a path only where another process,
    /// or another program of it, led the coalition in the tick before.
    fn update_leaders(
        &mut self,
        calls: &mut impl ProcessCalls,
        dictionary: &mut dyn ProgramDictionary,
    ) {
        // A process gives its age where macOS gives its creation, and leads only then.
        self.members.sort_unstable_by_key(|member| {
            let age = member.creation.map_or(u64::MAX, |id| id.unique_id);
            (member.coalition, age)
        });
        self.leaders_next.clear();
        for members in self.members.chunk_by(|a, b| a.coalition == b.coalition) {
            let Member {
                coalition,
                pid,
                creation: Some(creation),
                ..
            } = members[0]
            else {
                continue;
            };
            if members.iter().any(|member| member.read) {
                continue;
            }
            let program = match leader_of(&self.leaders, coalition) {
                Some(leader) if leader.creation == creation => Some(leader.program),
                _ => program_read(calls, (pid, creation), &mut self.scratch, dictionary),
            };
            // One without a program asks again at the next tick.
            if let Some(program) = program {
                push_without_growing(
                    &mut self.leaders_next,
                    Leader {
                        coalition,
                        creation,
                        program,
                    },
                );
            }
        }
    }
}

/// The processes `events` saw start, each in a coalition macOS gave.
fn starts_of(events: &[Event], identities: &[EventIdentity]) -> impl Iterator<Item = Known> {
    events
        .iter()
        .zip(identities)
        .filter_map(|(event, identity)| match event {
            Event::Start {
                pid,
                coalition: Some(coalition),
            } => Some(Known {
                pid: *pid,
                creation: creation_of(identity),
                coalition: *coalition,
                started: true,
            }),
            _ => None,
        })
}

fn creation_of(identity: &EventIdentity) -> Option<ProcessCreation> {
    match identity.creation {
        EventCreation::Program(ProcessIdentity::Measured { creation, .. }, _) => Some(creation),
        EventCreation::Program(ProcessIdentity::Unavailable { creation, .. }, _) => creation,
        EventCreation::NotApplicable | EventCreation::Exit(_) => None,
    }
}

/// The observation of `pid` in `swept`, whose rows a sweep keeps in order of pid.
fn observation_of(swept: &[IdentityObservation], pid: i32) -> Option<&IdentityObservation> {
    let index = swept.binary_search_by_key(&pid, |observation| observation.pid);
    index.ok().map(|index| &swept[index])
}

/// Whether `swept` met `known`, which an exec leaves the same process, before it was gone.
fn is_alive(swept: &[IdentityObservation], known: &Known) -> bool {
    observation_of(swept, known.pid).is_some_and(|observation| {
        observation.usage != UsageAvailability::Gone
            && observation.creation().map(unique_id) == known.creation.as_ref().map(unique_id)
    })
}

/// The process `creation` names at `pid` among `known`, sorted by pid, whatever it runs now.
fn known_of(known: &[Known], pid: i32, creation: Option<ProcessCreation>) -> Option<&Known> {
    let creation = creation?;
    let first = known.partition_point(|known| known.pid < pid);
    known[first..]
        .iter()
        .take_while(|known| known.pid == pid)
        .find(|known| known.creation.as_ref().map(unique_id) == Some(creation.unique_id))
}

fn unique_id(creation: &ProcessCreation) -> u64 {
    creation.unique_id
}

fn leader_of(leaders: &[Leader], coalition: u64) -> Option<&Leader> {
    let index = leaders.binary_search_by_key(&coalition, |leader| leader.coalition);
    index.ok().map(|index| &leaders[index])
}

/// The program of the process `creation` names at `pid`, none where macOS gives no path, where
/// another process or program took the pid, or where `dictionary` has no room, and so the
/// coalition's totals count for no App.
fn program_read(
    calls: &mut impl ProcessCalls,
    (pid, creation): (i32, ProcessCreation),
    scratch: &mut [u8; 4096],
    dictionary: &mut dyn ProgramDictionary,
) -> Option<ProgramReference> {
    let mut program = None;
    if pid == KERNEL_PID {
        dictionary.intern_program(&KERNEL, &mut program).ok()?;
        return program;
    }
    let length = calls.path(pid, scratch)?;
    // Read after the path, so the path is of the program the sweep met.
    if calls.creation(pid) != Some(creation) {
        return None;
    }
    let mut bytes = None;
    split_program(&scratch[..length], &mut bytes).ok()?;
    dictionary.intern_program(&bytes?, &mut program).ok()?;
    program
}

struct Native;

impl ProcessCalls for Native {
    fn coalition(&mut self, pid: i32) -> io::Result<Option<u64>> {
        coalition_of(pid)
    }

    fn readable(&mut self, pid: i32) -> io::Result<bool> {
        processes::usage_readable(pid)
    }

    fn creation(&mut self, pid: i32) -> Option<ProcessCreation> {
        let mut creation = Err(CreationError::NotRead);
        programs::read_creation(pid, false, &mut creation);
        creation.ok()
    }

    fn path(&mut self, pid: i32, scratch: &mut [u8; 4096]) -> Option<usize> {
        programs::read_path(pid, scratch).ok()
    }
}

#[cfg(test)]
mod tests;
