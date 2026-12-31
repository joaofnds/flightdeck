//! The readings of the processes that started lately, taken more often than a tick. A parent can
//! reap its child microseconds after the child exits, which leaves no final reading, and then the
//! last of these says what the child used. A compiler's processes work for a second or two on
//! several cores and end so, and without these readings up to four fifths of a second's CPU time
//! belonged to no process.
use std::io;

use super::{Event, EventCreation, EventObservation, ExitSource, SourcedUsage, acquire_usage};
use crate::clock::Timebase;
use crate::identity::{IdentityUnavailable, ProcessIdentity};
use crate::processes::{Unreadable, Usage};
use crate::push_without_growing;

/// The time between two beats. Readings are due only on a beat, so that those of many processes
/// share a wake, which costs more than a reading.
const BEAT_NS: u64 = 25_000_000;
/// The beats between two readings from which the ticks read a process as often.
const LAST_BEATS: u64 = 1_000_000_000 / BEAT_NS;
/// The processes read at each beat, on average, at most, which bounds what the readings cost
/// however many processes work at once.
const READS_PER_BEAT: usize = 16;
/// The most processes read this often at once. One found past them has the ticks' readings alone.
const YOUNG_MAX: usize = 512;
/// A process works where it used this part of a core or more since it was last read.
const WORKING_PART: u64 = 8;
/// The time between two readings of a working process is at least this part of its age, so what
/// it used after the last one stays a small part of what it used in all.
const AGE_PART: u64 = 50;

const _: () = assert!(BEAT_NS * LAST_BEATS == 1_000_000_000);
// The most processes at once are still read more often than the ticks read them.
const _: () = assert!(YOUNG_MAX.div_ceil(READS_PER_BEAT) == 32);
const _: () = assert!(32 < LAST_BEATS);

/// Every notice searches the pids and every wake the beats, so each stands in a list of its own
/// beside the processes, in the same order.
pub(super) struct Young {
    timebase: Timebase,
    /// The time between two beats in ticks of the clock.
    beat_ticks: u64,
    pids: Vec<i32>,
    /// The beat each process is due on.
    due: Vec<u64>,
    processes: Vec<Process>,
}

/// A process with the beats it was found and last read on.
struct Process {
    unique_id: u64,
    found: u64,
    read: u64,
    /// The CPU time of the last reading.
    used_ns: u64,
    /// None until the program it now runs is read.
    reading: Option<Reading>,
    /// Whether macOS no longer has it, so that only its exit is awaited.
    gone: bool,
}

#[derive(Clone, Copy)]
struct Reading {
    usage: Usage,
    source: ExitSource,
}

/// The beats to the next reading of a process found `age` beats ago that used `used_ns` in the
/// `since` beats since it was last read, one of `count` read so. None where the ticks read it as
/// often.
fn beats_to_next(age: u64, since: u64, used_ns: u64, count: usize) -> Option<u64> {
    assert!(since > 0);
    let working = used_ns >= since * BEAT_NS / WORKING_PART;
    let beats = if working { 1 } else { since * 2 };
    let beats = beats.max(age / AGE_PART).max(beats_for(count));

    (beats < LAST_BEATS).then_some(beats)
}

/// The fewest beats between two readings of each of `count` processes.
fn beats_for(count: usize) -> u64 {
    assert!(count <= YOUNG_MAX);
    let beats = u64::try_from(count.div_ceil(READS_PER_BEAT));
    let Ok(beats) = beats else {
        unreachable!("a count of processes fits in a u64");
    };
    beats.max(1)
}

impl Young {
    pub(super) fn new(timebase: Timebase) -> io::Result<Self> {
        Ok(Self {
            timebase,
            beat_ticks: timebase.ticks(BEAT_NS)?.max(1),
            pids: Vec::with_capacity(YOUNG_MAX),
            due: Vec::with_capacity(YOUNG_MAX),
            processes: Vec::with_capacity(YOUNG_MAX),
        })
    }

    /// Starts to read the process whose start or exec `observation` is, where macOS gave its
    /// creation and it is not read already. The program an exec starts can end as soon as one of a
    /// new process.
    pub(super) fn start(&mut self, observation: &EventObservation, now: u64) {
        assert!(!matches!(observation.event, Event::Exit { .. }));
        let EventCreation::Program(identity, _) = observation.identity.creation else {
            return;
        };
        let creation = match identity {
            ProcessIdentity::Measured { creation, .. }
            | ProcessIdentity::Unavailable {
                creation: Some(creation),
                ..
            } => creation,
            ProcessIdentity::Unavailable { creation: None, .. } => return,
        };
        let pid = observation.identity.pid;
        let mut read = self.pids.iter().zip(&self.processes);
        if read.any(|(known, process)| *known == pid && process.unique_id == creation.unique_id)
            || self.processes.len() == YOUNG_MAX
        {
            return;
        }

        let beat = now / self.beat_ticks; // floors to the beat before
        let wait = beats_for(self.processes.len());
        push_without_growing(&mut self.pids, pid);
        push_without_growing(&mut self.due, beat + wait);
        push_without_growing(
            &mut self.processes,
            Process {
                unique_id: creation.unique_id,
                found: beat,
                read: beat,
                used_ns: 0,
                reading: None,
                gone: false,
            },
        );
    }

    /// Forgets what the process of `pid` used before it ran another program, since its exit can
    /// come before a reading names the new one, and reads it as one found `now`, since a shell that
    /// rested can become a compiler.
    pub(super) fn exec(&mut self, pid: i32, now: u64) {
        let beat = now / self.beat_ticks; // floors to the beat before
        let wait = beats_for(self.processes.len());
        for (index, known) in self.pids.iter().enumerate() {
            let process = &mut self.processes[index];
            if *known == pid && !process.gone {
                process.reading = None;
                process.found = beat;
                process.read = beat;
                self.due[index] = beat + wait;
            }
        }
    }

    /// Stops reading the process whose exit `observation` is. Where macOS no longer had it before
    /// its final reading was whole, its last one takes the place. That one says whether the process
    /// still ran, as it did unless the reading came between its exit and the exit's notice.
    pub(super) fn exit(&mut self, observation: &mut EventObservation) {
        let Event::Exit { pid, last, .. } = &mut observation.event else {
            unreachable!("only an exit ends the readings of a process");
        };
        let EventCreation::Exit(source) = &mut observation.identity.creation else {
            unreachable!("an exit's identity is an exit's");
        };
        let watched = source.watched_unique_id;
        let ended = self.pids.iter().enumerate().position(|(index, known)| {
            *known == *pid && self.processes[index].is_watched_as(watched)
        });
        let Some(ended) = ended else {
            return;
        };

        let process = self.remove(ended);
        let reaped = matches!(last, Err(Unreadable::Gone))
            || source.creation == Err(IdentityUnavailable::Gone);
        if let Some(reading) = process.reading.filter(|_| reaped) {
            *last = Ok(reading.usage);
            *source = ExitSource {
                watched_unique_id: watched,
                ..reading.source
            };
        }
    }

    /// When the next reading is due, none where no process is young.
    pub(super) fn due(&self) -> Option<u64> {
        let due = self.due.iter().min()?;
        Some(due.saturating_mul(self.beat_ticks))
    }

    /// Takes the readings due by `now`.
    pub(super) fn read(&mut self, now: u64) -> io::Result<()> {
        let beat = now / self.beat_ticks; // floors to the beat before
        let count = self.processes.len();
        // From the last, since the last takes the place of one that is removed.
        for index in (0..count).rev() {
            if self.due[index] > beat {
                continue;
            }
            let process = &mut self.processes[index];
            let wait = if process.gone {
                None
            } else {
                let (read, _) = acquire_usage(self.timebase, self.pids[index], None)?;
                process.keep(read, beat, count)
            };
            if let Some(wait) = wait {
                self.due[index] = beat + wait;
            } else {
                self.remove(index);
            }
        }

        Ok(())
    }

    fn remove(&mut self, index: usize) -> Process {
        assert_eq!(self.pids.len(), self.processes.len());
        assert_eq!(self.due.len(), self.processes.len());
        self.pids.swap_remove(index);
        self.due.swap_remove(index);
        self.processes.swap_remove(index)
    }

    #[cfg(test)]
    pub(super) fn usage_of(&self, pid: i32) -> Option<Usage> {
        let index = self.pids.iter().position(|known| *known == pid)?;
        self.processes[index].reading.map(|reading| reading.usage)
    }
}

impl Process {
    /// Whether an exit watched as `watched` is this process's. One no watch confirmed can only end
    /// the readings of a process that has none.
    fn is_watched_as(&self, watched: Option<u64>) -> bool {
        watched.map_or(self.reading.is_none(), |id| id == self.unique_id)
    }

    /// Keeps `read`, taken on `beat` as one of `count`, where it is of this process, and gives the
    /// beats until the process is due again. None where it is to be read no more.
    fn keep(&mut self, read: SourcedUsage, beat: u64, count: usize) -> Option<u64> {
        assert!(!self.gone);
        let (usage, source) = read;
        // It ran another program meanwhile, or another process has its pid, which the next
        // reading tells apart.
        if source.creation == Err(IdentityUnavailable::Changed) {
            return Some(beats_for(count));
        }
        let same = source
            .creation
            .is_ok_and(|creation| creation.unique_id == self.unique_id);
        let usage = match usage {
            Ok(usage) if same => usage,
            Err(Unreadable::Refused) => return None,
            // Its exit's notice may still wait, and takes the last reading.
            Ok(_) | Err(Unreadable::Gone) => {
                self.gone = true;
                return Some(LAST_BEATS);
            }
        };

        let used_ns = usage.user_ns.saturating_add(usage.system_ns);
        let used_since_ns = used_ns.saturating_sub(self.used_ns);
        let next = beats_to_next(beat - self.found, beat - self.read, used_since_ns, count);
        self.used_ns = used_ns;
        self.read = beat;
        self.reading = Some(Reading { usage, source });
        next
    }
}

#[cfg(test)]
mod tests;
