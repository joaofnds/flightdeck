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

/// The most processes read this often at once. One found past them has the ticks' readings alone.
const YOUNG_MAX: usize = 1_024;
/// The time to a process's first reading, and between two while it works.
const FIRST_NS: u64 = 25_000_000;
/// The time between two readings from which the ticks read a process as often.
const LAST_NS: u64 = 1_000_000_000;
/// The readings due within this of one another are taken together, since each wake costs energy.
const TOGETHER_NS: u64 = 5_000_000;
/// A process works where it used this part of a core or more since it was last read.
const WORKING_PART: u64 = 8;
/// The time between two readings of a working process is at least this part of its age, so what
/// it used after the last one stays a small part of what it used in all.
const AGE_PART: u64 = 50;

const _: () = assert!(TOGETHER_NS < FIRST_NS);
const _: () = assert!(FIRST_NS < LAST_NS);

pub(super) struct Young {
    timebase: Timebase,
    pace: Pace,
    processes: Vec<Process>,
}

/// The constants above in the ticks of the clock.
struct Pace {
    first: u64,
    last: u64,
    together: u64,
}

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

impl Pace {
    fn new(timebase: Timebase) -> io::Result<Self> {
        Ok(Self {
            first: timebase.ticks(FIRST_NS)?,
            last: timebase.ticks(LAST_NS)?,
            together: timebase.ticks(TOGETHER_NS)?,
        })
    }

    /// The time to the next reading of a process `age` old that used `used` of the `since` since
    /// it was last read, none where the ticks read it as often.
    fn next(&self, age: u64, since: u64, used: u64) -> Option<u64> {
        let working = used >= since / WORKING_PART;
        let next = if working {
            self.first
        } else {
            since.saturating_mul(2)
        };
        let next = next.max(self.first).max(age / AGE_PART);

        (next < self.last).then_some(next)
    }
}

impl Young {
    pub(super) fn new(timebase: Timebase) -> io::Result<Self> {
        Ok(Self {
            timebase,
            pace: Pace::new(timebase)?,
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
        push_without_growing(
            &mut self.processes,
            Process {
                pid: observation.identity.pid,
                unique_id: creation.unique_id,
                found: now,
                read: now,
                due: now.saturating_add(self.pace.first),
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
        self.processes.iter().map(|process| process.due).min()
    }

    /// Takes the readings due at `now` and shortly after it.
    pub(super) fn read(&mut self, now: u64) -> io::Result<()> {
        let until = now.saturating_add(self.pace.together);
        let mut failed = Ok(());
        self.processes.retain_mut(|process| {
            if process.due > until || failed.is_err() {
                return true;
            }
            process
                .read(self.timebase, &self.pace, now)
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
    /// Reads the process at `now` and sets when it is due again, and gives whether it is to be
    /// read again at all or its exit is still to come.
    fn read(&mut self, timebase: Timebase, pace: &Pace, now: u64) -> io::Result<bool> {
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
                self.due = now.saturating_add(pace.last);
                return Ok(true);
            }
        };

        let used_ns = usage.user_ns.saturating_add(usage.system_ns);
        let used = timebase.ticks(used_ns.saturating_sub(self.used_ns))?;
        let next = pace.next(now - self.found, now - self.read, used);
        self.used_ns = used_ns;
        self.read = now;
        self.reading = Some(Reading { usage, source });
        let Some(next) = next else {
            return Ok(false);
        };
        self.due = now.saturating_add(next);
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
