//! The collector's part of the recording's files (docs/recording-format.md): a program
//! dictionary of the run's own, which identity capture interns into in place of the ring's, and
//! the filling of each tick's second from the collector's readings. Both take their room at
//! startup and allocate nothing after (coding-style.md, Memory).
use model::programs::Program;
use recording_files::bounds::{NAME_BYTES_MAX, RUN_PROGRAMS_MAX};
use recording_files::second::{
    Absence, Attribution, MachineValue, PROCESS_GAUGE_FIRST, PROCESS_READINGS, ProcessIdentity,
    Second, SecondProcess, Series, Tick, Usage,
};

use crate::collector::Collector;
use crate::programs::ProgramDictionary;
use crate::ring::{
    IdentityAvailability, IdentityObservation, ObservationTimes, ProgramBytes, ProgramReference,
};

#[cfg(test)]
mod tests;

/// The bytes of program names a run's dictionary holds. A run past them leaves the programs it
/// meets after unidentified, which the measurements size against the memory cap.
const ARENA_BYTES: usize = 16 * 1024 * 1024;
/// The slots of the dictionary's table, twice its entries, so a probe ends within a few.
const SLOTS: usize = 2 * RUN_PROGRAMS_MAX;
/// The entry of the program of a process whose identity was not read.
pub const UNIDENTIFIED: u32 = 0;
const NO_APP_PATH: u16 = u16::MAX;

/// An entry of the dictionary: where its names lie in the arena.
#[derive(Clone, Copy, Default)]
struct Entry {
    start: u32,
    executable_length: u16,
    app_path_length: u16,
}

/// The run's programs, each an executable name and the path of its outermost `.app` bundle,
/// numbered in the order the run met them.
pub struct FilesDictionary {
    arena: Vec<u8>,
    entries: Vec<Entry>,
    /// Each slot an entry's number plus one, or zero where empty.
    slots: Vec<u32>,
}

impl FilesDictionary {
    #[must_use]
    pub fn new() -> Self {
        let mut dictionary = Self {
            arena: Vec::with_capacity(ARENA_BYTES),
            entries: Vec::with_capacity(RUN_PROGRAMS_MAX),
            slots: vec![0; SLOTS],
        };
        let mut reference = None;
        let unidentified = ProgramBytes {
            executable_name: b"unidentified",
            app_path: None,
        };
        match dictionary.intern_program(&unidentified, &mut reference) {
            Ok(()) => {}
            Err(reason) => unreachable!("an empty dictionary takes a name: {reason:?}"),
        }
        assert_eq!(
            reference.and_then(|reference| reference.files_number()),
            Some(UNIDENTIFIED)
        );
        dictionary
    }

    /// The program of entry `number`.
    #[must_use]
    pub fn program(&self, number: u32) -> Program<'_> {
        let entry = self.entries[usize_from(number)];
        let start = usize_from(entry.start);
        let executable_end = start + usize::from(entry.executable_length);
        let app_path = (entry.app_path_length != NO_APP_PATH).then(|| {
            &self.arena[executable_end..executable_end + usize::from(entry.app_path_length)]
        });
        Program {
            executable_name: &self.arena[start..executable_end],
            app_path,
        }
    }

    /// The slot `bytes` lie in or would go in.
    fn slot_of(&self, bytes: &ProgramBytes) -> usize {
        let mut slot = usize_from_u64(hash(bytes) % u64_from(SLOTS));
        for _probe in 0..SLOTS {
            let held = self.slots[slot];
            if held == 0 || same_program(&self.program(held - 1), bytes) {
                return slot;
            }
            slot = (slot + 1) % SLOTS;
        }
        unreachable!("the table holds twice the entries it may hold");
    }
}

impl Default for FilesDictionary {
    fn default() -> Self {
        Self::new()
    }
}

impl ProgramDictionary for FilesDictionary {
    fn intern_program(
        &mut self,
        bytes: &ProgramBytes,
        program: &mut Option<ProgramReference>,
    ) -> Result<(), IdentityAvailability> {
        let app_path = bytes.app_path.unwrap_or_default();
        if bytes.executable_name.len() > NAME_BYTES_MAX || app_path.len() > NAME_BYTES_MAX {
            return Err(IdentityAvailability::Invalid);
        }
        let slot = self.slot_of(bytes);
        let held = self.slots[slot];
        if held != 0 {
            *program = Some(ProgramReference::files_entry(held - 1));
            return Ok(());
        }
        let length = bytes.executable_name.len() + app_path.len();
        let room = self.arena.capacity() - self.arena.len();
        if self.entries.len() == self.entries.capacity() || length > room {
            return Err(IdentityAvailability::Exhausted);
        }
        let start = u32::try_from(self.arena.len()).map_err(|_| IdentityAvailability::Exhausted)?;
        self.arena.extend_from_slice(bytes.executable_name);
        self.arena.extend_from_slice(app_path);
        let number =
            u32::try_from(self.entries.len()).map_err(|_| IdentityAvailability::Exhausted)?;
        self.entries.push(Entry {
            start,
            executable_length: u16_from(bytes.executable_name.len()),
            app_path_length: bytes
                .app_path
                .map_or(NO_APP_PATH, |path| u16_from(path.len())),
        });
        self.slots[slot] = number + 1;
        *program = Some(ProgramReference::files_entry(number));
        Ok(())
    }
}

fn same_program(program: &Program<'_>, bytes: &ProgramBytes) -> bool {
    program.executable_name == bytes.executable_name && program.app_path == bytes.app_path
}

/// FNV-1a over the executable name, a separator and the app path.
fn hash(bytes: &ProgramBytes) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let separator: &[u8] = if bytes.app_path.is_some() {
        b"\xff"
    } else {
        b"\xfe"
    };
    for part in [
        bytes.executable_name,
        separator,
        bytes.app_path.unwrap_or_default(),
    ] {
        for &byte in part {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

/// The largest pid macOS gives, `PID_MAX` of `sys/proc_internal.h`, plus one.
const PIDS: usize = 100_000;
/// The counters of a process: its readings before its gauges.
const COUNTERS: usize = PROCESS_GAUGE_FIRST;

/// What the filling of a second keeps from one tick to the next, each table in zeroed memory
/// macOS gives untouched, so a run touches the pages of the pids and CPUs it reads.
pub struct SecondFill {
    /// Each pid's counters at the tick it was last read.
    counters: Vec<i64>,
    /// Each pid's unique id at that tick.
    unique_ids: Vec<u64>,
    /// The tick each pid was last read in, plus one, zero where never.
    read_at: Vec<u64>,
    /// Each CPU's four tick counts at the previous tick.
    cpus: Vec<[u64; 4]>,
    /// The tick of the previous second, and its continuous clock.
    previous: Option<(u64, u64)>,
}

impl SecondFill {
    #[must_use]
    pub fn new(cpus: usize) -> Self {
        Self {
            counters: vec![0; PIDS * COUNTERS],
            unique_ids: vec![0; PIDS],
            read_at: vec![0; PIDS],
            cpus: vec![[0; 4]; cpus],
            previous: None,
        }
    }

    /// Fills `second` with tick `tick`, read at `times`, from `collector`, whose identities name
    /// their programs in this run's dictionary.
    pub fn fill(
        &mut self,
        second: &mut Second,
        collector: &Collector,
        tick: u64,
        times: &ObservationTimes,
    ) {
        second.clear();
        let follows = self.previous.filter(|&(previous, _)| previous + 1 == tick);
        second.tick = Tick {
            tick,
            wall_ns: times.wall_ns,
            continuous_ns: times.continuous_ns,
            awake_ns: times.awake_ns,
            elapsed_ns: follows
                .map(|(_, continuous)| times.continuous_ns.saturating_sub(continuous)),
            sources: 0,
        };
        self.machine_fill(second, collector, follows.is_some());
        let observations = collector.identities.observations();
        for process in &collector.processes.readings {
            let identity = observation_of(observations, process.pid);
            self.process_push(second, process, identity, tick);
        }
        assert!(second.processes.len() <= collector.processes.readings.len());
        self.previous = Some((tick, times.continuous_ns));
    }

    /// The CPUs' tick counts, as changes since the previous tick where it is the tick before,
    /// and the memory readings as read.
    fn machine_fill(&mut self, second: &mut Second, collector: &Collector, follows: bool) {
        let mut push = |reading: u16, instance: u32, value: i64| {
            second.machine.push(MachineValue {
                series: Series { reading, instance },
                value,
            });
        };
        for (cpu, ticks) in collector.machine.cpus().iter().enumerate() {
            let now = [ticks.user, ticks.system, ticks.nice, ticks.idle].map(u64::from);
            let instance = u32::try_from(cpu).unwrap_or(u32::MAX);
            if follows && let Some(before) = self.cpus.get(cpu) {
                for (index, reading) in (30..34).enumerate() {
                    // A count that went back gives no change rather than a made-up one.
                    let change = now[index].checked_sub(before[index]).and_then(signed);
                    if let Some(change) = change {
                        push(reading, instance, change);
                    }
                }
            }
            if let Some(slot) = self.cpus.get_mut(cpu) {
                *slot = now;
            }
        }
        let memory = &collector.machine.memory;
        for (reading, value) in [
            (10, memory.total_bytes),
            (11, memory.free_bytes),
            (12, memory.active_bytes),
            (13, memory.inactive_bytes),
            (14, memory.speculative_bytes),
            (15, memory.wired_bytes),
            (16, memory.compressed_bytes),
            (17, memory.anonymous_bytes),
            (18, memory.file_backed_bytes),
            (19, memory.purgeable_bytes),
            (20, memory.swap_total_bytes),
            (21, memory.swap_used_bytes),
        ] {
            if let Some(value) = signed(value) {
                push(reading, 0, value);
            }
        }
    }

    /// Pushes `process`'s row: its counters as changes since the tick before, where the same
    /// creation was read then, and its gauges as read.
    pub(crate) fn process_push(
        &mut self,
        second: &mut Second,
        process: &crate::processes::Process,
        identity: Option<&IdentityObservation>,
        tick: u64,
    ) {
        let Ok(pid_index) = usize::try_from(process.pid) else {
            return;
        };
        if pid_index >= PIDS || second.processes.len() == second.processes.capacity() {
            return;
        }
        let (creation, program) = match identity.map(|observation| &observation.identity) {
            Some(crate::ring::ProcessIdentity::Measured { creation, program }) => (
                Some(*creation),
                program.files_number().unwrap_or(UNIDENTIFIED),
            ),
            _ => (None, UNIDENTIFIED),
        };
        let read = readings_of(process);
        let now = read.map(|value| value.unwrap_or(0));
        let unique_id = creation.map_or(0, |creation| creation.unique_id);
        let row = pid_index * COUNTERS;
        let mut values = Usage::read(now);
        for (reading, value) in read.iter().enumerate() {
            if value.is_none() {
                values.withhold(reading, Absence::Overflow);
            }
        }
        let baseline = self.read_at[pid_index] != 0 && self.read_at[pid_index] == tick;
        let same = creation.is_some() && self.unique_ids[pid_index] == unique_id;
        let counters = &mut self.counters[row..row + COUNTERS];
        for (counter, before) in counters.iter_mut().enumerate() {
            let absence = if !baseline {
                Some(Absence::NoBaseline)
            } else if !same {
                Some(Absence::OtherCreation)
            } else {
                None
            };
            if values.has(counter) {
                match (absence, now[counter].checked_sub(*before)) {
                    (Some(absence), _) => values.withhold(counter, absence),
                    (None, Some(change)) if change >= 0 => values.values[counter] = change,
                    (None, _) => values.withhold(counter, Absence::WentBack),
                }
            }
            *before = now[counter];
        }
        self.unique_ids[pid_index] = unique_id;
        self.read_at[pid_index] = tick + 1;
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: process.pid,
                unique_id,
                pid_version: creation.map_or(0, |creation| creation.pid_version),
            },
            program,
            usage: values,
            attribution: Attribution::App,
        });
    }
}

/// A process's readings in the order of a second's, none where one passes an `i64`.
fn readings_of(process: &crate::processes::Process) -> [Option<i64>; PROCESS_READINGS] {
    let usage = &process.usage;
    let task = &process.task;
    [
        signed(usage.user_ns),
        signed(usage.system_ns),
        signed(usage.energy_nj),
        signed(usage.instructions),
        signed(usage.super_instructions),
        signed(usage.cycles),
        signed(usage.idle_wakeups),
        signed(usage.interrupt_wakeups),
        signed(usage.pageins),
        signed(usage.disk_read_bytes),
        signed(usage.disk_written_bytes),
        Some(i64::from(task.faults)),
        Some(i64::from(task.context_switches)),
        Some(i64::from(task.mach_syscalls)),
        Some(i64::from(task.unix_syscalls)),
        signed(usage.resident_bytes),
        signed(usage.footprint_bytes),
        Some(i64::from(task.threads)),
    ]
}

/// The identity observation of `pid` in `observations`, which are in order of pid.
fn observation_of(observations: &[IdentityObservation], pid: i32) -> Option<&IdentityObservation> {
    observations
        .binary_search_by_key(&pid, |observation| observation.pid)
        .ok()
        .map(|index| &observations[index])
}

/// A count as the signed value a second holds, none past `i64::MAX`, which the caller leaves
/// out rather than make one up.
fn signed(value: u64) -> Option<i64> {
    i64::try_from(value).ok()
}

fn usize_from(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn usize_from_u64(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn u64_from(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// Narrows a name's length, which `NAME_BYTES_MAX` keeps below `u16::MAX`.
fn u16_from(length: usize) -> u16 {
    const { assert!(NAME_BYTES_MAX < 65_535) };
    match u16::try_from(length) {
        Ok(narrowed) => narrowed,
        Err(error) => unreachable!("{error}"),
    }
}
