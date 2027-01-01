//! What one second holds (docs/recording-format.md, What one second holds), in the shape the
//! collector fills each tick and an open file's reader gives back.
use std::ops::Range;

pub use model::apps::ProgramUnavailable;

use crate::Refusal;
use crate::bounds::{
    LABEL_TEXT_BYTES_MAX, LABELS_MAX, MACHINE_VALUES_PER_SECOND_MAX, SECOND_COALITIONS_MAX,
    SECOND_EVENTS_MAX, SECOND_PROCESSES_MAX,
};
use crate::varint::{Cursor, Writer};

/// The readings of a process: CPU time in user and system mode, energy, instructions, the part of
/// its CPU time it spent on the Mac's fastest cores, cycles, idle and interrupt wakeups, page-ins,
/// disk bytes read and written, faults, context switches, Mach and Unix system calls, the gauges,
/// resident memory, memory footprint and threads, then the network bytes it received and sent on
/// every interface but loopback.
pub const PROCESS_READING_NAMES: [&str; PROCESS_READINGS] = [
    "user_ns",
    "system_ns",
    "energy_nj",
    "instructions",
    "fastest_ns",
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
    "network_received_bytes",
    "network_sent_bytes",
];
pub const PROCESS_READINGS: usize = 20;
pub const USER_NS: usize = 0;
pub const SYSTEM_NS: usize = 1;
pub const ENERGY_NJ: usize = 2;
pub const INSTRUCTIONS: usize = 3;
pub const FASTEST_NS: usize = 4;
pub const CYCLES: usize = 5;
pub const IDLE_WAKEUPS: usize = 6;
pub const INTERRUPT_WAKEUPS: usize = 7;
pub const PAGEINS: usize = 8;
pub const DISK_READ_BYTES: usize = 9;
pub const DISK_WRITTEN_BYTES: usize = 10;
pub const FAULTS: usize = 11;
pub const CONTEXT_SWITCHES: usize = 12;
pub const MACH_SYSCALLS: usize = 13;
pub const UNIX_SYSCALLS: usize = 14;
pub const RESIDENT_BYTES: usize = 15;
pub const FOOTPRINT_BYTES: usize = 16;
pub const THREADS: usize = 17;
pub const NETWORK_RECEIVED_BYTES: usize = 18;
pub const NETWORK_SENT_BYTES: usize = 19;
/// The first gauge among a process's readings. The readings before the gauges and after them are
/// counters, stored as their change since the previous tick of the run.
pub const PROCESS_GAUGE_FIRST: usize = RESIDENT_BYTES;
pub const PROCESS_GAUGES: usize = THREADS + 1 - PROCESS_GAUGE_FIRST;
/// How many readings a process had before Flightdeck recorded its network, in the files of 0.8.33
/// and before.
pub(crate) const PROCESS_READINGS_NO_NETWORK: usize = NETWORK_RECEIVED_BYTES;
/// A coalition's totals: the counters macOS keeps of it, tasks started and exited, CPU time,
/// interrupt and idle wakeups, disk bytes read and written, GPU time, energy and the part of its
/// CPU time it spent on the Mac's fastest cores, then what its processes add up to, a gauge, their
/// memory footprints, and the network bytes they received and sent.
pub const COALITION_READINGS: usize = 13;
pub const COALITION_CPU_NS: usize = 2;
pub const COALITION_INTERRUPT_WAKEUPS: usize = 3;
pub const COALITION_IDLE_WAKEUPS: usize = 4;
pub const COALITION_DISK_READ_BYTES: usize = 5;
pub const COALITION_DISK_WRITTEN_BYTES: usize = 6;
pub const COALITION_GPU_NS: usize = 7;
pub const COALITION_ENERGY_NJ: usize = 8;
pub const COALITION_FASTEST_NS: usize = 9;
pub const COALITION_FOOTPRINT_BYTES: usize = 10;
pub const COALITION_NETWORK_RECEIVED_BYTES: usize = 11;
pub const COALITION_NETWORK_SENT_BYTES: usize = 12;
/// How many of a coalition's readings macOS counts itself, which come before the others.
pub const COALITION_COUNTED: usize = COALITION_FOOTPRINT_BYTES;

/// Whether reading `reading` of a process is a gauge.
#[must_use]
pub const fn process_gauge(reading: usize) -> bool {
    assert!(reading < PROCESS_READINGS);
    PROCESS_GAUGE_FIRST <= reading && reading < PROCESS_GAUGE_FIRST + PROCESS_GAUGES
}

/// Whether reading `reading` of a coalition is a gauge.
#[must_use]
pub const fn coalition_gauge(reading: usize) -> bool {
    assert!(reading < COALITION_READINGS);
    reading == COALITION_FOOTPRINT_BYTES
}

const _: () = assert!(PROCESS_GAUGES == 3);
const _: () = assert!(NETWORK_SENT_BYTES == PROCESS_READINGS - 1);
const _: () = assert!(COALITION_NETWORK_SENT_BYTES == COALITION_READINGS - 1);

/// Why a reading is absent from a second. Zero is no reason, so a decoder refuses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Absence {
    /// macOS refused the read.
    Refused,
    /// The process was gone before it was read. At the tick it held no memory and ran no thread, so
    /// a gauge absent so adds nothing to its App's, where a counter absent so is unknown.
    Gone,
    /// Another creation holds the pid, so the change would cross two processes.
    OtherCreation,
    /// The run's first tick of the process, or the first after a missed tick, has no change. So has
    /// a reading of a file from before Flightdeck recorded it.
    NoBaseline,
    /// The counter went back.
    WentBack,
    /// The change overflowed its type.
    Overflow,
    /// The process exited and its final usage is not known.
    ExitUnknown,
}

impl Absence {
    /// Why a row that lacks `cpu`, its readings of CPU time, has no part of that time either. A
    /// file from before Flightdeck recorded the part lacks it in every row, as a first tick does.
    pub(crate) fn of_part(cpu: impl IntoIterator<Item = Option<Self>>) -> Self {
        let absences = cpu.into_iter().flatten();
        let gravest = absences.max_by_key(|absence| match absence {
            Self::Overflow => 2,
            Self::Refused => 1,
            _ => 0,
        });
        gravest.unwrap_or(Self::NoBaseline)
    }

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

/// Whether a process's changes go to its App, apart from the process's own readings, or why
/// not, by the App rule (`derive_app_attribution` in `model/src/apps.rs`): across an exec the
/// rule keeps the process's changes known and withholds only its App's share, and a process
/// whose program was not read belongs to no App, for the reason its read gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attribution {
    App,
    WithheldAcrossExec,
    ProgramUnread(ProgramUnavailable),
}

impl Attribution {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::App => 0,
            Self::WithheldAcrossExec => 1,
            Self::ProgramUnread(ProgramUnavailable::Refused) => 2,
            Self::ProgramUnread(ProgramUnavailable::Gone) => 3,
            Self::ProgramUnread(ProgramUnavailable::Unsupported) => 4,
            Self::ProgramUnread(ProgramUnavailable::Changed) => 5,
            Self::ProgramUnread(ProgramUnavailable::Invalid) => 6,
            Self::ProgramUnread(ProgramUnavailable::Exhausted) => 7,
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::App,
            1 => Self::WithheldAcrossExec,
            2 => Self::ProgramUnread(ProgramUnavailable::Refused),
            3 => Self::ProgramUnread(ProgramUnavailable::Gone),
            4 => Self::ProgramUnread(ProgramUnavailable::Unsupported),
            5 => Self::ProgramUnread(ProgramUnavailable::Changed),
            6 => Self::ProgramUnread(ProgramUnavailable::Invalid),
            7 => Self::ProgramUnread(ProgramUnavailable::Exhausted),
            _ => return None,
        })
    }
}

/// The program entry of a process or an event whose program was not read, and of a coalition
/// whose totals count for no App. A file names no program for it, so its process belongs to no
/// App.
pub const PROGRAM_UNREAD: u32 = u32::MAX;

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

    /// Puts reading `reading` in, at `value`.
    pub fn measure(&mut self, reading: usize, value: i64) {
        assert!(reading < READINGS);
        self.present |= 1 << reading;
        self.values[reading] = value;
        self.absences[reading] = None;
    }
}

impl Usage<PROCESS_READINGS> {
    /// The memory the process had while it ran, as `reading` counts it. None where the sample read
    /// no such memory, and where macOS answered after the process had exited, when it gives a
    /// footprint of zero, which no running process has and which says nothing of what it held.
    #[must_use]
    pub fn memory_bytes(&self, reading: usize) -> Option<i64> {
        assert!([RESIDENT_BYTES, FOOTPRINT_BYTES].contains(&reading));
        let exited = self.has(FOOTPRINT_BYTES) && self.values[FOOTPRINT_BYTES] == 0;
        (self.has(reading) && !exited).then(|| self.values[reading])
    }
}

/// The boot and kernel unique ID name a lifetime. Check PID and start before joining
/// observations. The PID version changes on exec. With no unique ID (zero), a writer
/// gives each observation its own entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: i32,
    pub unique_id: u64,
    pub pid_version: i32,
    pub start_awake_ns: u64,
}

impl ProcessIdentity {
    pub(crate) fn can_attribute_network(&self) -> bool {
        self.pid > 0 && self.unique_id != 0
    }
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

impl Tick {
    pub(crate) fn has_network_interval(&self) -> bool {
        self.elapsed_ns.is_some_and(|elapsed| elapsed > 0)
    }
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

/// A network reading for one process row. The row indexes the containing
/// second's processes while collecting and the file's process rows once decoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkRow {
    pub row: u32,
    pub bytes: NetworkBytes,
}

/// Bytes received and sent during this tick, split by interface classification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkBytes {
    pub loopback_rx: u64,
    pub loopback_tx: u64,
    pub other_rx: u64,
    pub other_tx: u64,
    pub unknown_rx: u64,
    pub unknown_tx: u64,
    pub partial: bool,
}

impl NetworkBytes {
    pub(crate) fn write(&self, values: &mut Writer<'_>) -> Result<(), Refusal> {
        values.unsigned(self.loopback_rx)?;
        values.unsigned(self.loopback_tx)?;
        values.unsigned(self.other_rx)?;
        values.unsigned(self.other_tx)?;
        values.unsigned(self.unknown_rx)?;
        values.unsigned(self.unknown_tx)?;
        values.unsigned(u64::from(self.partial))
    }

    pub(crate) fn read(cursor: &mut Cursor<'_>) -> Result<Self, Refusal> {
        Ok(Self {
            loopback_rx: cursor.unsigned()?,
            loopback_tx: cursor.unsigned()?,
            other_rx: cursor.unsigned()?,
            other_tx: cursor.unsigned()?,
            unknown_rx: cursor.unsigned()?,
            unknown_tx: cursor.unsigned()?,
            partial: match cursor.unsigned()? {
                0 => false,
                1 => true,
                _ => return Err(Refusal),
            },
        })
    }
}

/// A resource coalition the tick read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecondCoalition {
    pub coalition: u64,
    /// The dictionary entry of the program whose App the totals count for, `PROGRAM_UNREAD` where
    /// a process of the coalition was read, since its readings count already.
    pub program: u32,
    pub usage: Usage<COALITION_READINGS>,
}

/// The sources a tick read, a bit each of its `sources`.
pub const SOURCE_IOREPORT: u8 = 1;
pub const SOURCE_SMC: u8 = 1 << 1;
/// The battery, which the collector reads once a minute. Every second holds the reading while it
/// is fresh, and only the second whose tick read it sets this bit.
pub const SOURCE_BATTERY: u8 = 1 << 2;
pub const SOURCE_DISKS: u8 = 1 << 3;
pub const SOURCE_SYSTEM: u8 = 1 << 4;

/// A fork, exec or exit the tick drained. Sampled changes stay on the process row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecondEvent {
    /// Final measurements belong to this exit even when the tick has no process row.
    pub exit: Option<crate::exit::ExitEvidence>,
    pub number: u64,
    pub kind: EventKind,
    pub identity: ProcessIdentity,
    pub program: u32,
}

/// What an event is: a start, with its process's coalition, zero where the tracker read none,
/// an exec, or an exit, with how it was noticed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Start { coalition: u64 },
    Exec,
    Exit(ExitNoticed),
}

/// How an exit was noticed: as it happened, or after the process had exited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitNoticed {
    OnExit,
    AlreadyExited,
}

impl EventKind {
    /// The kind's code in a file: 1 a start, 2 an exec, 3 an exit.
    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            Self::Start { .. } => 1,
            Self::Exec => 2,
            Self::Exit(_) => 3,
        }
    }

    /// The coalition a file holds for the event, a start's and zero for the others.
    #[must_use]
    pub fn coalition(self) -> u64 {
        match self {
            Self::Start { coalition } => coalition,
            Self::Exec | Self::Exit(_) => 0,
        }
    }

    /// How a file holds that the event was noticed: 1 an exit as it happened, 2 an exit after,
    /// and 0 a start or an exec.
    #[must_use]
    pub fn noticed_code(self) -> u8 {
        match self {
            Self::Start { .. } | Self::Exec => 0,
            Self::Exit(ExitNoticed::OnExit) => 1,
            Self::Exit(ExitNoticed::AlreadyExited) => 2,
        }
    }
}

/// One second, as the collector fills it each tick into buffers sized at startup.
pub struct Second {
    pub tick: Tick,
    pub machine: Vec<MachineValue>,
    pub labels: Vec<Label>,
    pub label_text: Vec<u8>,
    pub processes: Vec<SecondProcess>,
    /// The entry in the run's dictionary of the program that started each process, in the order of
    /// `processes`, `PROGRAM_UNREAD` where it is not known. Empty where the tick asked for none.
    pub starters: Vec<u32>,
    pub network: Vec<NetworkRow>,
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
            starters: Vec::with_capacity(SECOND_PROCESSES_MAX),
            network: Vec::with_capacity(SECOND_PROCESSES_MAX),
            coalitions: Vec::with_capacity(SECOND_COALITIONS_MAX),
            events: Vec::with_capacity(SECOND_EVENTS_MAX),
        }
    }

    pub fn clear(&mut self) {
        self.machine.clear();
        self.labels.clear();
        self.label_text.clear();
        self.processes.clear();
        self.starters.clear();
        self.network.clear();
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
