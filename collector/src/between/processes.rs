//! What each process did between two readings of the Mac.
use std::io;

use model::programs::Program;
use recording_files::second::{Absence, Attribution, PROGRAM_UNREAD, SecondProcess};

use crate::clock::Timebase;
use crate::files::fill::{COUNTERS, NO_COUNTER, identity_of, process_readings, usage_since};
use crate::processes::{Unreadable, Usage, list_pids, pid_list, process_limit, read_usage};
use crate::programs::{read_path, split_program};

/// In how many readings each process's program is asked for again. A process execs another program
/// without a word to whoever reads only its usage, and asking for all of them at each reading would
/// add a second call to macOS for each.
pub(super) const NAMING_TURNS: u64 = 16;
/// How long after its start a process still execs the program it was started for, so it is asked
/// for its program at each reading until then.
const NAMING_AWAKE_NS: u64 = 1_000_000_000;

pub(super) struct Processes {
    listing: Vec<i32>,
    /// In order of pid.
    read: Vec<Process>,
    readings: u64,
    path: Box<[u8; 4096]>,
}

struct Process {
    pid: i32,
    /// None where macOS refused to read it.
    start_awake_ns: Option<u64>,
    /// None where the last reading passed over it, so the next has nothing to count from.
    read: Option<Read>,
    program: Option<Name>,
}

struct Read {
    counters: [i64; COUNTERS],
    row: SecondProcess,
}

struct Name {
    executable_name: Vec<u8>,
    app_path: Option<Vec<u8>>,
}

impl Name {
    fn program(&self) -> Program<'_> {
        Program {
            executable_name: &self.executable_name,
            app_path: self.app_path.as_deref(),
        }
    }
}

impl Process {
    /// Process `pid` as `usage` reads it, with its changes since `before`.
    fn of(
        pid: i32,
        usage: &Usage,
        before: Result<[i64; COUNTERS], Absence>,
        program: Option<Name>,
    ) -> Self {
        let start_awake_ns = usage.awake_ns_at_start;
        let readings = process_readings(usage, None);
        let row = SecondProcess {
            identity: identity_of(pid, None, start_awake_ns),
            program: PROGRAM_UNREAD,
            usage: usage_since(before, &readings, Absence::Refused),
            attribution: Attribution::App,
        };
        Self {
            pid,
            start_awake_ns: Some(start_awake_ns),
            read: Some(Read {
                counters: std::array::from_fn(|counter| readings[counter].unwrap_or(NO_COUNTER)),
                row,
            }),
            program,
        }
    }

    fn refused(pid: i32) -> Self {
        Self {
            pid,
            start_awake_ns: None,
            read: None,
            program: None,
        }
    }

    /// Whether a reading at `awake_ns` that takes the programs `asked` picks passes over it, as it
    /// does over one macOS refused. One just started may be about to exec another program.
    fn passed_over(&self, awake_ns: u64, asked: &impl Fn(Program<'_>) -> bool) -> bool {
        let Some(start_awake_ns) = self.start_awake_ns else {
            return true;
        };
        let named = self.program.as_ref();
        let old = awake_ns.saturating_sub(start_awake_ns) > NAMING_AWAKE_NS;
        old && named.is_some_and(|name| !asked(name.program()))
    }

    /// What a process now read as started at `start_awake_ns`, which has this one's pid, counts
    /// from.
    fn counted_from(&self, start_awake_ns: u64) -> Result<[i64; COUNTERS], Absence> {
        match &self.read {
            Some(read) if self.start_awake_ns == Some(start_awake_ns) => Ok(read.counters),
            // Another process, born since the last reading.
            Some(_) => Ok([0; COUNTERS]),
            None => Err(Absence::NoBaseline),
        }
    }
}

impl Processes {
    pub(super) fn new() -> io::Result<Self> {
        Ok(Self {
            listing: pid_list(process_limit()?),
            read: Vec::new(),
            readings: 0,
            path: Box::new([0; 4096]),
        })
    }

    /// Reads the processes macOS lets this one read whose program `asked` picks, those born since
    /// the last reading, which count from zero, and in turn each of the others. One the last
    /// reading passed over counts from now, as every process does at the first reading and at the
    /// one after a reading that failed.
    pub(super) fn read(
        &mut self,
        (timebase, awake_ns): (Timebase, u64),
        asked: impl Fn(Program<'_>) -> bool,
    ) -> io::Result<()> {
        list_pids(&mut self.listing)?;
        self.listing.sort_unstable();
        self.listing.dedup();

        // A reading that fails leaves none to count from.
        let mut before = std::mem::take(&mut self.read);
        let none_before = before.is_empty();
        let mut read = Vec::with_capacity(self.listing.len());
        for place in 0..self.listing.len() {
            let pid = self.listing[place];
            let held = before.binary_search_by_key(&pid, |process| process.pid);
            let mut held = held.ok().map(|held| &mut before[held]);
            if let Some(held) = &mut held
                && !self.asks_in_turn(pid)
                && held.passed_over(awake_ns, &asked)
            {
                read.push(Process {
                    read: None,
                    program: held.program.take(),
                    ..**held
                });
                continue;
            }

            let usage = match read_usage(timebase, pid)? {
                Ok(usage) => usage,
                Err(Unreadable::Refused) => {
                    read.push(Process::refused(pid));
                    continue;
                }
                Err(Unreadable::Gone) => continue,
            };
            let start_awake_ns = usage.awake_ns_at_start;
            let since = match &held {
                Some(held) => held.counted_from(start_awake_ns),
                None if none_before => Err(Absence::NoBaseline),
                None => Ok([0; COUNTERS]),
            };
            let held = held.filter(|held| held.start_awake_ns == Some(start_awake_ns));
            let program = self.read_kept(pid, held, awake_ns.saturating_sub(start_awake_ns));
            read.push(Process::of(pid, &usage, since, program));
        }
        self.read = read;
        self.readings = self.readings.strict_add(1);
        Ok(())
    }

    /// Whether the turn of process `pid` to be asked for its program again has come.
    fn asks_in_turn(&self, pid: i32) -> bool {
        u64::from(pid.cast_unsigned()) % NAMING_TURNS == self.readings % NAMING_TURNS
    }

    /// The program of process `pid`, which is `age_ns` old, the one `held` has where it need not be
    /// asked for again.
    fn read_kept(&mut self, pid: i32, held: Option<&mut Process>, age_ns: u64) -> Option<Name> {
        let keeps = age_ns > NAMING_AWAKE_NS && !self.asks_in_turn(pid);
        let kept = held.filter(|_| keeps);
        let kept = kept.and_then(|held| held.program.take());
        kept.or_else(|| self.read_program(pid))
    }

    /// The program process `pid` runs, none where macOS does not say, as of a process that is gone.
    fn read_program(&mut self, pid: i32) -> Option<Name> {
        let length = read_path(pid, &mut self.path).ok()?;
        let mut program = None;
        split_program(&self.path[..length], &mut program).ok()?;
        program.map(|program| Name {
            executable_name: program.executable_name.to_vec(),
            app_path: program.app_path.map(<[u8]>::to_vec),
        })
    }

    /// The last reading's rows, each with its process's place among those it knows as its program's
    /// entry.
    pub(super) fn rows(&self) -> impl Iterator<Item = SecondProcess> {
        let known = self.read.iter().enumerate();
        known.filter_map(|(place, process)| {
            Some(SecondProcess {
                program: match (&process.program, u32::try_from(place)) {
                    (Some(_), Ok(place)) => place,
                    _ => PROGRAM_UNREAD,
                },
                ..process.read.as_ref()?.row
            })
        })
    }

    pub(super) fn with_program<T>(&self, entry: u32, read: impl FnOnce(Program<'_>) -> T) -> T {
        let process = &self.read[crate::usize_from_u32(entry)];
        let Some(name) = &process.program else {
            unreachable!("a row whose program was not read names no entry");
        };
        read(name.program())
    }
}
