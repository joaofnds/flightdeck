//! Keep the processes of a search that used the most CPU time, in memory no recording can grow.
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::rc::Rc;

use super::{Candidate, Candidates, Group, MEMBERS_MAX, Matches, Member};
use crate::Refusal;
use crate::bounds::{NAME_BYTES_MAX, PROCESS_ROWS_MAX, PROGRAM_TEXT_BYTES_MAX, PROGRAMS_MAX};
use crate::open_file::{DecodedProcess, FileProcess, OpenTables};
use crate::second::{Attribution, FOOTPRINT_BYTES, ProcessIdentity, SYSTEM_NS, Tick, USER_NS};

#[cfg(test)]
mod tests;

/// The processes of a search, each with what the files read so far say of it.
pub(super) struct Ranking {
    /// The PID searched for, whose processes come before every other.
    pid: Option<i32>,
    /// Keep every match in the last sample until another sample replaces it.
    processes: BTreeMap<Key, Ranked>,
    /// The best remaining matches, including jobs named only by events.
    others: BTreeMap<Key, Ranked>,
    truncated: bool,
    unidentified: bool,
}

/// A boot, a process of it by its kernel ID, and the program it ran, which an exec changes
/// while the process goes on.
type Key = (u128, u64, Rc<Group>);

struct Ranked {
    identity: ProcessIdentity,
    observed: Observed,
}

/// What some seconds of the search say of one process.
#[derive(Clone, Copy)]
pub(super) struct Observed {
    first_second: u64,
    last_second: u64,
    cpu_ns: Option<u64>,
    memory_bytes: Option<u64>,
    /// Only a start or an exec has named it so far, whose identity a sample or an exit replaces.
    image_started: bool,
}

/// The most processes of one file the ranking takes in, more than macOS runs at once. The first
/// seconds of a file name every process running, so those left out are the newest of a minute
/// that started thousands.
const FILE_PROCESSES_MAX: usize = 16_384;
const _: () = assert!(FILE_PROCESSES_MAX > 12_000);

/// The heap a ranking takes beside the decoded file. A map's nodes stand at least half full, and
/// the processes of two files are held while one follows the other.
pub(in super::super) const RANKING_BYTES_MAX: usize = PROCESS_ROWS_MAX
    * size_of::<Option<Observed>>()
    + 2 * 2 * (FILE_PROCESSES_MAX + MEMBERS_MAX) * size_of::<(Key, Ranked)>()
    + 2 * (PROGRAM_TEXT_BYTES_MAX + PROGRAMS_MAX * (size_of::<Candidate>() + size_of::<Group>()))
    + MEMBERS_MAX * 2 * NAME_BYTES_MAX;

impl Ranking {
    pub(super) fn new(pid: Option<i32>) -> Self {
        Self {
            pid,
            processes: BTreeMap::new(),
            others: BTreeMap::new(),
            truncated: false,
            unidentified: false,
        }
    }

    /// A journal page can extend what we know of a process. Only a later
    /// sample can establish that a previously sampled process has ended.
    pub(super) fn file_add(
        &mut self,
        tables: &OpenTables,
        candidates: &Candidates,
        observed: &[Option<Observed>],
        sample: bool,
    ) -> Result<(), Refusal> {
        assert_eq!(tables.processes.len(), observed.len());
        let searched = self.pid;
        let processes = |exact: bool| {
            let processes = tables.processes.iter().zip(observed);
            processes.filter(move |(process, _)| (searched == Some(process.identity.pid)) == exact)
        };
        let mut named = BTreeMap::new();
        // The PID searched for goes first, so the bound on a file's processes never leaves it out.
        for (process, observed) in processes(true).chain(processes(false)) {
            if let Some(observed) = observed
                && let Some(group) = self.file_add_group(process, candidates)
            {
                let key = (tables.boot, process.identity.unique_id, group);
                if !sample && let Some(live) = self.processes.get_mut(&key) {
                    live.add(process.identity, observed)?;
                } else {
                    self.file_add_process(&mut named, key, process.identity, observed)?;
                }
            }
        }
        if sample {
            std::mem::swap(&mut self.processes, &mut named);
        }
        self.others.append(&mut named);
        if self.others.len() > MEMBERS_MAX {
            let others = std::mem::take(&mut self.others);
            self.others = self.busiest(others).into_iter().collect();
        }
        Ok(())
    }

    /// The group of `process` where the search wants it, by its name or its PID.
    fn file_add_group(
        &mut self,
        process: &FileProcess,
        candidates: &Candidates,
    ) -> Option<Rc<Group>> {
        let (group, name_matches) = candidates.of(process.program).as_ref()?;
        if !name_matches && self.pid != Some(process.identity.pid) {
            return None;
        }
        if process.identity.unique_id == 0 {
            self.unidentified = true;
            return None;
        }
        Some(Rc::clone(group))
    }

    fn file_add_process(
        &mut self,
        named: &mut BTreeMap<Key, Ranked>,
        key: Key,
        identity: ProcessIdentity,
        observed: &Observed,
    ) -> Result<(), Refusal> {
        // A file has two entries for a process that ran the same program again.
        let before = named
            .remove(&key)
            .or_else(|| self.processes.remove(&key))
            .or_else(|| self.others.remove(&key));
        let ranked = match before {
            Some(mut ranked) => {
                ranked.add(identity, observed)?;
                ranked
            }
            None => Ranked {
                identity,
                observed: *observed,
            },
        };
        if named.len() < FILE_PROCESSES_MAX {
            named.insert(key, ranked);
        } else {
            self.truncated = true;
        }
        Ok(())
    }

    /// The processes to list of `processes`: the PID searched for, then those that used the most
    /// CPU time, then those whose CPU time no reading gave.
    fn busiest(&mut self, processes: BTreeMap<Key, Ranked>) -> Vec<(Key, Ranked)> {
        self.truncated |= processes.len() > MEMBERS_MAX;
        let mut processes: Vec<_> = processes.into_iter().collect();
        processes.sort_by_key(|(_, ranked)| {
            let exact = self.pid == Some(ranked.identity.pid);
            (!exact, Reverse(ranked.observed.cpu_ns))
        });
        processes.truncate(MEMBERS_MAX);
        processes
    }

    pub(super) fn finish(mut self, first_stamp: Option<u64>) -> Matches {
        self.processes.append(&mut self.others);
        let processes = std::mem::take(&mut self.processes);
        let members = self.busiest(processes).into_iter();
        let members = members.map(|((boot, _, group), Ranked { identity, observed })| Member {
            group: Rc::unwrap_or_clone(group),
            boot,
            identity,
            seen: observed.first_second..=observed.last_second,
            cpu_ns: observed.cpu_ns,
            memory_bytes: observed.memory_bytes,
        });
        Matches {
            members: members.collect(),
            truncated: self.truncated,
            unidentified: self.unidentified,
            first_stamp,
        }
    }
}

impl Ranked {
    fn add(&mut self, identity: ProcessIdentity, observed: &Observed) -> Result<(), Refusal> {
        if self.observed.image_started && !observed.image_started {
            self.identity = identity;
        }
        self.observed.add(observed)
    }
}

impl Observed {
    pub(super) fn named(wall_second: u64, image_started: bool) -> Self {
        Self {
            first_second: wall_second,
            last_second: wall_second,
            cpu_ns: None,
            memory_bytes: None,
            image_started,
        }
    }

    /// What the row `row` read at `tick` says of its process.
    pub(super) fn sampled(
        row: &DecodedProcess,
        tick: &Tick,
        wall_second: u64,
    ) -> Result<Self, Refusal> {
        let usage = &row.usage;
        // A change needs the tick before it, and one across an exec belongs in part to the program
        // the process ran before.
        let cpu = tick.elapsed_ns.is_some()
            && row.attribution != Attribution::WithheldAcrossExec
            && usage.has(USER_NS)
            && usage.has(SYSTEM_NS);
        let cpu_ns = if cpu {
            let changes = usage.values[USER_NS].checked_add(usage.values[SYSTEM_NS]);
            Some(reading(changes.ok_or(Refusal)?)?)
        } else {
            None
        };
        let memory_bytes = usage.memory_bytes(FOOTPRINT_BYTES);
        let memory_bytes = memory_bytes.map(reading).transpose()?;
        Ok(Self {
            cpu_ns,
            memory_bytes,
            ..Self::named(wall_second, false)
        })
    }

    /// Adds these seconds to those `observed` holds of the same process.
    pub(super) fn add_to(self, observed: &mut Option<Self>) -> Result<(), Refusal> {
        if let Some(observed) = observed {
            observed.add(&self)
        } else {
            *observed = Some(self);
            Ok(())
        }
    }

    fn add(&mut self, other: &Self) -> Result<(), Refusal> {
        self.cpu_ns = match (self.cpu_ns, other.cpu_ns) {
            (Some(own), Some(other)) => Some(own.checked_add(other).ok_or(Refusal)?),
            (own, other) => own.or(other),
        };
        self.memory_bytes = self.memory_bytes.max(other.memory_bytes);
        self.first_second = self.first_second.min(other.first_second);
        self.last_second = self.last_second.max(other.last_second);
        self.image_started &= other.image_started;
        Ok(())
    }
}

/// A counter's change or a size, which no Mac gives below zero.
fn reading(value: i64) -> Result<u64, Refusal> {
    u64::try_from(value).or(Err(Refusal))
}
