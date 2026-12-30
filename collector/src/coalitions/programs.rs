//! The program of each coalition that gave a tick no process row with a reading. macOS refuses
//! the usage of another user's process and still gives its coalition's totals, which a reader
//! counts for the App of the program named here. A coalition with a process the tick read has
//! none, since that process's row already counts part of its totals.
//!
//! It also gives the program that started each process: that of the first process of its
//! coalition, which macOS puts an App and everything it starts in, however many programs lie
//! between them.
use std::io;

use super::coalition_of;
use crate::identity::{
    IdentityObservation, ProcessCreation, ProcessIdentity, ProgramBytes, ProgramReference,
    UsageAvailability,
};
use crate::programs::{self, CreationError, ProgramDictionary, Turn, split_program};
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
    /// The creation each process of the tick's exits had last, by unique id.
    exits: Vec<ProcessCreation>,
    /// Each process that ran since the tick before, by coalition and then by age.
    members: Vec<Member>,
    /// The coalitions the last tick named, by id.
    leaders: Vec<Leader>,
    leaders_next: Vec<Leader>,
    /// The first process of each coalition the last tick met a process of, by id.
    founders: Vec<Founder>,
    founders_next: Vec<Founder>,
    /// The program that started each process the last tick met, by pid and then by unique id.
    starters: Vec<Started>,
    scratch: [u8; 4096],
}

#[derive(Clone, Copy)]
struct Known {
    pid: i32,
    creation: Option<ProcessCreation>,
    coalition: u64,
}

#[derive(Clone, Copy)]
struct Member {
    coalition: u64,
    pid: i32,
    creation: Option<ProcessCreation>,
    /// Whether the tick read the process's usage, alive or as it exited.
    read: bool,
    /// Whether the tick met the process, rather than its end.
    live: bool,
}

/// The oldest process of a coalition, whose program names it.
#[derive(Clone, Copy)]
struct Leader {
    coalition: u64,
    creation: ProcessCreation,
    program: ProgramReference,
    /// When a tick reads its path again.
    turn: Turn,
}

/// The first process of a coalition, which keeps its place once it is gone.
#[derive(Clone, Copy)]
struct Founder {
    coalition: u64,
    pid: i32,
    creation: ProcessCreation,
    /// None while its path is not read, and for good once it is gone unread, so that nothing it
    /// started takes its place.
    program: Option<ProgramReference>,
}

/// The program that started a process.
#[derive(Clone, Copy)]
struct Started {
    pid: i32,
    unique_id: u64,
    program: ProgramReference,
}

/// What this reads of a process whose usage macOS may refuse.
pub(crate) trait ProcessCalls {
    fn coalition(&mut self, pid: i32) -> io::Result<Option<u64>>;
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
            exits: Vec::with_capacity(EVENTS_PER_TICK_MAX),
            members: Vec::with_capacity(members),
            leaders: Vec::with_capacity(members),
            leaders_next: Vec::with_capacity(members),
            founders: Vec::with_capacity(members),
            founders_next: Vec::with_capacity(members),
            starters: Vec::with_capacity(members),
            scratch: [0; 4096],
        }
    }

    /// Forgets the programs named so far, for a dictionary that lasts one tick.
    pub(crate) fn clear(&mut self) {
        self.leaders.clear();
        self.founders.clear();
        self.starters.clear();
    }

    /// The programs a dictionary must keep past its reclaim, since the next tick names a coalition
    /// by one without reading its path, and the process that ran one may be gone.
    pub(crate) fn retained_programs(&self) -> impl Iterator<Item = u32> + '_ {
        let leaders = self.leaders.iter().map(|leader| leader.program);
        let founders = self.founders.iter().filter_map(|founder| founder.program);
        leaders.chain(founders).map(ProgramReference::number)
    }

    /// The program that started the process of `pid` whose kernel ID is `unique_id`, none for one
    /// the last tick did not meet, or whose coalition's first process has no name.
    pub(crate) fn starter_of(&self, pid: i32, unique_id: u64) -> Option<ProgramReference> {
        let key = (pid, unique_id);
        let index =
            (self.starters).binary_search_by_key(&key, |started| (started.pid, started.unique_id));
        index.ok().map(|index| self.starters[index].program)
    }

    /// The program of `coalition` in the last tick.
    pub(crate) fn program_of(&self, coalition: u64) -> Option<ProgramReference> {
        leader_of(&self.leaders, coalition).map(|leader| leader.program)
    }

    /// The coalitions of which the last tick was refused a process, in order of id.
    pub(crate) fn coalitions_refused(&self) -> impl Iterator<Item = u64> + '_ {
        let coalitions = self.members.chunk_by(|a, b| a.coalition == b.coalition);
        coalitions
            .filter(|members| members.iter().any(|member| !member.read))
            .map(|members| members[0].coalition)
    }

    /// The processes of `coalition` the last tick met and was refused, by pid and creation.
    pub(crate) fn refused_of(
        &self,
        coalition: u64,
    ) -> impl Iterator<Item = (i32, ProcessCreation)> {
        let first = self
            .members
            .partition_point(|member| member.coalition < coalition);
        self.members[first..]
            .iter()
            .take_while(move |member| member.coalition == coalition)
            .filter(|member| member.live && !member.read)
            .filter_map(|member| Some((member.pid, member.creation?)))
    }

    /// Names the coalitions of the tick that swept `swept` in `turn` and drained `events` with
    /// their identities.
    pub(crate) fn update_with(
        &mut self,
        calls: &mut impl ProcessCalls,
        (swept, turn): (&[IdentityObservation], Turn),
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
        self.exits.clear();
        for identity in identities {
            if let EventCreation::Exit(exit) = &identity.creation
                && let Ok(creation) = exit.creation
            {
                push_without_growing(&mut self.exits, creation);
            }
        }
        self.exits.sort_unstable_by_key(unique_id);
        for start in starts_of(events, identities) {
            push_without_growing(&mut self.known, start);
        }
        self.known.sort_unstable_by_key(|known| known.pid);

        self.members.clear();
        self.known_next.clear();
        for observation in swept {
            self.update_swept(calls, observation)?;
        }
        self.update_ended(swept);
        for start in starts_of(events, identities) {
            if !is_alive(swept, &start) {
                push_without_growing(&mut self.known_next, start);
            }
        }
        std::mem::swap(&mut self.known, &mut self.known_next);

        self.update_leaders(calls, turn, dictionary);
        std::mem::swap(&mut self.leaders, &mut self.leaders_next);
        self.update_founders(calls, identities, dictionary);
        std::mem::swap(&mut self.founders, &mut self.founders_next);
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
            },
        );
        push_without_growing(
            &mut self.members,
            Member {
                coalition,
                pid,
                creation,
                read,
                live: true,
            },
        );
        Ok(())
    }

    /// Adds each process that ran since the tick before and that `swept` lacks, since its
    /// coalition's totals of the tick hold what it used, and each that exited with its usage
    /// read, whose pid `swept` can give another process.
    fn update_ended(&mut self, swept: &[IdentityObservation]) {
        for known in &self.known {
            let read = self.exited.binary_search(&known.pid).is_ok();
            if read || !is_alive(swept, known) {
                push_without_growing(
                    &mut self.members,
                    Member {
                        coalition: known.coalition,
                        pid: known.pid,
                        creation: known.creation,
                        read,
                        live: false,
                    },
                );
            }
        }
    }

    /// Fills the next leaders from the members, asking for a path only where another process,
    /// or another program of it, led the coalition in the tick before, or in the path's `turn`.
    fn update_leaders(
        &mut self,
        calls: &mut impl ProcessCalls,
        turn: Turn,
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
            let last = leader_of(&self.leaders, coalition)
                .filter(|leader| leader.creation == creation)
                .map(|leader| (leader.program, leader.turn));
            let named = match last {
                Some((_, last_turn)) if last_turn != turn => last,
                // macOS gives no path of a program whose file was deleted, and it runs on.
                _ => program_read(calls, (pid, creation), &mut self.scratch, dictionary).or(last),
            };
            // One without a program asks again at the next tick.
            if let Some((program, turn)) = named {
                push_without_growing(
                    &mut self.leaders_next,
                    Leader {
                        coalition,
                        creation,
                        program,
                        turn,
                    },
                );
            }
        }
    }

    /// Fills the next founders and the starters from the members, which are sorted. A founder keeps
    /// its place after it exits, and what it started keeps running.
    fn update_founders(
        &mut self,
        calls: &mut impl ProcessCalls,
        identities: &[EventIdentity],
        dictionary: &mut dyn ProgramDictionary,
    ) {
        self.founders_next.clear();
        self.starters.clear();
        for members in self.members.chunk_by(|a, b| a.coalition == b.coalition) {
            let known = founder_of(&self.founders, members[0].coalition).copied();
            let Some(mut founder) = founder_met(known, &members[0]) else {
                continue;
            };
            // launchd starts most programs through another, so a founder that ran one since it was
            // named is named again.
            if let Some(last) = exit_of(&self.exits, founder.creation.unique_id)
                && *last != founder.creation
            {
                founder.creation = *last;
                founder.program = None;
            }
            if founder.program.is_none() {
                let leader = leader_of(&self.leaders, founder.coalition);
                let leader = leader.filter(|leader| leader.creation == founder.creation);
                founder.program = leader
                    .map(|leader| leader.program)
                    .or_else(|| program_noticed(identities, founder.creation))
                    .or_else(|| {
                        let process = (founder.pid, founder.creation);
                        let read = program_read(calls, process, &mut self.scratch, dictionary);
                        read.map(|(program, _)| program)
                    });
            }
            push_without_growing(&mut self.founders_next, founder);

            let Some(program) = founder.program else {
                continue;
            };
            for member in members {
                if let Some(creation) = member.creation {
                    push_without_growing(
                        &mut self.starters,
                        Started {
                            pid: member.pid,
                            unique_id: creation.unique_id,
                            program,
                        },
                    );
                }
            }
        }
        self.starters
            .sort_unstable_by_key(|started| (started.pid, started.unique_id));
    }
}

/// The founder of the coalition whose oldest process of the tick is `oldest` and whose founder at
/// the tick before was `known`, none before macOS gives a creation of one of its processes. One
/// that ran another program since has none until it is named again.
fn founder_met(known: Option<Founder>, oldest: &Member) -> Option<Founder> {
    let Some(creation) = oldest.creation else {
        return known;
    };
    match known {
        Some(known) if known.creation == creation => Some(known),
        Some(known) if known.creation.unique_id < creation.unique_id => Some(known),
        _ => Some(Founder {
            coalition: oldest.coalition,
            pid: oldest.pid,
            creation,
            program: None,
        }),
    }
}

/// The creation the process of `unique_id` had as it exited, among `exits`, sorted by it.
fn exit_of(exits: &[ProcessCreation], unique_id: u64) -> Option<&ProcessCreation> {
    let index = exits.binary_search_by_key(&unique_id, |exit| exit.unique_id);
    index.ok().map(|index| &exits[index])
}

/// The program the process `creation` names ran as it started or ran another, none where no event
/// of the tick read it.
fn program_noticed(
    identities: &[EventIdentity],
    creation: ProcessCreation,
) -> Option<ProgramReference> {
    let mut noticed = identities.iter().map(|identity| &identity.creation);
    noticed.find_map(|noticed| match noticed {
        EventCreation::Program(
            ProcessIdentity::Measured {
                creation: read,
                program,
            },
            _,
        ) if *read == creation => Some(*program),
        _ => None,
    })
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

fn founder_of(founders: &[Founder], coalition: u64) -> Option<&Founder> {
    let index = founders.binary_search_by_key(&coalition, |founder| founder.coalition);
    index.ok().map(|index| &founders[index])
}

fn leader_of(leaders: &[Leader], coalition: u64) -> Option<&Leader> {
    let index = leaders.binary_search_by_key(&coalition, |leader| leader.coalition);
    index.ok().map(|index| &leaders[index])
}

/// The program of the process `creation` names at `pid` and the turn its path is read again in,
/// none where macOS gives no path, where another process or program took the pid, or where
/// `dictionary` has no room, and so the coalition's totals count for no App.
fn program_read(
    calls: &mut impl ProcessCalls,
    (pid, creation): (i32, ProcessCreation),
    scratch: &mut [u8; 4096],
    dictionary: &mut dyn ProgramDictionary,
) -> Option<(ProgramReference, Turn)> {
    let mut program = None;
    if pid == KERNEL_PID {
        dictionary.intern_program(&KERNEL, &mut program).ok()?;
        return Some((program?, Turn::of(&KERNEL)));
    }
    let length = calls.path(pid, scratch)?;
    // Read after the path, so the path is of the program the sweep met.
    if calls.creation(pid) != Some(creation) {
        return None;
    }
    let mut bytes = None;
    split_program(&scratch[..length], &mut bytes).ok()?;
    let bytes = bytes?;
    dictionary.intern_program(&bytes, &mut program).ok()?;
    Some((program?, Turn::of(&bytes)))
}

pub(crate) struct Native;

impl ProcessCalls for Native {
    fn coalition(&mut self, pid: i32) -> io::Result<Option<u64>> {
        coalition_of(pid)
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
