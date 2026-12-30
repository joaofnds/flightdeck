//! The readings of the processes that started lately, taken more often than a tick. A parent can
//! reap its child microseconds after the child exits, which leaves no final reading, and then the
//! last of these says what the child used. A compiler's processes work for a second or two on
//! several cores and end so, and without these readings up to four fifths of a second's CPU time
//! belonged to no process.
use std::io;

use super::{Event, EventCreation, EventObservation, ExitSource, acquire_usage};
use crate::clock::Timebase;
use crate::identity::ProcessIdentity;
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

pub(super) struct Young {
    timebase: Timebase,
    /// The time between two beats in ticks of the clock.
    beat_ticks: u64,
    processes: Vec<Process>,
}

/// A process with the beats it was found and last read on, and the one it is due on.
struct Process {
    pid: i32,
    unique_id: u64,
    found: u64,
    read: u64,
    due: u64,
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
            beat_ticks: timebase.ticks(BEAT_NS)?,
            processes: Vec::with_capacity(YOUNG_MAX),
        })
    }

    /// Starts to read the process whose start `observation` is, where macOS gave its creation.
    pub(super) fn start(&mut self, observation: &EventObservation, now: u64) {
        assert!(matches!(observation.event, Event::Start { .. }));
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
        if self.processes.len() == YOUNG_MAX {
            return;
        }
        let beat = now / self.beat_ticks; // floors to the beat before
        let wait = beats_for(self.processes.len());
        push_without_growing(
            &mut self.processes,
            Process {
                pid: observation.identity.pid,
                unique_id: creation.unique_id,
                found: beat,
                read: beat,
                due: beat + wait,
                used_ns: 0,
                reading: None,
                gone: false,
            },
        );
    }

    /// Forgets what the process of `pid` used before it ran another program, since its exit can
    /// come before a reading names the new one.
    pub(super) fn exec(&mut self, pid: i32) {
        for process in &mut self.processes {
            if process.pid == pid {
                process.reading = None;
            }
        }
    }

    /// Stops reading the process whose exit `observation` is. Where macOS no longer had its final
    /// reading, its last one takes the place, and shows that the process still ran.
    pub(super) fn exit(&mut self, observation: &mut EventObservation) {
        let Event::Exit { pid, last, .. } = &mut observation.event else {
            unreachable!("only an exit ends the readings of a process");
        };
        let EventCreation::Exit(source) = &mut observation.identity.creation else {
            unreachable!("an exit's identity is an exit's");
        };
        let watched = source.watched_unique_id;
        let ended = self.processes.iter().position(|process| {
            let same = watched.map_or(process.reading.is_none(), |id| id == process.unique_id);
            process.pid == *pid && same
        });
        let Some(ended) = ended else {
            return;
        };
        let process = self.processes.swap_remove(ended);
        if let (Err(Unreadable::Gone), Some(reading)) = (&*last, process.reading) {
            *last = Ok(reading.usage);
            *source = ExitSource {
                watched_unique_id: watched,
                ..reading.source
            };
        }
    }

    /// When the next reading is due, none where no process is young.
    pub(super) fn due(&self) -> Option<u64> {
        let due = self.processes.iter().map(|process| process.due).min()?;
        Some(due.saturating_mul(self.beat_ticks))
    }

    /// Takes the readings due by `now`.
    pub(super) fn read(&mut self, now: u64) -> io::Result<()> {
        let beat = now / self.beat_ticks; // floors to the beat before
        let count = self.processes.len();
        let mut failed = Ok(());
        self.processes.retain_mut(|process| {
            if process.due > beat || failed.is_err() {
                return true;
            }
            process
                .read(self.timebase, beat, count)
                .unwrap_or_else(|error| {
                    failed = Err(error);
                    true
                })
        });
        failed
    }

    #[cfg(test)]
    pub(super) fn usage_of(&self, pid: i32) -> Option<Usage> {
        let process = self.processes.iter().find(|process| process.pid == pid)?;
        process.reading.map(|reading| reading.usage)
    }
}

impl Process {
    /// Reads the process on `beat`, as one of `count`, and sets when it is due again. Gives
    /// whether it is to be read again at all or its exit is still to come.
    fn read(&mut self, timebase: Timebase, beat: u64, count: usize) -> io::Result<bool> {
        if self.gone {
            return Ok(false);
        }
        let (usage, source) = acquire_usage(timebase, self.pid)?.0;
        let same = source
            .creation
            .is_ok_and(|creation| creation.unique_id == self.unique_id);
        let usage = match usage {
            Ok(usage) if same => usage,
            Err(Unreadable::Refused) => return Ok(false),
            // Its exit's notice may still wait, and takes the last reading.
            Ok(_) | Err(Unreadable::Gone) => {
                self.gone = true;
                self.due = beat + LAST_BEATS;
                return Ok(true);
            }
        };

        let used_ns = usage.user_ns.saturating_add(usage.system_ns);
        let used_since_ns = used_ns.saturating_sub(self.used_ns);
        let next = beats_to_next(beat - self.found, beat - self.read, used_since_ns, count);
        self.used_ns = used_ns;
        self.read = beat;
        self.reading = Some(Reading { usage, source });
        let Some(next) = next else {
            return Ok(false);
        };
        self.due = beat + next;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
