//! What each process did between two readings of the Mac.
use std::io;

use model::programs::Program;
use recording_files::second::{Absence, Attribution, PROGRAM_UNREAD, SecondProcess};

use crate::clock::Timebase;
use crate::files::fill::{COUNTERS, NO_COUNTER, identity_of, process_readings, usage_since};
use crate::processes::{Usage, list_pids, pid_list, process_limit, read_usage};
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
    start_awake_ns: u64,
    counters: [i64; COUNTERS],
    row: SecondProcess,
    program: Option<Name>,
}

struct Name {
    executable_name: Vec<u8>,
    app_path: Option<Vec<u8>>,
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
        Self {
            pid,
            start_awake_ns,
            counters: std::array::from_fn(|counter| readings[counter].unwrap_or(NO_COUNTER)),
            row: SecondProcess {
                identity: identity_of(pid, None, start_awake_ns),
                program: PROGRAM_UNREAD,
                usage: usage_since(before, &readings, Absence::Refused),
                attribution: Attribution::App,
            },
            program,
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

    /// Reads every process macOS lets this one read. One born since the last reading counts from
    /// zero. At the first reading, and at the one after a reading that failed, every process counts
    /// from now.
    pub(super) fn read(&mut self, timebase: Timebase, awake_ns: u64) -> io::Result<()> {
        list_pids(&mut self.listing)?;
        self.listing.sort_unstable();
        self.listing.dedup();

        // A reading that fails leaves none to count from.
        let mut before = std::mem::take(&mut self.read);
        let mut read = Vec::with_capacity(self.listing.len());
        for place in 0..self.listing.len() {
            let pid = self.listing[place];
            let Ok(usage) = read_usage(timebase, pid)? else {
                continue;
            };
            let born = if before.is_empty() {
                Err(Absence::NoBaseline)
            } else {
                Ok([0; COUNTERS])
            };
            let held = before.binary_search_by_key(&pid, |process| process.pid);
            let held = held.ok().map(|held| &mut before[held]);
            let held = held.filter(|held| held.start_awake_ns == usage.awake_ns_at_start);
            let since = held.as_ref().map_or(born, |held| Ok(held.counters));
            let program = self.read_kept(pid, held, awake_ns);
            read.push(Process::of(pid, &usage, since, program));
        }
        self.read = read;
        self.readings = self.readings.strict_add(1);
        Ok(())
    }

    /// The program of process `pid`, the one `held` has where it need not be asked for again.
    fn read_kept(&mut self, pid: i32, held: Option<&mut Process>, awake_ns: u64) -> Option<Name> {
        let turn = u64::from(pid.cast_unsigned()) % NAMING_TURNS == self.readings % NAMING_TURNS;
        let kept = held.filter(|held| {
            let age_ns = awake_ns.saturating_sub(held.start_awake_ns);
            age_ns > NAMING_AWAKE_NS && !turn
        });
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

    /// The last reading's rows, each with its place among them as its program's entry.
    pub(super) fn rows(&self) -> impl Iterator<Item = SecondProcess> {
        let read = self.read.iter().enumerate();
        read.map(|(place, process)| SecondProcess {
            program: match (&process.program, u32::try_from(place)) {
                (Some(_), Ok(place)) => place,
                _ => PROGRAM_UNREAD,
            },
            ..process.row
        })
    }

    pub(super) fn with_program<T>(&self, entry: u32, read: impl FnOnce(Program<'_>) -> T) -> T {
        let process = &self.read[crate::usize_from_u32(entry)];
        let Some(program) = &process.program else {
            unreachable!("a row whose program was not read names no entry");
        };
        read(Program {
            executable_name: &program.executable_name,
            app_path: program.app_path.as_deref(),
        })
    }
}
