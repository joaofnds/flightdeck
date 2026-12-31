use std::io;

use crate::clock::Timebase;
use crate::identity::{
    IdentityAvailability, IdentityObservation, IdentityUnavailable, ProcessCreation,
    ProcessIdentity, ProgramReference, UsageAvailability,
};
use crate::processes::{self, Process, Unreadable};
use crate::programs::ProgramDictionary;
use crate::push_without_growing;

use super::acquisition::acquire_seen;
use super::{Acquisition, Parent, PathError, Sighting, Turn, acquire, split_program};

mod availability;
use availability::failure_reason;

pub struct Sweep {
    observations: Vec<IdentityObservation>,
    parents: Vec<Option<Parent>>,
    /// The programs the last sweep named, in order of pid.
    known: Vec<Known>,
    /// Those this sweep names, which the next one knows.
    named: Vec<Known>,
    /// The sweeps begun.
    begun: u64,
    scratch: [u8; 4096],
    diagnostics: Diagnostics,
}

/// The program one sweep named a process by.
#[derive(Clone, Copy)]
struct Known {
    pid: i32,
    creation: ProcessCreation,
    program: ProgramReference,
    /// When a sweep reads the path again.
    turn: Turn,
    /// Whether an earlier sweep read a path under the same PID version. A path read in the middle
    /// of an exec can be that of the program before, and the next sweep reads the right one.
    read_twice: bool,
}

impl Known {
    /// Whether the process `acquired` still runs this program. The same creation says so, whether
    /// this sweep asked for no path or macOS gave none, as for a program whose file was deleted.
    fn stands(&self, acquired: &Acquisition) -> bool {
        let unread = acquired.known || matches!(acquired.path, Some(Err(PathError::Gone(_))));

        self.read_twice && unread && acquired.stable_creation() == Some(self.creation)
    }
}

/// What the last sweep knew of a process, which holds while its creation is the same.
#[derive(Clone, Copy)]
struct Last<'a> {
    creation: Option<ProcessCreation>,
    reading: Option<&'a Process>,
}

#[derive(Default)]
/// Counts describe the last sweep; raw failures use fixed caller-owned storage.
pub struct Diagnostics {
    pub measured: u64,
    pub refused: u64,
    pub gone: u64,
    pub unsupported: u64,
    pub changed: u64,
    pub invalid: u64,
    pub exhausted: u64,
    /// Attempts to read a path without a readiness witness, including skipped checks after
    /// an unavailable opening identity. The raw failure distinguishes `NotRead`.
    pub readiness_unavailable: u64,
    /// Each unexpected creation or path syscall, rather than the number of affected PIDs.
    pub unexpected_syscalls: u64,
    pub last_failure: Option<Failure>,
}

pub struct Failure {
    pub pid: i32,
    pub acquired: Acquisition,
    pub dictionary: Option<IdentityAvailability>,
}

impl Sweep {
    #[must_use]
    pub fn new(process_limit: usize) -> Self {
        assert!(process_limit > 0);

        Self {
            observations: Vec::with_capacity(process_limit),
            parents: Vec::with_capacity(process_limit),
            known: Vec::with_capacity(process_limit),
            named: Vec::with_capacity(process_limit),
            begun: 0,
            scratch: [0; 4096],
            diagnostics: Diagnostics::default(),
        }
    }

    pub fn run(
        &mut self,
        timebase: Timebase,
        numeric: &mut processes::Sweep,
        pids: &mut Vec<i32>,
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        self.begin(numeric, pids);
        self.run_chunk(timebase, numeric, pids, dictionary)?;
        self.end(numeric, pids);
        Ok(())
    }

    /// Sorts `pids`, drops its repeats and clears the last sweep, so `run_chunk` can read
    /// `pids` a chunk at a time, in order, before `end` checks the sweep read them all.
    pub(crate) fn begin(&mut self, numeric: &mut processes::Sweep, pids: &mut Vec<i32>) {
        assert!(pids.len() <= self.observations.capacity());
        assert!(pids.len() <= self.parents.capacity());
        assert!(pids.len() <= numeric.readings.capacity());

        pids.sort_unstable();
        pids.dedup();

        self.clear();
        std::mem::swap(&mut self.known, &mut self.named);
        self.named.clear();
        self.begun += 1;
        numeric.begin();
    }

    /// The turn of the last sweep begun.
    pub(crate) fn turn(&self) -> Turn {
        Turn::at(self.begun)
    }

    /// The programs a dictionary must keep past its reclaim, since the next sweep names a process
    /// by one without reading its path.
    pub(crate) fn retained_programs(&self) -> impl Iterator<Item = u32> + '_ {
        self.named.iter().map(|named| named.program.number())
    }

    /// Has the next sweep read the program of every process, for a dictionary that lasts one tick.
    pub(crate) fn forget_programs(&mut self) {
        self.known.clear();
        self.named.clear();
    }

    /// Reads `pids`, a chunk of those `begin` sorted, each past every pid read since.
    pub(crate) fn run_chunk(
        &mut self,
        timebase: Timebase,
        numeric: &mut processes::Sweep,
        pids: &[i32],
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        self.run_with(numeric, pids, dictionary, |pid, last, scratch, output| {
            let mut reading = None;
            acquire(pid, false, last.creation, scratch, output, |same| {
                let last = last.reading.filter(|_| same);
                reading = Some(processes::read_since(timebase, pid, last));
            });

            match reading {
                Some(reading) => reading,
                None => unreachable!("acquire always reads numeric data"),
            }
        })
    }

    /// Checks that the chunks since `begin` read each of `pids` once.
    pub(crate) fn end(&self, numeric: &processes::Sweep, pids: &[i32]) {
        assert_eq!(self.observations.len(), pids.len());
        assert_eq!(self.parents.len(), pids.len());
        assert_eq!(self.diagnostics.count(), crate::u64_from_usize(pids.len()));
        assert_eq!(
            numeric.readings.len() + crate::usize_from_u32(numeric.refused + numeric.gone),
            pids.len()
        );
    }

    /// Acquires at discovery, before the caller loses the readable process path. A process already
    /// `seen` there needs one identity read fewer.
    pub(crate) fn capture(
        &mut self,
        observation: &mut IdentityObservation,
        seen: Option<Sighting>,
        dictionary: &mut dyn ProgramDictionary,
        mut reading: impl FnMut(),
    ) -> Option<Parent> {
        let pid = observation.pid;
        let scratch = &mut self.scratch;
        let mut acquired = Acquisition::EMPTY;
        match seen {
            Some(seen) => acquire_seen(pid, seen, scratch, &mut acquired, |_| reading()),
            None => acquire(pid, false, None, scratch, &mut acquired, |_| reading()),
        }

        self.diagnostics.readiness_unavailable += u64::from(acquired.readiness.is_err());
        let parent = acquired.parent;
        self.observe(observation, &mut acquired, None, dictionary);

        parent
    }

    fn run_with(
        &mut self,
        numeric: &mut processes::Sweep,
        pids: &[i32],
        dictionary: &mut dyn ProgramDictionary,
        mut read: impl FnMut(
            i32,
            Last<'_>,
            &mut [u8; 4096],
            &mut Acquisition,
        ) -> io::Result<Result<Process, Unreadable>>,
    ) -> io::Result<()> {
        assert!(self.observations.len() + pids.len() <= self.observations.capacity());
        assert!(self.observations.len() + pids.len() <= self.parents.capacity());

        let turn = self.turn();
        for &pid in pids {
            // Rows stay sorted by pid, one a pid, for readers that search them.
            if let Some(last) = self.observations.last() {
                assert!(last.pid < pid);
            }
            let last = self.known_of(pid);
            let kept = last.filter(|last| last.read_twice && last.turn != turn);
            let mut acquired = Acquisition::EMPTY;
            let last_read = Last {
                creation: kept.map(|kept| kept.creation),
                reading: kept.and_then(|_| numeric.last_of(pid)),
            };
            let reading = read(pid, last_read, &mut self.scratch, &mut acquired)?;
            if !acquired.known {
                self.diagnostics.readiness_unavailable += u64::from(acquired.readiness.is_err());
            }
            let usage = match &reading {
                Ok(_) => UsageAvailability::Measured,
                Err(Unreadable::Refused) => UsageAvailability::Refused,
                Err(Unreadable::Gone) => UsageAvailability::Gone,
            };

            numeric.push_reading(pid, reading);

            let mut observation = IdentityObservation {
                pid,
                usage,
                ..IdentityObservation::EMPTY
            };
            push_without_growing(&mut self.parents, acquired.parent);
            let kept = last.filter(|last| last.stands(&acquired));
            let read_again = self.observe(&mut observation, &mut acquired, kept, dictionary);
            if let Some(read_again) = read_again {
                self.name(&observation, read_again, last);
            }
            push_without_growing(&mut self.observations, observation);
        }

        let observed = self.observations.len();
        assert_eq!(self.parents.len(), observed);
        assert_eq!(self.diagnostics.count(), crate::u64_from_usize(observed));
        assert_eq!(
            numeric.readings.len() + crate::usize_from_u32(numeric.refused + numeric.gone),
            observed
        );

        Ok(())
    }

    /// The program the last sweep named the process of `pid` by.
    fn known_of(&self, pid: i32) -> Option<Known> {
        let row = self.known.binary_search_by_key(&pid, |known| known.pid);
        row.ok().map(|row| self.known[row])
    }

    /// Has the next sweep know the program of `observation`, which the last one knew as `last`,
    /// and which is read again at `turn`.
    fn name(&mut self, observation: &IdentityObservation, turn: Turn, last: Option<Known>) {
        let ProcessIdentity::Measured { creation, program } = observation.identity else {
            unreachable!("a program has a turn only where it was named");
        };
        let named = Known {
            pid: observation.pid,
            creation,
            program,
            turn,
            read_twice: last.is_some_and(|last| last.creation == creation),
        };
        push_without_growing(&mut self.named, named);
    }

    /// Fills `observation` from what was `acquired`, with the program `kept` where the process
    /// still runs the one the last sweep named. Gives the turn of the program it named the process
    /// by.
    fn observe(
        &mut self,
        observation: &mut IdentityObservation,
        acquired: &mut Acquisition,
        kept: Option<Known>,
        dictionary: &mut dyn ProgramDictionary,
    ) -> Option<Turn> {
        let creation = acquired.stable_creation();
        if let (Some(creation), Some(Known { program, turn, .. })) = (creation, kept) {
            self.diagnostics.measured += 1;
            observation.identity = ProcessIdentity::Measured { creation, program };
            return Some(turn);
        }

        let mut refusal = None;
        if acquired.candidate {
            assert!(creation.is_some());
            let Some(Ok(length)) = acquired.path else {
                unreachable!("a candidate has a validated path");
            };

            let mut program = None;
            match split_program(&self.scratch[..length], &mut program) {
                Ok(()) => {
                    let Some(bytes) = program else {
                        unreachable!("a split path supplies its program");
                    };

                    let mut reference = None;
                    match dictionary.intern_program(&bytes, &mut reference) {
                        Ok(()) => {
                            self.diagnostics.measured += 1;
                            observation.identity = ProcessIdentity::Measured {
                                creation: match creation {
                                    Some(creation) => creation,
                                    None => unreachable!("a candidate has a stable creation"),
                                },
                                program: match reference {
                                    Some(reference) => reference,
                                    None => unreachable!("intern supplies its reference"),
                                },
                            };
                            return Some(Turn::of(&bytes));
                        }
                        Err(reason) => refusal = Some(reason),
                    }
                }
                Err(error) => acquired.path = Some(Err(error)),
            }
        }

        let reason = match refusal {
            Some(reason) => availability::dictionary_reason(reason),
            None => failure_reason(acquired),
        };
        self.diagnostics
            .record(observation.pid, acquired, refusal, reason);

        observation.identity = ProcessIdentity::Unavailable { creation, reason };
        None
    }

    pub(crate) fn clear(&mut self) {
        self.observations.clear();
        self.parents.clear();
        self.diagnostics = Diagnostics::default();
    }

    #[must_use]
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }

    #[must_use]
    pub fn observations(&self) -> &[IdentityObservation] {
        &self.observations
    }

    #[must_use]
    pub fn parents(&self) -> &[Option<Parent>] {
        &self.parents
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        self.observations.capacity()
    }
}

#[cfg(test)]
mod tests;

impl Diagnostics {
    fn count(&self) -> u64 {
        self.measured
            + self.refused
            + self.gone
            + self.unsupported
            + self.changed
            + self.invalid
            + self.exhausted
    }

    fn record(
        &mut self,
        pid: i32,
        acquired: &mut Acquisition,
        dictionary: Option<IdentityAvailability>,
        reason: IdentityUnavailable,
    ) {
        match reason {
            IdentityUnavailable::Refused => self.refused += 1,
            IdentityUnavailable::Gone => self.gone += 1,
            IdentityUnavailable::Unsupported => self.unsupported += 1,
            IdentityUnavailable::Changed => self.changed += 1,
            IdentityUnavailable::Invalid => self.invalid += 1,
            IdentityUnavailable::Exhausted => self.exhausted += 1,
        }

        self.unexpected_syscalls += availability::unexpected_syscalls(acquired);

        self.last_failure = Some(Failure {
            pid,
            acquired: std::mem::replace(acquired, Acquisition::EMPTY),
            dictionary,
        });
    }
}
