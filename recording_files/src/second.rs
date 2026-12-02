//! What one second holds (docs/recording-format.md, What one second holds), in the shape the
//! collector fills each tick and an open file's reader gives back.
use std::ops::Range;

use crate::bounds::{
    LABEL_TEXT_BYTES_MAX, LABELS_MAX, MACHINE_VALUES_PER_SECOND_MAX, SECOND_COALITIONS_MAX,
    SECOND_EVENTS_MAX, SECOND_PROCESSES_MAX,
};

/// The readings of a process, in the order their columns are numbered: CPU time in user and
/// system mode, energy, instructions, super-core instructions, cycles, idle and interrupt
/// wakeups, page-ins, disk bytes read and written, faults, context switches, Mach and Unix
/// system calls, then the gauges, resident memory, memory footprint and threads.
pub const PROCESS_READING_NAMES: [&str; PROCESS_READINGS] = [
    "user_ns",
    "system_ns",
    "energy_nj",
    "instructions",
    "super_instructions",
    "cycles",
    "idle_wakeups",
    "interrupt_wakeups",
    "pageins",
    "disk_read_bytes",
    "disk_written_bytes",
    "faults",
    "context_switches",
    "mach_syscalls",
    "unix_syscalls",
    "resident_bytes",
    "footprint_bytes",
    "threads",
];
pub const PROCESS_READINGS: usize = 18;
pub const USER_NS: usize = 0;
pub const SYSTEM_NS: usize = 1;
pub const ENERGY_NJ: usize = 2;
pub const INSTRUCTIONS: usize = 3;
pub const CYCLES: usize = 5;
pub const IDLE_WAKEUPS: usize = 6;
pub const PAGEINS: usize = 8;
pub const DISK_READ_BYTES: usize = 9;
pub const DISK_WRITTEN_BYTES: usize = 10;
pub const RESIDENT_BYTES: usize = 15;
pub const FOOTPRINT_BYTES: usize = 16;
pub const THREADS: usize = 17;
/// The first gauge among a process's readings. The readings before it are counters, stored as
/// their change since the previous tick of the run.
pub const PROCESS_GAUGE_FIRST: usize = RESIDENT_BYTES;
pub const PROCESS_GAUGES: usize = PROCESS_READINGS - PROCESS_GAUGE_FIRST;
/// A coalition's totals, all counters: tasks started and exited, CPU time, interrupt and idle
/// wakeups, disk bytes read and written, GPU time and energy.
pub const COALITION_READINGS: usize = 9;

const _: () = assert!(THREADS == PROCESS_READINGS - 1);
const _: () = assert!(PROCESS_GAUGES == 3);

/// Why a reading is absent from a second. Zero is no reason, so a decoder refuses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Absence {
    /// macOS refused the read.
    Refused,
    /// The process was gone before it was read.
    Gone,
    /// Another creation holds the pid, so the change would cross two processes.
    OtherCreation,
    /// The run's first tick of the process, or the first after a missed tick, has no change.
    NoBaseline,
    /// The counter went back.
    WentBack,
    /// The change overflowed its type.
    Overflow,
    /// The process exited and its final usage is not known.
    ExitUnknown,
}

impl Absence {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Refused => 1,
            Self::Gone => 2,
            Self::OtherCreation => 3,
            Self::NoBaseline => 4,
            Self::WentBack => 5,
            Self::Overflow => 6,
            Self::ExitUnknown => 7,
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::Refused,
            2 => Self::Gone,
            3 => Self::OtherCreation,
            4 => Self::NoBaseline,
            5 => Self::WentBack,
            6 => Self::Overflow,
            7 => Self::ExitUnknown,
            _ => return None,
        })
    }
}

/// Whether a process's changes go to its App, apart from the process's own readings, since
/// across an exec the App rule keeps the process's changes known and withholds only its App's
/// share (`derive_process` in `model/src/apps.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attribution {
    App,
    WithheldAcrossExec,
}

impl Attribution {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::App => 0,
            Self::WithheldAcrossExec => 1,
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::App),
            1 => Some(Self::WithheldAcrossExec),
            _ => None,
        }
    }
}

/// The readings of a process or a coalition in one second, each with its own presence: bit `i`
/// of `present` says reading `i` is in `values`, and an absent one has its reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage<const READINGS: usize> {
    pub values: [i64; READINGS],
    pub present: u32,
    pub absences: [Option<Absence>; READINGS],
}

impl<const READINGS: usize> Usage<READINGS> {
    /// Every reading present, at `values`.
    #[must_use]
    pub fn read(values: [i64; READINGS]) -> Self {
        const { assert!(READINGS < 32) };
        Self {
            values,
            present: (1_u32 << READINGS).strict_sub(1),
            absences: [None; READINGS],
        }
    }

    #[must_use]
    pub fn has(&self, reading: usize) -> bool {
        self.present & (1 << reading) != 0
    }

    /// Takes reading `reading` out, for `absence`.
    pub fn withhold(&mut self, reading: usize, absence: Absence) {
        assert!(reading < READINGS);
        self.present &= !(1 << reading);
        self.values[reading] = 0;
        self.absences[reading] = Some(absence);
    }
}

/// What tells one process from another in a boot: the kernel's unique id, and the pid version,
/// which an exec changes, so the process after an exec is a new entry. A unique id of zero is a
/// creation the collector could not read, which only the pid tells apart. The start is the awake
/// clock when the process started, as `proc_pid_rusage` gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: i32,
    pub unique_id: u64,
    pub pid_version: i32,
    pub start_awake_ns: u64,
}

/// The tick a second was read in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tick {
    /// The tick's number in its run, which counts missed ticks too.
    pub tick: u64,
    pub wall_ns: u64,
    pub continuous_ns: u64,
    pub awake_ns: u64,
    /// The continuous nanoseconds since the previous tick of the run, none for the run's first
    /// tick and after a missed tick.
    pub elapsed_ns: Option<u64>,
    /// Which sources the tick read, a bit each.
    pub sources: u8,
}

/// A whole-Mac series: what it reads and of which instance, such as CPU 7's user ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Series {
    pub reading: u16,
    pub instance: u32,
}

/// A whole-Mac value: a counter's change, a gauge as read, or a float's IEEE bits, as the
/// series' reading says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachineValue {
    pub series: Series,
    pub value: i64,
}

/// What names an instance of a whole-Mac reading, such as an interface's name or a frequency
/// state's clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub series: Series,
    pub number: u64,
    pub text: Range<u32>,
}

/// A process the tick read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecondProcess {
    pub identity: ProcessIdentity,
    /// The program's entry in the run's dictionary.
    pub program: u32,
    pub usage: Usage<PROCESS_READINGS>,
    pub attribution: Attribution,
}

/// A resource coalition the tick read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecondCoalition {
    pub coalition: u64,
    pub usage: Usage<COALITION_READINGS>,
}

/// The sources a tick read, a bit each of its `sources`.
pub const SOURCE_IOREPORT: u8 = 1;
pub const SOURCE_SMC: u8 = 1 << 1;
/// The battery, which the collector reads once a minute, so a second holds its readings only
/// where its tick read it.
pub const SOURCE_BATTERY: u8 = 1 << 2;
pub const SOURCE_DISKS: u8 = 1 << 3;
pub const SOURCE_SYSTEM: u8 = 1 << 4;

/// The kinds of event.
pub const EVENT_START: u8 = 1;
pub const EVENT_EXEC: u8 = 2;
pub const EVENT_EXIT: u8 = 3;
/// How an exit was noticed: as it happened, or after the process had exited. Zero for a start
/// or an exec.
pub const NOTICED_ON_EXIT: u8 = 1;
pub const NOTICED_ALREADY_EXITED: u8 = 2;

/// A fork, exec or exit the tick drained. A start's coalition is zero where it was not read. An
/// exit's final usage is the row of its process in the same second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecondEvent {
    pub number: u64,
    pub kind: u8,
    pub identity: ProcessIdentity,
    pub program: u32,
    pub coalition: u64,
    pub noticed: u8,
}

/// One second, as the collector fills it each tick into buffers sized at startup.
pub struct Second {
    pub tick: Tick,
    pub machine: Vec<MachineValue>,
    pub labels: Vec<Label>,
    pub label_text: Vec<u8>,
    pub processes: Vec<SecondProcess>,
    pub coalitions: Vec<SecondCoalition>,
    pub events: Vec<SecondEvent>,
}

impl Second {
    /// A second with room for the most a tick holds, so filling it never allocates.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tick: Tick {
                tick: 0,
                wall_ns: 0,
                continuous_ns: 0,
                awake_ns: 0,
                elapsed_ns: None,
                sources: 0,
            },
            machine: Vec::with_capacity(MACHINE_VALUES_PER_SECOND_MAX),
            labels: Vec::with_capacity(LABELS_MAX),
            label_text: Vec::with_capacity(LABEL_TEXT_BYTES_MAX),
            processes: Vec::with_capacity(SECOND_PROCESSES_MAX),
            coalitions: Vec::with_capacity(SECOND_COALITIONS_MAX),
            events: Vec::with_capacity(SECOND_EVENTS_MAX),
        }
    }

    pub fn clear(&mut self) {
        self.machine.clear();
        self.labels.clear();
        self.label_text.clear();
        self.processes.clear();
        self.coalitions.clear();
        self.events.clear();
    }

    #[must_use]
    pub fn label_text(&self, label: &Label) -> &[u8] {
        &self.label_text[crate::convert::usize_from_u32(label.text.start)
            ..crate::convert::usize_from_u32(label.text.end)]
    }
}

impl Default for Second {
    fn default() -> Self {
        Self::new()
    }
}
