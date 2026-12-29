//! The filling of each tick's second from the collector's readings (docs/recording-format.md,
//! What one second holds): every reading the collector takes, counters as their change since the
//! tick before of the run and gauges as read. Each table takes its room at startup, in zeroed
//! memory macOS gives untouched, so a run touches the pages of what it reads and allocates nothing
//! after.
use model::apps::{Creation, ProgramRead, Unavailable, derive_app_attribution};
use recording_files::bounds::{
    LABEL_TEXT_BYTES_MAX, MACHINE_VALUES_PER_SECOND_MAX, SECOND_PROCESSES_MAX,
};
use recording_files::facts::{Facts, Level, facts_encode};
use recording_files::machine::{
    CORE_STATE_STRIDE, DISKS_MAX, DisksScan, EVENT_OMISSIONS, INTERFACES_MAX, STATES_MAX, code,
    detail,
};
use recording_files::second::{
    Absence, Attribution, COALITION_FOOTPRINT_BYTES, COALITION_GAUGE_FIRST, COALITION_READINGS,
    EventKind, FASTEST_NS, FOOTPRINT_BYTES, Label, MachineValue, PROCESS_GAUGE_FIRST,
    PROCESS_READINGS, PROGRAM_UNREAD, ProcessIdentity, ProgramUnavailable, SOURCE_BATTERY,
    SOURCE_DISKS, SOURCE_IOREPORT, SOURCE_SMC, SOURCE_SYSTEM, SYSTEM_NS, Second, SecondCoalition,
    SecondEvent, SecondProcess, Series, Tick, USER_NS, Usage,
};
use recording_files::steps::{
    COALITION_STEPS, PROCESS_STEPS, TIME_STEP_NS, celsius_kept, change_kept, gauge_kept,
    machine_step, sum_kept,
};

use super::ExitCPU;
use recording_files::lifecycle::AppendPosition;

#[cfg(test)]
mod coverage_tests;
mod observations;
use crate::clock::ObservationTimes;
use crate::coalitions::Coalition;
use crate::collector::{Collector, SweptChunk};
use crate::identity::{
    IdentityObservation, IdentityUnavailable, ProcessCreation, ProgramReference,
};
use crate::ioreport::ACTIVE_STATES_MAX;
use crate::processes::{Process, Unreadable};
use crate::tracker::{EVENTS_PER_TICK_MAX, Event, EventCreation, EventIdentity};
pub use observations::{Image, Lifetime, Observation, Source};

/// The counters of a process: its readings before its gauges.
const COUNTERS: usize = PROCESS_GAUGE_FIRST;
/// A process counter comes from a u64 or an i32, so even a negative task count
/// leaves this value free to mark a missing baseline in live and displaced rows.
const NO_COUNTER: i64 = i64::MIN;
/// The counters of the memory readings, of an interface and of a disk.
const MEMORY_COUNTERS: usize = 6;
const INTERFACE_COUNTERS: usize = 7;
const DISK_COUNTERS: usize = 8;

const _: () = assert!(STATES_MAX <= CORE_STATE_STRIDE);
const _: () = assert!(SECOND_PROCESSES_MAX < (1 << u16::BITS) - 1);

/// The room a run's tables take: the CPUs and cores the collector reads, the coalitions it may
/// read in a tick, and the processes macOS runs at once, `kern.maxproc`.
#[derive(Clone, Copy)]
pub struct Room {
    pub cpus: usize,
    pub coalitions: usize,
    pub processes: usize,
}

/// What the filling of a second keeps from one tick to the next. Each table's `at` is the tick
/// it was last read in plus one, zero where never, so a change is known only where that is the
/// tick before.
/// The journal resolves the same identities without calculating sampled process rows.
pub struct SecondFill<const PROCESS_ROWS: bool = true> {
    processes: ProcessTables<PROCESS_ROWS>,
    position: Option<AppendPosition>,
    exit_cpu: Vec<ExitCPU>,
    record_exit_evidence: bool,
    /// The tick of the previous second.
    previous: Option<Tick>,
    cpus: Vec<[u64; 4]>,
    cpus_at: u64,
    memory: [u64; MEMORY_COUNTERS],
    memory_at: u64,
    memory_pressure: Option<u8>,
    thermal_pressure: Option<u8>,
    thermal_state: Option<u8>,
    interfaces: Vec<InterfaceSlot>,
    gpu_energy_nj: Option<u64>,
    gpu_states: [u64; ACTIVE_STATES_MAX],
    gpu_state_count: usize,
    cores: Vec<CoreSlot>,
    ioreport_at: u64,
    disks: Vec<DiskSlot>,
    coalitions: Vec<CoalitionSlot>,
    coalitions_next: Vec<CoalitionSlot>,
    coalitions_at: u64,
    /// The number of the run's last event; a run numbers its events from one.
    event_number: u64,
    /// The process rows of the tick past the second's room or a pid past macOS's bound.
    process_rows_left_out: u64,
    /// The coalitions of the tick past the second's room.
    coalition_rows_left_out: u64,
    lost_values: u64,
    /// The pid of the process that records, whose own row is what the recording costs.
    recording_pid: i32,
    recording_usage: Option<Usage<PROCESS_READINGS>>,
}

/// Every PID can appear between sweeps. Pack the PIDs in use into entries,
/// reusing freed entries first. A sweep visits only active entries, even after
/// a burst that touched the entire PID space. Only sampled processes need
/// counters, and only the last two sweeps need storage for those.
struct ProcessTables<const PROCESS_ROWS: bool> {
    /// Each slot's entry number plus one, zero where empty, found by the pid's hash and the
    /// slots after it.
    slots: Vec<u32>,
    /// Each entry's pid, `NO_PID` where the entry is free.
    pids: Vec<i32>,
    free: Vec<u32>,
    active: Vec<u32>,
    /// The tick each entry's pid was last listed in plus one.
    listed_at: Vec<u64>,
    /// Row in the previous sweep until the live read, then in the next.
    counter_row: Vec<u32>,
    counters: Vec<[i64; COUNTERS]>,
    next: Vec<[i64; COUNTERS]>,
    unique_ids: Vec<u64>,
    pid_versions: Vec<i32>,
    starts: Vec<u64>,
    image_since: Vec<u64>,
    programs: Vec<u32>,
    read_at: Vec<u64>,
    named_unique_ids: Vec<u64>,
    named_versions: Vec<i32>,
    named_programs: Vec<u32>,
    named_at: Vec<u64>,
    current: Vec<Current>,
    events_seen: usize,
    /// At most one earlier creation displaced per live process row.
    replaced: Vec<Replaced>,
    /// Position plus one for the displaced read, zero for none, `u16::MAX` if full.
    displaced: Vec<u16>,
    /// At most one name displaced per swept PID, including paths read without usage.
    swept_images: Vec<SweptImage>,
    /// Only where the run records exit evidence, empty otherwise: each entry's last read that a
    /// creation named, which a read naming none leaves in place, so an exit whose final read
    /// fails still shows what its process was seen to use. Apart from `counters`, which the
    /// changes are taken from.
    observed_unique_ids: Vec<u64>,
    observed_starts: Vec<u64>,
    observed_user_ns: Vec<u64>,
    observed_system_ns: Vec<u64>,
    /// Whether reads that named this entry's creation contradicted each other, by start or by a
    /// CPU time going back, so no read of that creation bounds its lifetime.
    observed_disputed: Vec<bool>,
    /// Position plus one in `observed_replaced` of the read a read of another creation took the
    /// place of this tick, zero for none, `u16::MAX` if full.
    observed_displaced: Vec<u16>,
    observed_replaced: Vec<ObservedCPU>,
}

/// An interface the run met: its index and name, which together name it, and its counters at
/// its last read.
#[derive(Clone, Copy)]
struct InterfaceSlot {
    index: u16,
    name: crate::interfaces::Name,
    counters: [u64; INTERFACE_COUNTERS],
    at: u64,
}

#[derive(Clone, Copy)]
struct CoreSlot {
    states: [u64; ACTIVE_STATES_MAX],
    count: usize,
}

/// A disk the run met: its driver's and medium's registry ids, which together name it, and its
/// counters at its last read.
#[derive(Clone, Copy)]
struct DiskSlot {
    driver_id: u64,
    media_id: u64,
    counters: [Option<u64>; DISK_COUNTERS],
    at: u64,
}

#[derive(Clone, Copy)]
struct CoalitionSlot {
    id: u64,
    counters: [u64; COALITION_GAUGE_FIRST],
}

/// What a coalition no process of which was read counts for an App besides its totals.
#[derive(Clone, Copy)]
pub(crate) struct CoalitionApp {
    pub(crate) program: u32,
    /// The memory of its processes, where any of it was listed.
    pub(crate) footprint_bytes: Option<u64>,
}

/// The pid of a free entry, which no process has.
const NO_PID: i32 = -1;

impl SecondFill {
    /// The fill of a run of `collector` in the process `recording_pid`.
    #[must_use]
    pub fn new(collector: &Collector, recording_pid: i32) -> Self {
        let capacities = collector.capacities();
        Self::with_room(
            Room {
                cpus: capacities.cpus.max(capacities.cores),
                coalitions: capacities.coalitions,
                processes: capacities.processes,
            },
            recording_pid,
        )
    }

    #[must_use]
    pub fn with_room(room: Room, recording_pid: i32) -> Self {
        Self::with_event_room(room, recording_pid, EVENTS_PER_TICK_MAX)
    }
}

pub(super) type JournalFill = SecondFill<false>;

impl JournalFill {
    pub(super) fn for_journal(processes: usize) -> Self {
        let mut fill = Self::for_overflow(processes);
        fill.enable_exit_evidence();
        fill
    }

    pub(super) fn for_overflow(processes: usize) -> Self {
        let room = Room {
            cpus: 0,
            coalitions: 0,
            processes,
        };
        Self::with_event_room(room, 0, crate::tracker::stream::BLOCK_EVENTS)
    }
}

impl<const PROCESS_ROWS: bool> SecondFill<PROCESS_ROWS> {
    fn with_event_room(room: Room, recording_pid: i32, events: usize) -> Self {
        assert!(events <= EVENTS_PER_TICK_MAX);
        assert!(recording_pid >= 0);
        assert!(recording_pid <= crate::processes::PID_MAX);
        // A state's instance holds the most states the IOReport reader reads. The two bounds
        // are of two types, which no conversion compares in a `const` block.
        assert!(ACTIVE_STATES_MAX <= crate::usize_from_u32(STATES_MAX));
        let empty_core = CoreSlot {
            states: [0; ACTIVE_STATES_MAX],
            count: 0,
        };
        Self {
            processes: ProcessTables::with_room(room.processes),
            position: None,
            exit_cpu: Vec::with_capacity(events),
            record_exit_evidence: false,
            previous: None,
            cpus: vec![[0; 4]; room.cpus],
            cpus_at: 0,
            memory: [0; MEMORY_COUNTERS],
            memory_at: 0,
            memory_pressure: None,
            thermal_pressure: None,
            thermal_state: None,
            interfaces: Vec::with_capacity(crate::usize_from_u32(INTERFACES_MAX)),
            gpu_energy_nj: None,
            gpu_states: [0; ACTIVE_STATES_MAX],
            gpu_state_count: 0,
            cores: vec![empty_core; room.cpus],
            ioreport_at: 0,
            disks: Vec::with_capacity(crate::usize_from_u32(DISKS_MAX)),
            coalitions: Vec::with_capacity(room.coalitions),
            coalitions_next: Vec::with_capacity(room.coalitions),
            coalitions_at: 0,
            event_number: 0,
            process_rows_left_out: 0,
            coalition_rows_left_out: 0,
            lost_values: 0,
            recording_pid,
            recording_usage: None,
        }
    }

    /// Fills `second` with tick `tick`, read at `times`, from `collector`, whose identities name
    /// their programs in the dictionary `program_number` numbers them in.
    pub fn fill(
        &mut self,
        second: &mut Second,
        collector: &Collector,
        tick: u64,
        times: &ObservationTimes,
        program_number: impl Fn(ProgramReference) -> u32,
    ) {
        assert!(second.label_text.capacity() >= LABEL_TEXT_BYTES_MAX);
        second.clear();
        let follows = self.previous.filter(|previous| previous.tick + 1 == tick);
        second.tick = Tick {
            tick,
            wall_ns: times.wall_ns,
            continuous_ns: times.continuous_ns,
            awake_ns: times.awake_ns,
            elapsed_ns: follows
                .and_then(|before| times.continuous_ns.checked_sub(before.continuous_ns)),
            sources: 0,
        };
        let mut machine = MachineValues::new(second, tick);
        self.fill_machine(&mut machine, collector, times);
        let read = ProcessesRead {
            processes: &collector.processes.readings,
            identities: collector.identities.observations(),
            events: collector.events(),
            event_identities: collector.event_identities(),
            listing: collector.listed_pids(),
            swept: collector.swept_chunks(),
            before_awake_ns: follows.map(|before| before.awake_ns),
        };
        // The inline prefix shares the run sequence with the continuous stream.
        // Skip any suffix from the last sweep, including across part boundaries.
        if let Some(interval) = collector.event_interval() {
            assert!(self.event_number <= interval.before);
            self.event_number = interval.before;
        }
        self.fill_processes(machine.second, &read, tick, &program_number);
        fill_starters(machine.second, |process| {
            collector.starter(process).map(&program_number)
        });
        let readings = &collector.coalitions.readings;
        self.fill_coalitions(machine.second, readings, tick, |coalition| {
            let program = collector.coalition_program(coalition)?;
            Some(CoalitionApp {
                program: program_number(program),
                footprint_bytes: collector.coalition_footprint(coalition),
            })
        });
        machine.left_out += self.fill_recording(machine.second, tick);
        machine.count(code("process_rows_left_out"), self.process_rows_left_out);
        machine.count(
            code("coalition_rows_left_out"),
            self.coalition_rows_left_out,
        );
        // Detail comes last so a full tick loses individual sensors before machine totals.
        if let Some(reading) = collector.smc.as_ref().and_then(crate::smc::Smc::reading) {
            fill_machine_temperatures(&mut machine, reading.temperatures);
        }
        self.lost_values = machine.finish(collector.event_interval());
        self.previous = Some(second.tick);
    }

    /// Readings, rows, devices and events dropped in the last fill, zero before the first.
    #[must_use]
    pub fn lost_values(&self) -> u64 {
        self.lost_values
    }

    fn fill_machine(
        &mut self,
        machine: &mut MachineValues<'_>,
        collector: &Collector,
        times: &ObservationTimes,
    ) {
        self.fill_machine_cpus(machine, collector);
        self.fill_machine_memory(machine, collector);
        if !collector.interfaces.failed() {
            self.fill_machine_interfaces(machine, collector.interfaces.readings());
        }
        if let Some(reading) = collector
            .ioreport
            .as_ref()
            .and_then(crate::ioreport::IOReport::reading)
        {
            machine.second.tick.sources |= SOURCE_IOREPORT;
            let clock = core_clocks(&collector.system, reading.cores);
            self.fill_machine_ioreport(machine, &reading, clock);
        }
        if let Some(reading) = collector.smc.as_ref().and_then(crate::smc::Smc::reading) {
            machine.second.tick.sources |= SOURCE_SMC;
            fill_machine_smc(machine, &reading);
        }
        // The battery is read once a minute, so each tick holds the reading while it is fresh,
        // and only the tick that read it names the battery among its sources.
        let battery = collector
            .battery
            .as_ref()
            .and_then(|battery| battery.reading(times.continuous_ns));
        if let Some(battery) = battery {
            if battery.source_continuous_ns == times.continuous_ns {
                machine.second.tick.sources |= SOURCE_BATTERY;
            }
            fill_machine_battery(machine, battery);
        }
        let disks = collector
            .disks
            .as_ref()
            .map(crate::disks::Disks::snapshot)
            .filter(|snapshot| snapshot.source_continuous_ns == times.continuous_ns);
        if let Some(disks) = disks {
            machine.second.tick.sources |= SOURCE_DISKS;
            self.fill_machine_disks(machine, disks);
        }
        machine.second.tick.sources |= SOURCE_SYSTEM;
        let system = &collector.system.reading;
        fill_machine_system(machine, system);
        machine.level(
            code("thermal_state"),
            detail::THERMAL_STATE_CHANGED,
            &mut self.thermal_state,
            system.thermal_state,
        );
        machine.level(
            code("thermal_pressure"),
            detail::THERMAL_PRESSURE_CHANGED,
            &mut self.thermal_pressure,
            system.thermal_pressure,
        );
        fill_machine_counts(machine, collector);
    }

    /// Each CPU's tick counts, as changes since the tick before.
    fn fill_machine_cpus(&mut self, machine: &mut MachineValues<'_>, collector: &Collector) {
        let baseline = machine.follows(self.cpus_at);
        let cpus = collector.machine.cpus();
        assert!(cpus.len() <= self.cpus.len());
        for (cpu, ticks) in cpus.iter().enumerate() {
            let now = [ticks.user, ticks.system, ticks.nice, ticks.idle].map(u64::from);
            let instance = u32_of(cpu);
            for (index, name) in [
                "cpu_user_ticks",
                "cpu_system_ticks",
                "cpu_nice_ticks",
                "cpu_idle_ticks",
            ]
            .into_iter()
            .enumerate()
            {
                let before = baseline.then_some(self.cpus[cpu][index]);
                machine.counter(code(name), instance, before, now[index]);
            }
            self.cpus[cpu] = now;
        }
        self.cpus_at = machine.tick + 1;
    }

    /// The memory readings: its gauges as read and its counters as changes.
    fn fill_machine_memory(&mut self, machine: &mut MachineValues<'_>, collector: &Collector) {
        let memory = &collector.machine.memory;
        for (name, value) in [
            ("memory_total_bytes", memory.total_bytes),
            ("memory_free_bytes", memory.free_bytes),
            ("memory_active_bytes", memory.active_bytes),
            ("memory_inactive_bytes", memory.inactive_bytes),
            ("memory_speculative_bytes", memory.speculative_bytes),
            ("memory_wired_bytes", memory.wired_bytes),
            ("memory_compressed_bytes", memory.compressed_bytes),
            ("memory_anonymous_bytes", memory.anonymous_bytes),
            ("memory_file_backed_bytes", memory.file_backed_bytes),
            ("memory_purgeable_bytes", memory.purgeable_bytes),
            ("swap_total_bytes", memory.swap_total_bytes),
            ("swap_used_bytes", memory.swap_used_bytes),
        ] {
            machine.gauge(code(name), 0, Some(value));
        }
        let baseline = machine.follows(self.memory_at);
        let now = [
            memory.swapped_in_bytes,
            memory.swapped_out_bytes,
            memory.pageins,
            memory.pageouts,
            memory.compressions,
            memory.decompressions,
        ];
        for (index, name) in [
            "swapped_in_bytes",
            "swapped_out_bytes",
            "memory_pageins",
            "memory_pageouts",
            "memory_compressions",
            "memory_decompressions",
        ]
        .into_iter()
        .enumerate()
        {
            let before = baseline.then_some(self.memory[index]);
            machine.counter(code(name), 0, before, now[index]);
        }
        self.memory = now;
        self.memory_at = machine.tick + 1;
        let pressure = match memory.pressure {
            crate::machine::Pressure::Normal => 0,
            crate::machine::Pressure::Warning => 1,
            crate::machine::Pressure::Critical => 2,
        };
        machine.level(
            code("memory_pressure"),
            detail::MEMORY_PRESSURE_CHANGED,
            &mut self.memory_pressure,
            Some(pressure),
        );
    }

    /// Each interface's counters under its instance, which its label names by index and name.
    fn fill_machine_interfaces(
        &mut self,
        machine: &mut MachineValues<'_>,
        interfaces: &[crate::interfaces::Interface],
    ) {
        let mut left_out = 0_u64;
        for interface in interfaces {
            let found = slot_met(
                &mut self.interfaces,
                |slot| slot.index == interface.index && slot.name == interface.name,
                || InterfaceSlot {
                    index: interface.index,
                    name: interface.name,
                    counters: [0; INTERFACE_COUNTERS],
                    at: 0,
                },
            );
            let Some(slot) = found else {
                left_out += 1;
                continue;
            };
            let instance = u32_of(slot);
            let first = code("interface_received_bytes");
            machine.label(
                Series {
                    reading: first,
                    instance,
                },
                u64::from(interface.index),
                interface.name.as_str().as_bytes(),
            );
            let now = [
                interface.received_bytes,
                interface.sent_bytes,
                interface.received_packets,
                interface.sent_packets,
                interface.receive_errors,
                interface.send_errors,
                interface.receive_drops,
            ];
            let slot = &mut self.interfaces[slot];
            let baseline = machine.follows(slot.at);
            for (offset, value) in now.into_iter().enumerate() {
                let before = baseline.then_some(slot.counters[offset]);
                machine.counter(first + u16_of(offset), instance, before, value);
            }
            slot.counters = now;
            slot.at = machine.tick + 1;
        }
        let seen = u64::from(u32_of(interfaces.len())) - left_out;
        machine.count(code("interfaces_seen"), seen);
        machine.count(code("interfaces_left_out"), left_out);
    }

    /// The GPU's energy and its time in each state, and each core's time in each state, labeled
    /// with the state's clock where the clock tables give it.
    fn fill_machine_ioreport(
        &mut self,
        machine: &mut MachineValues<'_>,
        reading: &crate::ioreport::IOReportReadings<'_>,
        clock: Option<&crate::clock_states::ClockTables>,
    ) {
        let baseline = machine.follows(self.ioreport_at);
        self.fill_machine_gpu(machine, reading, baseline);
        self.fill_machine_cores(machine, reading.cores, baseline, clock);
        self.ioreport_at = machine.tick + 1;
    }

    fn fill_machine_gpu(
        &mut self,
        machine: &mut MachineValues<'_>,
        reading: &crate::ioreport::IOReportReadings<'_>,
        baseline: bool,
    ) {
        if let Some(now) = reading.gpu_energy_nj {
            machine.channel(
                detail::GPU_CHANNEL,
                detail::GPU_UNIT,
                0,
                &reading.energy_channel,
                b"GPU Energy",
            );
            let before = self.gpu_energy_nj.filter(|_| baseline);
            machine.counter(code("gpu_energy_nj"), 0, before, now);
        }
        self.gpu_energy_nj = reading.gpu_energy_nj;
        let gpu = reading.gpu_active_ns;
        if !gpu.is_empty() {
            machine.channel(
                detail::GPU_CHANNEL,
                detail::GPU_UNIT,
                1,
                &reading.gpu_channel,
                b"GPUPH",
            );
        }
        assert!(gpu.len() <= ACTIVE_STATES_MAX);
        let gpu_baseline = baseline && self.gpu_state_count == gpu.len();
        for (state, &now) in gpu.iter().enumerate() {
            let before = gpu_baseline.then_some(self.gpu_states[state]);
            machine.counter(code("gpu_state_active_ns"), u32_of(state), before, now);
            self.gpu_states[state] = now;
        }
        self.gpu_state_count = gpu.len();
    }

    fn fill_machine_cores(
        &mut self,
        machine: &mut MachineValues<'_>,
        cores: &[crate::ioreport::States],
        baseline: bool,
        clock: Option<&crate::clock_states::ClockTables>,
    ) {
        assert!(cores.len() <= self.cores.len());
        for (core, states) in cores.iter().enumerate() {
            let now = states.active_ns();
            assert!(now.len() <= ACTIVE_STATES_MAX);
            let slot = &mut self.cores[core];
            let core_baseline = baseline && slot.count == now.len();
            let clocks = clock.and_then(|clock| clock.for_states(now.len()));
            if !now.is_empty() {
                machine.channel(
                    detail::CORE_CHANNEL,
                    detail::CORE_UNIT,
                    u32_of(core),
                    &states.channel,
                    states.channel_name(),
                );
                machine.push(
                    detail::CORE_CLOCK_INFERRED,
                    u32_of(core),
                    i64::from(clocks.is_some()),
                );
            }
            for (state, &value) in now.iter().enumerate() {
                let instance = u32_of(core) * CORE_STATE_STRIDE + u32_of(state);
                let series = Series {
                    reading: code("core_state_active_ns"),
                    instance,
                };
                if let Some(&khz) = clocks.and_then(|clocks| clocks.get(state)) {
                    machine.label(series, u64::from(khz), b"");
                }
                let before = core_baseline.then_some(slot.states[state]);
                machine.counter(series.reading, instance, before, value);
                slot.states[state] = value;
            }
            slot.count = now.len();
        }
    }

    /// Each disk's counters under its instance, which its labels name by its driver's and its
    /// medium's registry ids, and whether its read failed, with the scan's state.
    fn fill_machine_disks(
        &mut self,
        machine: &mut MachineValues<'_>,
        disks: &crate::disks::DiskSnapshot,
    ) {
        let state = match disks.state {
            crate::disks::ScanState::Complete => DisksScan::Complete,
            crate::disks::ScanState::Failed => DisksScan::Failed,
            crate::disks::ScanState::Exhausted => DisksScan::Exhausted,
            crate::disks::ScanState::Partial => DisksScan::Partial,
        };
        machine.count(code("disks_scan_state"), state.value());
        let mut left_out = 0_u64;
        for disk in &disks.records[..disks.count] {
            let found = slot_met(
                &mut self.disks,
                |slot| (slot.driver_id, slot.media_id) == (disk.driver_id, disk.media_id),
                || DiskSlot {
                    driver_id: disk.driver_id,
                    media_id: disk.media_id,
                    counters: [None; DISK_COUNTERS],
                    at: 0,
                },
            );
            let Some(slot) = found else {
                left_out += 1;
                continue;
            };
            let instance = u32_of(slot);
            self.fill_machine_disk(machine, disk, slot, instance);
        }
        machine.count(code("disks_left_out"), left_out);
    }

    fn fill_machine_disk(
        &mut self,
        machine: &mut MachineValues<'_>,
        disk: &crate::disks::DiskReading,
        slot: usize,
        instance: u32,
    ) {
        let end = disk
            .name
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(disk.name.len());
        let series = |name| Series {
            reading: code(name),
            instance,
        };
        machine.label(series("disk_read_bytes"), disk.driver_id, &disk.name[..end]);
        machine.label(series("disk_written_bytes"), disk.media_id, b"");
        machine.gauge(code("disk_failed"), instance, Some(u64::from(disk.failed)));
        let now = [
            disk.read_bytes,
            disk.write_bytes,
            disk.read_operations,
            disk.write_operations,
            disk.read_time_ns,
            disk.write_time_ns,
            disk.read_errors,
            disk.write_errors,
        ];
        let slot = &mut self.disks[slot];
        let baseline = machine.follows(slot.at);
        for (offset, name) in [
            "disk_read_bytes",
            "disk_written_bytes",
            "disk_reads",
            "disk_writes",
            "disk_read_ns",
            "disk_write_ns",
            "disk_read_errors",
            "disk_write_errors",
        ]
        .into_iter()
        .enumerate()
        {
            let before = slot.counters[offset].filter(|_| baseline);
            if let Some(value) = now[offset] {
                machine.counter(code(name), instance, before, value);
            }
        }
        slot.counters = now;
        slot.at = machine.tick + 1;
    }

    /// Adds the recorder's CPU and footprint to the machine readings. Its row
    /// may already have left in an earlier block of the sweep.
    pub(crate) fn fill_recording(&self, second: &mut Second, tick: u64) -> u64 {
        let mut machine = MachineValues::new(second, tick);
        let Some(usage) = &self.recording_usage else {
            return 0;
        };
        if usage.has(USER_NS) && usage.has(SYSTEM_NS) {
            match usage.values[USER_NS].checked_add(usage.values[SYSTEM_NS]) {
                Some(cpu_ns) => {
                    machine.push(code("recording_cpu_ns"), 0, sum_kept(cpu_ns, TIME_STEP_NS));
                }
                None => machine.left_out += 1,
            }
        }
        if usage.has(FOOTPRINT_BYTES) {
            machine.push(
                code("recording_footprint_bytes"),
                0,
                usage.values[FOOTPRINT_BYTES],
            );
        }
        machine.left_out
    }

    /// The process rows of the last tick filled that the second had no room for.
    #[cfg(test)]
    pub(crate) fn process_rows_left_out(&self) -> u64 {
        self.process_rows_left_out
    }

    /// The coalitions of the last tick filled that the second had no room for.
    #[cfg(test)]
    pub(crate) fn coalition_rows_left_out(&self) -> u64 {
        self.coalition_rows_left_out
    }

    /// The slot `pid`'s probe for its entry starts at.
    #[cfg(test)]
    pub(crate) fn process_home(&self, pid: i32) -> usize {
        self.processes.home_of(pid)
    }

    /// Fills `second`'s processes and events from what the tick `tick` read of them, whose
    /// identities name their programs in the dictionary `program_number` numbers them in.
    pub(crate) fn fill_processes(
        &mut self,
        second: &mut Second,
        read: &ProcessesRead<'_>,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        self.begin_sweep(second, read, tick, program_number);
        self.receive_block(second, read, tick, program_number);
        self.finish_sweep(read, tick, program_number);
    }

    /// Keep the previous sweep's counters intact until all its queued exits
    /// have been resolved, even when another process has taken over the PID.
    pub(crate) fn begin_sweep(
        &mut self,
        second: &mut Second,
        read: &ProcessesRead<'_>,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        self.recording_usage = None;
        self.processes.events_seen = 0;
        std::mem::swap(&mut self.processes.counters, &mut self.processes.next);
        self.processes.next.clear();
        self.exit_cpu.clear();
        self.processes.replaced.clear();
        self.processes.swept_images.clear();
        self.processes.observed_replaced.clear();
        self.process_rows_left_out = 0;
        // Keep the journal's live identities within the same sweep prefix as the sample.
        let mut processes = read.processes;
        if !PROCESS_ROWS && processes.len() > SECOND_PROCESSES_MAX {
            processes = &processes[..SECOND_PROCESSES_MAX];
        }
        for process in processes {
            self.fill_processes_live(second, read, process, tick, program_number);
        }
    }

    /// Resolve a block in arrival order. The caller can return its input and
    /// output buffers before the next block, including its exit evidence.
    pub(crate) fn receive_block(
        &mut self,
        second: &mut Second,
        read: &ProcessesRead<'_>,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        self.exit_cpu.clear();
        assert_eq!(read.events.len(), read.event_identities.len());
        assert!(read.events.len() <= self.exit_cpu.capacity());
        assert!(second.events.is_empty());
        assert!(read.events.len() <= second.events.capacity());
        for (event, source) in read.events.iter().zip(read.event_identities) {
            self.receive_event(second, read, tick, (event, source), program_number);
        }
    }

    /// A refusal ends the sweep. Discard its unpublished page and identity state together.
    pub(crate) fn receive_staged(
        &mut self,
        second: &mut Second,
        read: &ProcessesRead<'_>,
        tick: u64,
        records: crate::tracker::staging::Records<'_>,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) -> Result<(), recording_files::Refusal> {
        if records.lengths.len() > self.exit_cpu.capacity()
            || records.lengths.len() > second.events.capacity()
        {
            return Err(recording_files::Refusal);
        }

        assert!(second.events.is_empty());
        self.exit_cpu.clear();
        records.visit(|observation| {
            self.receive_event(
                second,
                read,
                tick,
                (&observation.event, &observation.identity),
                program_number,
            );
        })
    }

    fn receive_event(
        &mut self,
        second: &mut Second,
        read: &ProcessesRead<'_>,
        tick: u64,
        (event, source): (&Event, &EventIdentity),
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        self.event_number += 1;
        self.processes.events_seen += 1;
        let mut started =
            |pid| self.fill_processes_started(pid, source.creation, tick, program_number);
        let (kind, (identity, program)) = match event {
            Event::Start { pid, coalition } => {
                let kind = EventKind::Start {
                    coalition: coalition.unwrap_or(0),
                };
                (kind, started(*pid))
            }
            Event::Exec { pid } => (EventKind::Exec, started(*pid)),
            Event::Exit { pid, last, noticed } => {
                assert_eq!(*pid, source.pid);
                let EventCreation::Exit(exit) = source.creation else {
                    unreachable!("an exit's identity is an exit's");
                };
                let exited = (*pid, *noticed, last);
                self.fill_processes_events_exit(
                    second,
                    read,
                    exited,
                    (&exit, tick),
                    program_number,
                );
                return;
            }
        };
        second.events.push(SecondEvent {
            number: self.event_number,
            kind,
            identity,
            program,
            exit: None,
        });
    }

    /// Publish the sweep's names only after all blocks have had the chance
    /// to use the previous names.
    pub(crate) fn finish_sweep(
        &mut self,
        read: &ProcessesRead<'_>,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        if let Some(last) = read.swept.last() {
            assert!(last.events_admitted <= self.processes.events_seen);
        }
        // A path may succeed even when the numeric read fails. Never let a name
        // supply a baseline for counters that were not sampled.
        for observation in read.identities {
            if observation.usage != crate::identity::UsageAvailability::Measured
                && let (Some(creation), Ok(program)) =
                    program_of_identity(observation.identity, program_number)
                && let Some(index) = self.processes.entry(observation.pid)
            {
                if self.processes.notice_after_sweep(index, read.swept) {
                    self.processes
                        .keep_swept_image(index, creation, program, tick);
                } else {
                    self.processes.remember_name(index, creation, program, tick);
                }
            }
        }
        self.processes.keep_alive(read, tick);
    }

    /// Pushes `process`'s row: its counters as changes since the tick before, where the same
    /// creation was read then, or since it started, where it started later, its gauges as read,
    /// and whether its App takes its changes.
    fn fill_processes_live(
        &mut self,
        second: &mut Second,
        read: &ProcessesRead<'_>,
        process: &Process,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        if PROCESS_ROWS && second.processes.len() == second.processes.capacity() {
            self.process_rows_left_out += 1;
            return;
        }
        let Some(pid_index) = self.processes.entry(process.pid) else {
            self.process_rows_left_out += 1;
            return;
        };
        let identity = observation_of(read.identities, process.pid)
            .map_or(IdentityObservation::EMPTY.identity, |observation| {
                observation.identity
            });
        let (creation, program) = program_of_identity(identity, program_number);
        let start = process.usage.awake_ns_at_start;
        let tables = &mut self.processes;
        if tables.read_at[pid_index] != 0
            && tables.unique_ids[pid_index] != 0
            && creation.is_none_or(|id| id.unique_id != tables.unique_ids[pid_index])
        {
            tables.replace(pid_index);
        }
        let identity = identity_of(process.pid, creation, start);
        tables.current[pid_index].identity = Some(identity);
        if PROCESS_ROWS {
            let baseline = match tables.previous(pid_index, creation, tick) {
                Some(previous) => Baseline::Read(previous),
                // Without a creation the next tick cannot identify this baseline.
                None if creation.is_some() && read.started_since(start) => Baseline::Start,
                None => Baseline::Unknown,
            };
            let readings = readings_of(process);
            let usage = tables.usage(pid_index, baseline, start, &readings, Absence::Overflow);
            let row = SecondProcess {
                identity,
                program: program.unwrap_or(PROGRAM_UNREAD),
                usage,
                attribution: attribution_of(baseline.read(), creation, program),
            };
            self.push_process(second, row);
        }
        let tables = &mut self.processes;
        tables.remember(pid_index, creation, start, program.ok(), tick);
        if !tables.observed_unique_ids.is_empty()
            && let Some(creation) = creation
        {
            tables.observe(pid_index, creation, &process.usage);
        }
    }

    fn push_process(&mut self, second: &mut Second, row: SecondProcess) {
        if row.identity.pid == self.recording_pid {
            self.recording_usage = Some(row.usage);
        }
        crate::push_without_growing(&mut second.processes, row);
    }

    /// Only a private trial records final counters and earlier CPU minima.
    pub fn enable_exit_evidence(&mut self) {
        assert_eq!(self.event_number, 0);
        self.record_exit_evidence = true;
        self.processes.observed_enable();
    }

    /// One lifetime observation per exit of the last block, independent of process row room.
    #[must_use]
    pub fn exit_cpu(&self) -> &[ExitCPU] {
        &self.exit_cpu
    }

    pub(super) fn retained_programs(&self) -> impl Iterator<Item = u32> {
        let tables = &self.processes;
        tables
            .active
            .iter()
            .copied()
            .map(crate::usize_from_u32)
            .flat_map(|i| {
                [
                    (tables.read_at[i] != 0).then_some(tables.programs[i]),
                    (tables.named_at[i] != 0).then_some(tables.named_programs[i]),
                ]
            })
            .flatten()
            .chain(tables.swept_images.iter().map(|kept| kept.image.program))
            .chain(self.exit_cpu.iter().filter_map(|exit| exit.program().ok()))
    }

    /// The event of the exit of `pid`, noticed as it was, with its final usage `last`, its
    /// lifetime CPU and the row of its final usage.
    fn fill_processes_events_exit(
        &mut self,
        second: &mut Second,
        read: &ProcessesRead<'_>,
        (pid, noticed, last): (
            i32,
            crate::tracker::Noticed,
            &Result<crate::processes::Usage, Unreadable>,
        ),
        (exit, tick): (&crate::tracker::ExitSource, u64),
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        // An exit with no verified creation names nothing a sweep could match.
        let sweep = exit
            .watched_creation()
            .ok()
            .and_then(|_| observation_of(read.identities, pid));
        let program =
            self.processes
                .observed_program((pid, sweep), exit, last, tick, program_number);
        let lifetime = ExitCPU::new(self.event_number, pid, noticed, exit, last, program);
        // Before the exit's row forgets the pid's read.
        let observed = if self.record_exit_evidence && lifetime.cpu().is_err() {
            exit.watched_lifetime()
                .and_then(|id| self.processes.observed_cpu(pid, id.get(), exit, last))
        } else {
            None
        };
        let start_awake_ns = self.fill_processes_exit(
            second,
            read,
            (pid, sweep),
            (exit, tick),
            last,
            lifetime.program(),
        );
        second
            .events
            .push(lifetime.event(start_awake_ns, self.record_exit_evidence, observed));
        crate::push_without_growing(&mut self.exit_cpu, lifetime);
    }

    /// The identity and program of a start's or an exec's process, with its start where the
    /// tick read the process, remembered so its exit can name its program.
    fn fill_processes_started(
        &mut self,
        pid: i32,
        creation: EventCreation,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) -> (ProcessIdentity, u32) {
        let identity = match creation {
            EventCreation::Program(identity, _) => identity,
            EventCreation::NotApplicable => IdentityObservation::EMPTY.identity,
            EventCreation::Exit(_) => unreachable!("a start's identity is a program's"),
        };
        let (creation, program) = program_of_identity(identity, program_number);
        let read = identity_of(pid, creation, 0);
        let Some(index) = self.processes.entry(pid) else {
            return (read, program.unwrap_or(PROGRAM_UNREAD));
        };
        let current = &mut self.processes.current[index];
        match program {
            Ok(number) => {
                current.named = creation.map(|id| (id, number, self.processes.events_seen - 1));
            }
            Err(reason) => current.unavailable = creation.map(|id| (id, reason)),
        }
        let start = self.processes.live_start(&read, tick).unwrap_or(0);
        (
            identity_of(pid, creation, start),
            program.unwrap_or(PROGRAM_UNREAD),
        )
    }

    /// Return the verified start time for the event even when the row has no room.
    fn fill_processes_exit(
        &mut self,
        second: &mut Second,
        read: &ProcessesRead<'_>,
        (pid, sweep): (i32, Option<&IdentityObservation>),
        (exit, tick): (&crate::tracker::ExitSource, u64),
        last: &Result<crate::processes::Usage, Unreadable>,
        program: Result<u32, ProgramUnavailable>,
    ) -> u64 {
        let creation = exit.identity();
        let last = match (creation, last) {
            (Err(_), Ok(_)) => &Err(Unreadable::Gone),
            _ => last,
        };
        let start = match last {
            Ok(usage) if !exit.overflow.start => usage.awake_ns_at_start,
            _ => 0,
        };
        let mut identity = identity_of(pid, creation.ok(), start);
        let Some(index) = self.processes.entry(pid) else {
            self.process_rows_left_out += 1;
            return identity.start_awake_ns;
        };
        let ended = creation.ok();
        if let Some(ended) = ended {
            self.processes
                .retire_name(index, ended.unique_id, sweep, tick);
        }
        let live = self.processes.current[index].identity;
        if exit.overflow.start
            && ended.is_some()
            && let Some(row) = live.filter(|row| same_process(row, &identity))
        {
            identity.start_awake_ns = row.start_awake_ns;
        }
        let already_seen = ended.is_some() && live == Some(identity);
        let baseline = ended
            .filter(|_| last.is_ok() && !exit.overflow.start)
            .map_or(Baseline::Unknown, |ended| {
                let started = read.started_since(start);
                self.processes.baseline_exited(index, ended, started, tick)
            });
        // No read named the program of a process that exited before one could.
        let program = creation.map_err(program_unavailable).and(program);
        let number = program.unwrap_or(PROGRAM_UNREAD);
        if already_seen {
            return identity.start_awake_ns;
        }
        if PROCESS_ROWS && second.processes.len() == second.processes.capacity() {
            self.process_rows_left_out += 1;
            return identity.start_awake_ns;
        }
        // A later exit in another block may have lost its start clock.
        self.processes.current[index].identity = Some(identity);
        if PROCESS_ROWS {
            let usage = self
                .processes
                .usage_exited(baseline, start, last, exit.overflow);
            let row = SecondProcess {
                identity,
                program: number,
                usage,
                attribution: attribution_of(baseline.read(), ended, program),
            };
            self.push_process(second, row);
        }
        identity.start_awake_ns
    }

    /// The totals of each coalition that count for an App, the one of the program `app_of`
    /// gives it, as changes since the tick before for a coalition read then. The rest hold what a
    /// process read this tick has already counted, so no page has a use for them.
    pub(crate) fn fill_coalitions(
        &mut self,
        second: &mut Second,
        readings: &[Coalition],
        tick: u64,
        app_of: impl Fn(u64) -> Option<CoalitionApp>,
    ) {
        assert!(readings.len() <= self.coalitions_next.capacity());
        self.coalitions_next.clear();
        self.coalition_rows_left_out = 0;
        for coalition in readings {
            self.coalitions_next.push(CoalitionSlot {
                id: coalition.id,
                counters: [
                    coalition.tasks_started,
                    coalition.tasks_exited,
                    coalition.cpu_ns,
                    coalition.interrupt_wakeups,
                    coalition.idle_wakeups,
                    coalition.disk_read_bytes,
                    coalition.disk_written_bytes,
                    coalition.gpu_ns,
                    coalition.energy_nj,
                    coalition.fastest_ns,
                ],
            });
        }
        self.coalitions_next.sort_unstable_by_key(|slot| slot.id);
        let baseline = self.coalitions_at != 0 && self.coalitions_at == tick;
        for now in &self.coalitions_next {
            let Some(app) = app_of(now.id) else {
                continue;
            };
            if second.coalitions.len() == second.coalitions.capacity() {
                self.coalition_rows_left_out += 1;
                continue;
            }
            let before = self
                .coalitions
                .binary_search_by_key(&now.id, |slot| slot.id)
                .ok()
                .filter(|_| baseline)
                .map(|index| self.coalitions[index].counters);
            crate::push_without_growing(
                &mut second.coalitions,
                SecondCoalition {
                    coalition: now.id,
                    program: app.program,
                    usage: coalition_usage(before, &now.counters, app.footprint_bytes),
                },
            );
        }
        std::mem::swap(&mut self.coalitions, &mut self.coalitions_next);
        self.coalitions_at = tick + 1;
    }
}

/// Only the last identity and the last two name outcomes for this PID have meaning
/// after a block is returned. Positions count from the sweep's first event.
#[derive(Default)]
struct Current {
    identity: Option<ProcessIdentity>,
    named: Option<(ProcessCreation, u32, usize)>,
    unavailable: Option<(ProcessCreation, ProgramUnavailable)>,
}

impl<const PROCESS_ROWS: bool> ProcessTables<PROCESS_ROWS> {
    /// Only a live sweep supplies a counter baseline. An event-only process
    /// keeps its identity but never takes space for a full set of counters.
    fn with_room(processes: usize) -> Self {
        let entries = crate::usize_from_u32(crate::processes::PID_MAX.cast_unsigned()) + 1;
        assert!(entries < crate::usize_from_u32(u32::MAX));
        let rows = processes.min(SECOND_PROCESSES_MAX);
        let samples = if PROCESS_ROWS { rows } else { 0 };
        let mut free: Vec<u32> = Vec::with_capacity(entries);
        // The lowest entries are taken first, so a run touches as few pages as it can.
        free.extend((0..entries).rev().map(u32_of));
        Self {
            slots: vec![0; entries.strict_mul(2).next_power_of_two()],
            pids: vec![NO_PID; entries],
            free,
            active: Vec::with_capacity(entries),
            listed_at: vec![0; entries],
            counter_row: vec![0; if PROCESS_ROWS { entries } else { 0 }],
            counters: Vec::with_capacity(samples),
            next: Vec::with_capacity(samples),
            unique_ids: vec![0; entries],
            pid_versions: vec![0; entries],
            starts: vec![0; entries],
            image_since: vec![0; entries],
            programs: vec![0; entries],
            read_at: vec![0; entries],
            named_unique_ids: vec![0; entries],
            named_versions: vec![0; entries],
            named_programs: vec![0; entries],
            named_at: vec![0; entries],
            current: Vec::with_capacity(entries),
            events_seen: 0,
            replaced: Vec::with_capacity(rows),
            displaced: vec![0; entries],
            swept_images: Vec::with_capacity(processes),
            observed_unique_ids: Vec::new(),
            observed_starts: Vec::new(),
            observed_user_ns: Vec::new(),
            observed_system_ns: Vec::new(),
            observed_disputed: Vec::new(),
            observed_displaced: Vec::new(),
            observed_replaced: Vec::new(),
        }
    }

    /// The slot `pid`'s probe starts at.
    fn home_of(&self, pid: i32) -> usize {
        let mask = self.slots.len().strict_sub(1);
        // Fibonacci hashing spreads pids, which come one after another, over the slots.
        let hash = u64::from(pid.cast_unsigned()).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
        match u32::try_from(hash) {
            Ok(hash) => crate::usize_from_u32(hash) & mask,
            Err(error) => unreachable!("{error}"),
        }
    }

    /// The slot of `pid`'s entry, or the empty slot it would take.
    fn slot_of(&self, pid: i32) -> usize {
        let mask = self.slots.len().strict_sub(1);
        let start = self.home_of(pid);
        for probe in 0..self.slots.len() {
            let slot = start.strict_add(probe) & mask;
            let entry = self.slots[slot];
            if entry == 0 || self.pids[crate::usize_from_u32(entry - 1)] == pid {
                return slot;
            }
        }
        unreachable!("the slots are twice the entries, so one is always empty");
    }

    /// `pid`'s entry, taken where it has none, or none where every entry is taken.
    fn entry(&mut self, pid: i32) -> Option<usize> {
        assert!(pid != NO_PID);
        let slot = self.slot_of(pid);
        if self.slots[slot] != 0 {
            return Some(crate::usize_from_u32(self.slots[slot] - 1));
        }
        let entry = crate::usize_from_u32(self.free.pop()?);
        assert_eq!(self.pids[entry], NO_PID);
        self.pids[entry] = pid;
        self.listed_at[entry] = 0;
        self.read_at[entry] = 0;
        self.named_unique_ids[entry] = 0;
        self.named_at[entry] = 0;
        if let Some(unique_id) = self.observed_unique_ids.get_mut(entry) {
            *unique_id = 0;
        }
        if self.current.len() <= entry {
            assert!(entry < self.current.capacity());
            self.current.resize_with(entry + 1, Current::default);
        }
        self.slots[slot] = u32_of(entry) + 1;
        crate::push_without_growing(&mut self.active, u32_of(entry));
        Some(entry)
    }

    /// Frees each entry whose pid the tracker no longer lists, `listing`, and that tick `tick`
    /// neither read nor started, since no later tick asks for its process: it is gone, and its
    /// exit, if any, came in this tick.
    fn keep_alive(&mut self, read: &ProcessesRead<'_>, tick: u64) {
        for &pid in read.listing {
            let slot = self.slot_of(pid);
            if self.slots[slot] != 0 {
                let entry = crate::usize_from_u32(self.slots[slot] - 1);
                self.listed_at[entry] = tick + 1;
            }
        }
        let mut kept_count = 0;
        for position in 0..self.active.len() {
            let entry = crate::usize_from_u32(self.active[position]);
            let pid = self.pids[entry];
            assert_ne!(pid, NO_PID);
            self.keep_alive_name(entry, read.swept, tick);
            self.displaced[entry] = 0;
            self.current[entry] = Current::default();
            if let Some(displaced) = self.observed_displaced.get_mut(entry) {
                *displaced = 0;
            }
            let kept = [
                self.listed_at[entry],
                self.read_at[entry],
                self.named_at[entry],
            ]
            .contains(&(tick + 1));
            if kept {
                self.active[kept_count] = u32_of(entry);
                kept_count += 1;
            } else {
                self.entry_free(pid, entry);
            }
        }
        self.active.truncate(kept_count);
    }

    /// A notice for a process that has already exited must not seed the next
    /// tick's program history. Leave any replacement's notice in place.
    /// A sweep that read this lifetime's name without its counters, `sweep`, names it too, so
    /// its interval stays whole for the sweep's evidence.
    fn retire_name(
        &mut self,
        index: usize,
        unique_id: u64,
        sweep: Option<&IdentityObservation>,
        tick: u64,
    ) {
        let read = self.read_at[index] == tick + 1 && self.unique_ids[index] == unique_id;
        let named = sweep.is_some_and(|sweep| {
            sweep.program().is_some()
                && sweep
                    .creation()
                    .is_some_and(|creation| creation.unique_id == unique_id)
        });
        let swept = read || named;
        if !swept && self.named_unique_ids[index] == unique_id {
            self.named_at[index] = 0;
        }
        let current = &mut self.current[index];
        if current
            .named
            .is_some_and(|(id, _, _)| id.unique_id == unique_id)
        {
            current.named = None;
        }
        if current
            .unavailable
            .is_some_and(|(id, _)| id.unique_id == unique_id)
        {
            current.unavailable = None;
        }
    }

    /// An exec can be queued before the sweep. Give a measured sweep precedence
    /// over that earlier name, including when it saw a replacement at this PID,
    /// and a name read after the sweep read this PID precedence over the sweep.
    fn keep_alive_name(&mut self, index: usize, swept: &[SweptChunk], tick: u64) {
        if self.named_at[index] == tick + 1 {
            return;
        }
        let live = self.read_at[index] == tick + 1;
        if live && self.unique_ids[index] != self.named_unique_ids[index] {
            // The displaced start was available to this tick's exits only.
            self.named_at[index] = 0;
        }
        let later = self.notice_after_sweep(index, swept);
        if live && let Some(number) = known(self.programs[index]) {
            let creation = ProcessCreation {
                unique_id: self.unique_ids[index],
                pid_version: self.pid_versions[index],
            };
            if !later {
                self.remember_name(index, creation, number, tick);
                return;
            }
            self.keep_swept_image(index, creation, number, tick);
        }
        if let Some((id, number, _)) = self.current[index].named
            && (later || !live || self.unique_ids[index] == id.unique_id)
        {
            self.remember_name(index, id, number, tick);
        }
    }

    /// Keeps the image the sweep read at `index` for this tick's evidence, dated from the name
    /// retained before it, since a notice read after the sweep takes its place.
    fn keep_swept_image(
        &mut self,
        index: usize,
        creation: ProcessCreation,
        program: u32,
        tick: u64,
    ) {
        let image = self.measured_image(index, creation, program, tick);
        crate::push_without_growing(
            &mut self.swept_images,
            SweptImage {
                entry: index,
                unique_id: creation.unique_id,
                image,
            },
        );
    }

    /// The image this tick's sweep read at `index` for `creation`, where a later notice took
    /// its place.
    fn swept_image(&self, index: usize, creation: ProcessCreation) -> Option<Image> {
        self.swept_images
            .iter()
            .find(|kept| {
                kept.entry == index
                    && kept.unique_id == creation.unique_id
                    && kept.image.pid_version == creation.pid_version
            })
            .map(|kept| kept.image)
    }

    /// Whether this tick's newest named notice for `index`'s pid was read after the chunk of the
    /// sweep that read the pid. A pid with no such notice searches no chunk.
    fn notice_after_sweep(&self, index: usize, swept: &[SweptChunk]) -> bool {
        let Some((_, _, position)) = self.current[index].named else {
            return false;
        };
        let pid = self.pids[index];
        let Some(chunk) = swept.get(swept.partition_point(|chunk| chunk.last_pid < pid)) else {
            return false;
        };
        position >= chunk.events_admitted
    }

    /// Frees `pid`'s entry `entry`, and places each entry of the slots after its own again, up
    /// to an empty slot, so none is left behind an empty slot its probe would stop at.
    fn entry_free(&mut self, pid: i32, entry: usize) {
        let mask = self.slots.len().strict_sub(1);
        let emptied = self.slot_of(pid);
        assert_eq!(crate::usize_from_u32(self.slots[emptied]), entry + 1);
        self.slots[emptied] = 0;
        self.pids[entry] = NO_PID;
        assert!(self.free.len() < self.free.capacity());
        self.free.push(u32_of(entry));
        for probe in 1..self.slots.len() {
            let slot = emptied.strict_add(probe) & mask;
            let moved = self.slots[slot];
            if moved == 0 {
                return;
            }
            self.slots[slot] = 0;
            let home = self.slot_of(self.pids[crate::usize_from_u32(moved - 1)]);
            self.slots[home] = moved;
        }
    }

    /// The read of the process `creation` names at pid `index` at the tick before, as the App
    /// rule finds it: a read at that tick of the same unique id, where the creation was read.
    fn previous(
        &self,
        index: usize,
        creation: Option<ProcessCreation>,
        tick: u64,
    ) -> Option<Previous> {
        let creation = creation.filter(|creation| creation.unique_id != 0)?;
        let read_before = self.read_at[index] != 0 && self.read_at[index] == tick;
        if !read_before || self.unique_ids[index] != creation.unique_id {
            return None;
        }
        Some(Previous {
            row: PreviousRow::Table(index),
            creation: ProcessCreation {
                unique_id: self.unique_ids[index],
                pid_version: self.pid_versions[index],
            },
            start: self.starts[index],
            program: self.programs[index],
        })
    }

    /// Retire the last read of this creation. The sample can also take a counter
    /// baseline from a read displaced by another creation in this sweep.
    fn take_previous_exited(
        &mut self,
        index: usize,
        ended: ProcessCreation,
        tick: u64,
    ) -> Option<Previous> {
        if let Some(previous) = self.previous(index, Some(ended), tick) {
            // Both writers retire the exited creation. Never retire its replacement.
            self.read_at[index] = 0;
            return Some(previous);
        }
        if !PROCESS_ROWS {
            return None;
        }
        let (place, replaced) = self.displaced_read(index, ended.unique_id)?;
        if replaced.read_at != tick {
            return None;
        }
        Some(Previous {
            row: PreviousRow::Replaced(place),
            creation: ProcessCreation {
                unique_id: replaced.unique_id,
                pid_version: replaced.pid_version,
            },
            start: replaced.start,
            program: replaced.program,
        })
    }

    /// What the changes of the exited process `ended` at pid `index` are taken since. One that
    /// `started` after the tick before used all of its final reading since then, unless this
    /// tick's live row holds part of it or a read of it was displaced past the room.
    fn baseline_exited(
        &mut self,
        index: usize,
        ended: ProcessCreation,
        started: bool,
        tick: u64,
    ) -> Baseline {
        if let Some(previous) = self.take_previous_exited(index, ended, tick) {
            return Baseline::Read(previous);
        }

        let read_live =
            self.read_at[index] == tick + 1 && self.unique_ids[index] == ended.unique_id;
        if started && !read_live && self.displaced[index] != u16::MAX {
            Baseline::Start
        } else {
            Baseline::Unknown
        }
    }

    /// The counters a process of `start` had at `baseline`, or why its changes are unknown.
    fn counters_at(&self, baseline: Baseline, start: u64) -> Result<[i64; COUNTERS], Absence> {
        match baseline {
            Baseline::Read(previous) if previous.start != start => Err(Absence::OtherCreation),
            Baseline::Read(previous) => Ok(match previous.row {
                PreviousRow::Table(index) => {
                    self.counters[crate::usize_from_u32(self.counter_row[index])]
                }
                PreviousRow::Replaced(place) => {
                    self.counters[crate::usize_from_u32(self.replaced[place].counter_row)]
                }
            }),
            Baseline::Start => Ok([0; COUNTERS]),
            Baseline::Unknown => Err(Absence::NoBaseline),
        }
    }

    /// Keeps the read at pid `index`, which a live read of another creation is about to take
    /// the place of, for an exit of it later in the tick. Past the room, the exit has no
    /// baseline.
    fn replace(&mut self, index: usize) {
        if self.replaced.len() == self.replaced.capacity() {
            self.displaced[index] = u16::MAX;
            return;
        }
        self.displaced[index] = u16_of(self.replaced.len() + 1);
        self.replaced.push(Replaced {
            read_at: self.read_at[index],
            unique_id: self.unique_ids[index],
            pid_version: self.pid_versions[index],
            start: self.starts[index],
            program: self.programs[index],
            counter_row: if PROCESS_ROWS {
                self.counter_row[index]
            } else {
                0
            },
        });
    }

    /// A live process's readings, counters as changes since `baseline`, where its start agrees,
    /// a reading `read` lacks withheld as past an `i64`, and keeps them for the next tick.
    fn usage(
        &mut self,
        index: usize,
        baseline: Baseline,
        start: u64,
        read: &[Option<i64>; PROCESS_READINGS],
        missing: Absence,
    ) -> Usage<PROCESS_READINGS> {
        let values = usage_since(self.counters_at(baseline, start), read, missing);
        self.counter_row[index] = u32_of(self.next.len());
        let counters = std::array::from_fn(|i| read[i].unwrap_or(NO_COUNTER));
        crate::push_without_growing(&mut self.next, counters);
        values
    }

    /// An exited process's readings, counters as changes since `baseline`.
    fn usage_exited(
        &self,
        baseline: Baseline,
        start: u64,
        last: &Result<crate::processes::Usage, Unreadable>,
        overflow: crate::processes::UsageOverflow,
    ) -> Usage<PROCESS_READINGS> {
        let usage = match last {
            Ok(usage) => usage,
            Err(error) => {
                let reason = match error {
                    Unreadable::Gone => Absence::ExitUnknown,
                    Unreadable::Refused => Absence::Refused,
                };
                let mut values = Usage::read([0; PROCESS_READINGS]);
                for reading in 0..PROCESS_READINGS {
                    values.withhold(reading, reason);
                }
                return values;
            }
        };

        let before = self.counters_at(baseline, start);
        let readings = exit_readings(usage);
        let mut values = usage_since(before, &readings, Absence::Gone);
        if overflow.user || readings[USER_NS].is_none() {
            values.withhold(USER_NS, Absence::Overflow);
        }
        if overflow.system || readings[SYSTEM_NS].is_none() {
            values.withhold(SYSTEM_NS, Absence::Overflow);
        }
        if readings[FASTEST_NS].is_none() {
            values.withhold(FASTEST_NS, Absence::Overflow);
        }

        values
    }

    /// Remembers the creation, start and program of the process read live at pid `index`.
    fn remember(
        &mut self,
        index: usize,
        creation: Option<ProcessCreation>,
        start: u64,
        program: Option<u32>,
        tick: u64,
    ) {
        if self.read_at[index] != 0
            && self.starts[index] != start
            && creation.is_some_and(|id| id.unique_id == self.unique_ids[index])
        {
            self.named_at[index] = 0;
        }
        self.unique_ids[index] = creation.map_or(0, |creation| creation.unique_id);
        self.pid_versions[index] = creation.map_or(0, |creation| creation.pid_version);
        self.starts[index] = start;
        self.programs[index] = program.unwrap_or(PROGRAM_UNREAD);
        self.read_at[index] = tick + 1;
    }

    fn remember_name(&mut self, index: usize, creation: ProcessCreation, program: u32, tick: u64) {
        assert_ne!(creation.unique_id, 0);
        self.image_since[index] = self
            .measured_image(index, creation, program, tick)
            .first_tick;
        self.named_unique_ids[index] = creation.unique_id;
        self.named_versions[index] = creation.pid_version;
        self.named_programs[index] = program;
        self.named_at[index] = tick + 1;
    }

    fn image(&self, index: usize, creation: ProcessCreation) -> Option<Image> {
        (self.named_at[index] != 0
            && self.named_unique_ids[index] == creation.unique_id
            && self.named_versions[index] == creation.pid_version)
            .then(|| Image {
                pid_version: creation.pid_version,
                program: self.named_programs[index],
                first_tick: self.image_since[index],
                last_tick: self.named_at[index] - 1,
            })
    }

    fn measured_image(
        &self,
        index: usize,
        creation: ProcessCreation,
        program: u32,
        tick: u64,
    ) -> Image {
        let mut image = Image::at(creation.pid_version, program, tick);
        if let Some(before) = self.image(index, creation)
            && before.program == program
            && before.last_tick + 1 >= tick
        {
            image.first_tick = before.first_tick;
        }
        image
    }

    fn known_start(&self, index: usize, unique_id: u64) -> Option<u64> {
        if self.read_at[index] != 0 && self.unique_ids[index] == unique_id {
            return Some(self.starts[index]);
        }
        self.displaced_read(index, unique_id)
            .map(|(_, prior)| prior.start)
    }

    /// The start guard and the counter baseline must select the same creation.
    fn displaced_read(&self, index: usize, unique_id: u64) -> Option<(usize, &Replaced)> {
        let place = usize::from(self.displaced[index].checked_sub(1)?);
        let prior = self.replaced.get(place)?;
        (prior.unique_id == unique_id).then_some((place, prior))
    }

    /// Prefer a direct measurement, this tick's notices and then `sweep`, the sweep's read of
    /// `pid`, then a retained name for this exact image.
    fn observed_program(
        &self,
        (pid, sweep): (i32, Option<&IdentityObservation>),
        exit: &crate::tracker::ExitSource,
        last: &Result<crate::processes::Usage, Unreadable>,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) -> Result<Image, ProgramUnavailable> {
        let ended = exit.watched_creation().map_err(program_unavailable)?;
        let entry = self.slots[self.slot_of(pid)];
        let index = entry.checked_sub(1).map(crate::usize_from_u32);
        let start = last
            .as_ref()
            .ok()
            .filter(|_| !exit.overflow.start)
            .map(|usage| usage.awake_ns_at_start);
        if index
            .is_some_and(|i| self.displaced[i] == u16::MAX && self.unique_ids[i] != ended.unique_id)
        {
            return Err(ProgramUnavailable::Exhausted);
        }
        let prior = index.and_then(|index| self.known_start(index, ended.unique_id));
        if prior
            .zip(start)
            .is_some_and(|(prior, start)| prior != start)
        {
            return Err(ProgramUnavailable::Changed);
        }
        let current = index.map(|i| &self.current[i]);
        let named = current
            .and_then(|current| current.named)
            .map(|(id, number, _)| (Some(id), Ok(number)));
        let unavailable = current
            .and_then(|current| current.unavailable)
            .map(|(id, reason)| (Some(id), Err(reason)));
        let live =
            sweep.map(|observation| program_of_identity(observation.identity, program_number));
        let mut reason = None;
        for (creation, program) in [named, unavailable, live].into_iter().flatten() {
            if creation == Some(ended) {
                match program {
                    Ok(number) => {
                        return Ok(index.map_or_else(
                            || Image::at(ended.pid_version, number, tick),
                            |index| self.measured_image(index, ended, number, tick),
                        ));
                    }
                    Err(error) => reason = Some(error),
                }
            } else if creation.is_some() {
                reason.get_or_insert(ProgramUnavailable::Changed);
            }
        }

        if let Some(index) = index {
            return self
                .image(index, ended)
                .ok_or(reason.unwrap_or(ProgramUnavailable::Gone));
        }
        Err(reason.unwrap_or(ProgramUnavailable::Unsupported))
    }

    /// Takes the room for each entry's last read that a creation named, which only a run that
    /// records exit evidence keeps.
    fn observed_enable(&mut self) {
        assert!(self.observed_unique_ids.is_empty());
        let entries = self.pids.len();
        self.observed_unique_ids = vec![0; entries];
        self.observed_starts = vec![0; entries];
        self.observed_user_ns = vec![0; entries];
        self.observed_system_ns = vec![0; entries];
        self.observed_disputed = vec![false; entries];
        self.observed_displaced = vec![0; entries];
        self.observed_replaced = Vec::with_capacity(self.replaced.capacity());
    }

    /// Keeps `usage`, the read of `creation` at pid `index`, as its last, and the read of another
    /// creation it takes the place of for an exit of that one later in the tick. Past the room,
    /// that exit has none.
    fn observe(
        &mut self,
        index: usize,
        creation: ProcessCreation,
        usage: &crate::processes::Usage,
    ) {
        assert_ne!(creation.unique_id, 0);
        let kept = self.observed_at(index);
        if kept.unique_id == creation.unique_id {
            self.observed_disputed[index] |= Self::observe_contradicts(kept, usage);
        } else {
            self.observed_disputed[index] = false;
        }
        if kept.unique_id != 0 && kept.unique_id != creation.unique_id {
            if self.observed_replaced.len() == self.observed_replaced.capacity() {
                self.observed_displaced[index] = u16::MAX;
            } else {
                self.observed_replaced.push(kept);
                self.observed_displaced[index] = u16_of(self.observed_replaced.len());
            }
        }
        self.observed_unique_ids[index] = creation.unique_id;
        self.observed_starts[index] = usage.awake_ns_at_start;
        self.observed_user_ns[index] = usage.user_ns;
        self.observed_system_ns[index] = usage.system_ns;
    }

    /// Whether `usage` cannot be a later read of the process `kept` read, since its start differs
    /// or a CPU time went back.
    fn observe_contradicts(kept: ObservedCPU, usage: &crate::processes::Usage) -> bool {
        kept.start != usage.awake_ns_at_start
            || usage.user_ns < kept.user_ns
            || usage.system_ns < kept.system_ns
    }

    /// The last read kept at pid `index`, of unique id zero where none is.
    fn observed_at(&self, index: usize) -> ObservedCPU {
        ObservedCPU {
            unique_id: self.observed_unique_ids[index],
            start: self.observed_starts[index],
            user_ns: self.observed_user_ns[index],
            system_ns: self.observed_system_ns[index],
            disputed: self.observed_disputed[index],
        }
    }

    /// The user and system time of the last read at `pid` that named the process with unique id
    /// `unique_id`, its own or the one a read of another creation took the place of this tick,
    /// none where none is kept or the final read's start disagrees with the read's.
    fn observed_cpu(
        &self,
        pid: i32,
        unique_id: u64,
        exit: &crate::tracker::ExitSource,
        last: &Result<crate::processes::Usage, Unreadable>,
    ) -> Option<[u64; 2]> {
        assert_ne!(unique_id, 0);
        assert!(!self.observed_unique_ids.is_empty());
        let index = crate::usize_from_u32(self.slots[self.slot_of(pid)].checked_sub(1)?);
        let observed = if self.observed_unique_ids[index] == unique_id {
            self.observed_at(index)
        } else {
            let place = usize::from(self.observed_displaced[index].checked_sub(1)?);
            let replaced = *self.observed_replaced.get(place)?;
            if replaced.unique_id != unique_id {
                return None;
            }
            replaced
        };
        if observed.disputed {
            return None;
        }
        let final_start = last
            .as_ref()
            .ok()
            .filter(|_| !exit.overflow.start)
            .map(|usage| usage.awake_ns_at_start);
        if final_start.is_some_and(|final_start| final_start != observed.start) {
            return None;
        }
        Some([observed.user_ns, observed.system_ns])
    }

    /// An exit can add another row for this PID after an exec. Only the sweep
    /// independently dated the process while it was live.
    fn live_start(&self, identity: &ProcessIdentity, tick: u64) -> Option<u64> {
        let entry = self.slots[self.slot_of(identity.pid)].checked_sub(1)?;
        let index = crate::usize_from_u32(entry);
        (identity.unique_id != 0
            && self.read_at[index] == tick + 1
            && self.unique_ids[index] == identity.unique_id)
            .then_some(self.starts[index])
    }
}

/// What a process's changes are taken since.
#[derive(Clone, Copy)]
enum Baseline {
    /// Its read at the tick before.
    Read(Previous),
    /// Its start after the tick before, when each of its counters was zero.
    Start,
    Unknown,
}

impl Baseline {
    fn read(self) -> Option<Previous> {
        match self {
            Self::Read(previous) => Some(previous),
            Self::Start | Self::Unknown => None,
        }
    }
}

/// A process's read at the tick before: in the pid's own tables, or in the reads a live read of
/// another creation took the place of this tick.
#[derive(Clone, Copy)]
struct Previous {
    row: PreviousRow,
    creation: ProcessCreation,
    start: u64,
    program: u32,
}

#[derive(Clone, Copy)]
enum PreviousRow {
    Table(usize),
    Replaced(usize),
}

/// An image the sweep read at entry `entry` for creation `unique_id`, which a notice read after
/// the sweep took the place of in the entry's retained name.
#[derive(Clone, Copy)]
struct SweptImage {
    entry: usize,
    unique_id: u64,
    image: Image,
}

/// The creation and start of a read, and the user and system time it saw, as the native read
/// gives them whole.
#[derive(Clone, Copy)]
struct ObservedCPU {
    unique_id: u64,
    start: u64,
    user_ns: u64,
    system_ns: u64,
    disputed: bool,
}

/// A pid's read that a live read of another creation took the place of in this tick.
#[derive(Clone, Copy)]
struct Replaced {
    read_at: u64,
    unique_id: u64,
    pid_version: i32,
    start: u64,
    program: u32,
    counter_row: u32,
}

/// What a tick read of its processes: each live process's reading and identity, in order of
/// pid, and the tick's events with the identity each named.
pub(crate) struct ProcessesRead<'tick> {
    pub processes: &'tick [Process],
    pub identities: &'tick [IdentityObservation],
    pub events: &'tick [Event],
    pub event_identities: &'tick [EventIdentity],
    /// The pids the tracker last listed, whose state the fill keeps.
    pub listing: &'tick [i32],
    /// Where each chunk of the identity sweep ended, in order of pid.
    pub swept: &'tick [SweptChunk],
    /// The awake clock at the start of the tick before, none where the tick follows none.
    pub before_awake_ns: Option<u64>,
}

impl ProcessesRead<'_> {
    /// Whether a process of `start` started after the tick before, so every counter it has now
    /// grew from zero since then.
    fn started_since(&self, start: u64) -> bool {
        self.before_awake_ns.is_some_and(|before| start >= before)
    }
}

/// A process's readings in their steps, counters as changes since `before`, withheld where that
/// gives a reason instead, gauges as read, and a reading `read` lacks withheld for `missing`.
fn usage_since(
    before: Result<[i64; COUNTERS], Absence>,
    read: &[Option<i64>; PROCESS_READINGS],
    missing: Absence,
) -> Usage<PROCESS_READINGS> {
    let now = read.map(|value| value.unwrap_or(0));
    let mut values = Usage::read(now);
    for gauge in COUNTERS..PROCESS_READINGS {
        values.values[gauge] = gauge_kept(now[gauge], PROCESS_STEPS[gauge]);
    }
    for (reading, value) in read.iter().enumerate() {
        if value.is_none() {
            values.withhold(reading, missing);
        }
    }
    for counter in 0..COUNTERS {
        if !values.has(counter) {
            continue;
        }
        match before {
            Err(absence) => values.withhold(counter, absence),
            Ok(before) if before[counter] == NO_COUNTER => {
                values.withhold(counter, Absence::NoBaseline);
            }
            Ok(before) => match now[counter].checked_sub(before[counter]) {
                Some(change) if change >= 0 => {
                    let step = PROCESS_STEPS[counter];
                    let left_before = before[counter].rem_euclid(step);
                    values.values[counter] = change_kept(change, left_before, step);
                }
                Some(_) | None => values.withhold(counter, Absence::WentBack),
            },
        }
    }
    values
}

/// Gives each process row of `second` the entry of the program that started it.
fn fill_starters(second: &mut Second, starter_of: impl Fn(&ProcessIdentity) -> Option<u32>) {
    assert!(second.starters.is_empty());
    for process in &second.processes {
        let starter = starter_of(&process.identity).unwrap_or(PROGRAM_UNREAD);
        crate::push_without_growing(&mut second.starters, starter);
    }
}

/// Whether a process's App takes its changes, by the App rule: `previous` is its read at the
/// tick before, and `creation` and `program` its read now.
fn attribution_of(
    previous: Option<Previous>,
    creation: Option<ProcessCreation>,
    program: Result<u32, ProgramUnavailable>,
) -> Attribution {
    let unread = program.err();
    let previous = previous.map(|previous| ProgramRead {
        creation: Some(model_creation(previous.creation)),
        program: known(previous.program),
    });
    let selected = ProgramRead {
        creation: creation.map(model_creation),
        program: program.ok(),
    };
    match (derive_app_attribution(previous.as_ref(), &selected), unread) {
        (None, None) => Attribution::App,
        (Some(Unavailable::Exec), None) => Attribution::WithheldAcrossExec,
        (Some(Unavailable::Program), Some(reason)) => Attribution::ProgramUnread(reason),
        (rule, unread) => unreachable!("the App rule gives {rule:?} for a program {unread:?}"),
    }
}

fn model_creation(creation: ProcessCreation) -> Creation {
    Creation {
        unique_id: creation.unique_id,
        pid_version: creation.pid_version,
    }
}

/// A program entry the fill keeps, none where it is the unread program's.
fn known(program: u32) -> Option<u32> {
    (program != PROGRAM_UNREAD).then_some(program)
}

/// The creation and program entry an identity names, or why its program was not read.
fn program_of_identity(
    identity: crate::identity::ProcessIdentity,
    program_number: &impl Fn(ProgramReference) -> u32,
) -> (Option<ProcessCreation>, Result<u32, ProgramUnavailable>) {
    match identity {
        crate::identity::ProcessIdentity::Measured { creation, .. }
        | crate::identity::ProcessIdentity::Unavailable {
            creation: Some(creation),
            ..
        } if creation.unique_id == 0 => (None, Err(ProgramUnavailable::Invalid)),
        crate::identity::ProcessIdentity::Measured { creation, program } => {
            (Some(creation), Ok(program_number(program)))
        }
        crate::identity::ProcessIdentity::Unavailable { creation, reason } => {
            (creation, Err(program_unavailable(reason)))
        }
    }
}

/// Why an identity names no program, as the App rule names it.
pub(super) fn program_unavailable(reason: IdentityUnavailable) -> ProgramUnavailable {
    match reason {
        IdentityUnavailable::Refused => ProgramUnavailable::Refused,
        IdentityUnavailable::Gone => ProgramUnavailable::Gone,
        IdentityUnavailable::Unsupported => ProgramUnavailable::Unsupported,
        IdentityUnavailable::Changed => ProgramUnavailable::Changed,
        IdentityUnavailable::Invalid => ProgramUnavailable::Invalid,
        IdentityUnavailable::Exhausted => ProgramUnavailable::Exhausted,
    }
}

/// Whether two identities name one process: its pid, unique id and pid version.
fn same_process(left: &ProcessIdentity, right: &ProcessIdentity) -> bool {
    left.unique_id != 0
        && (left.pid, left.unique_id, left.pid_version)
            == (right.pid, right.unique_id, right.pid_version)
}

/// The values of one second's whole-Mac readings and labels as the fill pushes them, counting
/// those past the second's room.
struct MachineValues<'second> {
    second: &'second mut Second,
    tick: u64,
    left_out: u64,
    counts: [(u16, u64); COUNTS_MAX],
    count: usize,
}

// Two interface counts, two disk counts, five process and event counts and two row counts.
// The machine loss count itself follows them.
const COUNTS_MAX: usize = 2 + 2 + 5 + 2;
const _: () = assert!(COUNTS_MAX < MACHINE_VALUES_PER_SECOND_MAX);

// A process that disappeared or refused a read supplied no value to drop.
const LOSS_COUNTS: [u16; 4] = [
    code("process_rows_left_out"),
    code("coalition_rows_left_out"),
    code("interfaces_left_out"),
    code("disks_left_out"),
];

impl<'second> MachineValues<'second> {
    fn new(second: &'second mut Second, tick: u64) -> Self {
        assert!(second.machine.capacity() >= MACHINE_VALUES_PER_SECOND_MAX);
        Self {
            second,
            tick,
            left_out: 0,
            counts: [(0, 0); COUNTS_MAX],
            count: 0,
        }
    }

    /// Whether a table last read at `at` was read at the tick before.
    fn follows(&self, at: u64) -> bool {
        at != 0 && at == self.tick
    }

    fn push(&mut self, reading: u16, instance: u32, value: i64) {
        if self.second.machine.len() < MACHINE_VALUES_PER_SECOND_MAX {
            self.second.machine.push(MachineValue {
                series: Series { reading, instance },
                value,
            });
        } else {
            self.left_out += 1;
        }
    }

    /// Keep the counts apart until the last value is in, so even a full tick can say
    /// how much it lost.
    fn count(&mut self, reading: u16, count: u64) {
        self.counts[self.count] = (reading, count);
        self.count += 1;
    }

    /// Count displaced values as well as those refused earlier.
    fn finish(mut self, stream: Option<&crate::tracker::stream::Interval>) -> u64 {
        let values = &mut self.second.machine;
        let room = MACHINE_VALUES_PER_SECOND_MAX.strict_sub(self.count.strict_add(1));
        if values.len() > room {
            self.left_out += u64::from(u32_of(values.len() - room));
            values.truncate(room);
        }
        // Preserve the sample's omission counters on disk. For Settings,
        // count losses at the source that actually supplies the event list.
        let mut dropped = stream.map_or(0, |interval| {
            interval
                .dropped_starts
                .saturating_add(interval.dropped_execs)
                .saturating_add(interval.dropped_exits)
        });
        for index in 0..self.count {
            let (reading, count) = self.counts[index];
            if LOSS_COUNTS.contains(&reading)
                || (stream.is_none() && EVENT_OMISSIONS.contains(&reading))
            {
                dropped = dropped.saturating_add(count);
            }
            self.gauge(reading, 0, Some(count));
        }
        self.gauge(code("machine_values_left_out"), 0, Some(self.left_out));
        dropped.saturating_add(self.left_out)
    }

    /// A counter's change from `before`, none where there is no value before or it went back.
    fn counter(&mut self, reading: u16, instance: u32, before: Option<u64>, now: u64) {
        match before.map(|before| change(before, now, machine_step(reading))) {
            Some(Ok(change)) => self.push(reading, instance, change),
            Some(Err(Absence::Overflow)) => self.left_out += 1,
            Some(Err(Absence::WentBack)) | None => {}
            Some(Err(_)) => unreachable!("a counter change can only reset or overflow"),
        }
    }

    /// Record the original `IOReport` identity and unit alongside the normalized values.
    fn channel(
        &mut self,
        reading: u16,
        unit: u16,
        instance: u32,
        channel: &crate::ioreport::ChannelIdentity,
        name: &[u8],
    ) {
        self.label(Series { reading, instance }, channel.driver_id, name);
        self.push(reading, instance, channel.channel_id.cast_signed());
        self.push(unit, instance, channel.unit.cast_signed());
    }

    /// Keep a change only when the two ticks on either side both read this level.
    fn level(&mut self, reading: u16, changed: u16, previous: &mut Option<u8>, now: Option<u8>) {
        if let Some(level) = now {
            self.push(reading, 0, i64::from(level));
            if self.second.tick.elapsed_ns.is_some() && previous.is_some_and(|old| old != level) {
                self.push(changed, 0, i64::from(level));
            }
        }
        *previous = now;
    }

    /// A gauge as read, none where it was not read or passes an `i64`, which is counted.
    fn gauge(&mut self, reading: u16, instance: u32, value: Option<u64>) {
        match value.map(i64::try_from) {
            Some(Ok(value)) => self.push(reading, instance, value),
            Some(Err(_)) => self.left_out += 1,
            None => {}
        }
    }

    fn float(&mut self, reading: u16, instance: u32, value: Option<f64>) {
        if let Some(value) = value {
            self.push(reading, instance, value.to_bits().cast_signed());
        }
    }

    fn label(&mut self, series: Series, number: u64, text: &[u8]) {
        let second = &mut *self.second;
        let room = second.label_text.capacity() - second.label_text.len();
        if second.labels.len() == second.labels.capacity() || text.len() > room {
            self.left_out += 1;
            return;
        }
        let start = u32_of(second.label_text.len());
        second.label_text.extend_from_slice(text);
        second.labels.push(Label {
            series,
            number,
            text: start..u32_of(second.label_text.len()),
        });
    }
}

fn core_clocks<'a>(
    system: &'a crate::system::System,
    cores: &[crate::ioreport::States],
) -> Option<&'a crate::clock_states::ClockTables> {
    let counts = system.machine.levels?.map(|level| level.logical_cpus);
    let names = cores.iter().map(crate::ioreport::States::channel_name);
    system.clock().filter(|_| core_order(counts, names))
}

/// The clock reader places slower cores first. An incomplete list could move a
/// faster core into the slower group even after sorting the channel names.
fn core_order<'a>([fast, slow]: [u32; 2], names: impl ExactSizeIterator<Item = &'a [u8]>) -> bool {
    let Ok(count) = u32::try_from(names.len()) else {
        return false;
    };
    fast > 0
        && slow > 0
        && fast.checked_add(slow) == Some(count)
        && names.enumerate().all(|(index, name)| {
            if u32_of(index) < slow {
                name.starts_with(b"ECPU") || name.starts_with(b"MCPU")
            } else {
                name.starts_with(b"PCPU")
            }
        })
}

fn fill_machine_temperatures(machine: &mut MachineValues<'_>, readings: &[(u32, Option<f32>)]) {
    // A reader leaves out a list whose age is missing, since some recordings repeat a list for
    // up to ten seconds.
    machine.push(detail::TEMPERATURE_AGE_NS, 0, 0);
    machine.push(
        detail::TEMPERATURE_COUNT,
        0,
        i64::from(u32_of(readings.len())),
    );
    for &(key, celsius) in readings {
        let value = celsius.map_or(-1, |value| i64::from(celsius_kept(value).to_bits()));
        machine.push(detail::TEMPERATURE_CELSIUS, key, value);
    }
}

fn fill_machine_smc(machine: &mut MachineValues<'_>, reading: &crate::smc::SmcReadings<'_>) {
    machine.push(
        detail::SENSOR_LIST_COMPLETE,
        0,
        i64::from(reading.enumeration_complete),
    );
    for (instance, key, measured, expected) in [
        (
            detail::SOC,
            reading.soc_key,
            reading.soc_measured,
            reading.soc_expected,
        ),
        (
            detail::CPU,
            reading.cpu_key,
            reading.cpu_measured,
            reading.cpu_expected,
        ),
        (
            detail::GPU,
            reading.gpu_key,
            reading.gpu_measured,
            reading.gpu_expected,
        ),
    ] {
        assert!(measured <= expected);
        machine.push(detail::SENSORS_EXPECTED, instance, i64::from(expected));
        machine.push(detail::SENSORS_MEASURED, instance, i64::from(measured));
        machine.gauge(detail::SENSOR_KEY, instance, key.map(u64::from));
    }
    machine.float(code("power_watts"), 0, reading.power_watts.map(f64::from));
    for (name, hottest) in [
        ("soc_celsius", reading.soc_celsius),
        ("cpu_celsius", reading.cpu_celsius),
        ("gpu_celsius", reading.gpu_celsius),
    ] {
        let kept = hottest.map(|celsius| f64::from(celsius_kept(celsius)));
        machine.float(code(name), 0, kept);
    }
    machine.gauge(detail::FANS_EXPECTED, 0, reading.fan_count.map(u64::from));
    for (fan, &rpm) in reading.fan_rpm.iter().enumerate() {
        machine.float(code("fan_rpm"), u32_of(fan), rpm.map(f64::from));
    }
}

fn fill_machine_battery(machine: &mut MachineValues<'_>, battery: &crate::battery::BatteryReading) {
    let age = machine
        .second
        .tick
        .continuous_ns
        .strict_sub(battery.source_continuous_ns);
    machine.gauge(detail::BATTERY_AGE_NS, 0, Some(age));
    if let Some(id) = battery.registry_id {
        machine.push(detail::BATTERY_REGISTRY_ID, 0, id.cast_signed());
    }
    for (name, value) in [
        ("battery_charge_current", battery.charge_current),
        ("battery_charge_maximum", battery.charge_maximum),
        ("battery_full_charge_capacity", battery.full_charge_capacity),
        ("battery_design_capacity", battery.design_capacity),
        ("battery_cycle_count", battery.cycle_count),
        ("battery_charging", battery.charging.map(u64::from)),
        (
            "battery_external_power",
            battery.external_power.map(u64::from),
        ),
        ("battery_voltage_mv", battery.voltage_mv),
        ("battery_adapter_watts", battery.adapter_watts),
    ] {
        machine.gauge(code(name), 0, value);
    }
    if let Some(current) = battery.current_ma {
        machine.push(code("battery_current_ma"), 0, current);
    }
}

fn fill_machine_system(machine: &mut MachineValues<'_>, reading: &crate::system::SystemReading) {
    let averages = reading
        .load_average
        .map_or([None; 3], |averages| averages.map(Some));
    machine.float(code("load_average_1"), 0, averages[0]);
    machine.float(code("load_average_5"), 0, averages[1]);
    machine.float(code("load_average_15"), 0, averages[2]);
    machine.gauge(code("open_files"), 0, reading.open_files);
    machine.gauge(code("open_files_limit"), 0, reading.open_files_limit);
    if let Some(gpu) = &reading.gpu_memory {
        machine.push(detail::GPU_REGISTRY_ID, 0, gpu.registry_id.cast_signed());
        machine.gauge(code("gpu_memory_in_use_bytes"), 0, gpu.in_use_bytes);
        machine.gauge(code("gpu_memory_allocated_bytes"), 0, gpu.allocated_bytes);
        machine.gauge(code("gpu_device_percent"), 0, gpu.device_percent);
        machine.gauge(code("gpu_renderer_percent"), 0, gpu.renderer_percent);
        machine.gauge(code("gpu_tiler_percent"), 0, gpu.tiler_percent);
        machine.gauge(code("gpu_recovery_count"), 0, gpu.recovery_count);
        machine.gauge(code("gpu_last_recovery_time"), 0, gpu.last_recovery_time);
        machine.gauge(code("gpu_driver_in_use_bytes"), 0, gpu.driver_in_use_bytes);
        machine.gauge(code("gpu_allocated_pb_size"), 0, gpu.allocated_pb_size);
        machine.gauge(code("gpu_split_scene_count"), 0, gpu.split_scene_count);
        machine.gauge(code("gpu_tiled_scene_bytes"), 0, gpu.tiled_scene_bytes);
    }
}

/// The processes the tick could not read, and the events the tracker dropped, by kind, as the
/// tick's counts, which are their own changes.
fn fill_machine_counts(machine: &mut MachineValues<'_>, collector: &Collector) {
    machine.count(
        code("processes_refused"),
        u64::from(collector.processes.refused),
    );
    machine.count(code("processes_gone"), u64::from(collector.processes.gone));
    let counts = collector.counts_tick();
    machine.count(code("dropped_starts"), counts.dropped_starts);
    machine.count(code("dropped_execs"), counts.dropped_execs);
    machine.count(code("dropped_exits"), counts.dropped_exits);
}

/// The machine's facts as an open file's header holds them, written into `buffer`, and the bytes
/// they take.
pub fn facts_encode_of(collector: &Collector, buffer: &mut [u8]) -> usize {
    let machine = &collector.system.machine;
    let text = fact_bytes;
    let levels = machine.levels.as_ref().map(|levels| {
        [&levels[0], &levels[1]].map(|level| Level {
            name: level.name.as_str().as_bytes(),
            logical_cpus: level.logical_cpus,
        })
    });
    let facts = Facts {
        model: text(machine.model.as_ref()),
        chip: text(machine.chip.as_ref()),
        architecture: text(machine.architecture.as_ref()),
        cpu_cores: machine.cpu_cores,
        gpu_cores: machine.gpu_cores,
        memory_bytes: machine.memory_bytes,
        levels,
        boot_wall_ns: collector.system.reading.boot_wall_ns,
    };
    match facts_encode(&facts, buffer) {
        Ok(length) => length,
        Err(refusal) => unreachable!("the machine's facts fit their bound: {refusal:?}"),
    }
}

fn fact_bytes(fact: Option<&crate::system::FactText>) -> Option<&[u8]> {
    fact.map(|fact| fact.as_str().as_bytes())
}

/// A coalition's readings: what its counters gained since `before`, none where the tick before did
/// not read it, and the memory listed for its processes, none where no listing covers the second.
fn coalition_usage(
    before: Option<[u64; COALITION_GAUGE_FIRST]>,
    now: &[u64; COALITION_GAUGE_FIRST],
    footprint_bytes: Option<u64>,
) -> Usage<COALITION_READINGS> {
    let mut usage = Usage::read([0; COALITION_READINGS]);
    for (reading, &value) in now.iter().enumerate() {
        let step = COALITION_STEPS[reading];
        match before.map(|before| change(before[reading], value, step)) {
            None => usage.withhold(reading, Absence::NoBaseline),
            Some(Ok(change)) => usage.values[reading] = change,
            Some(Err(absence)) => usage.withhold(reading, absence),
        }
    }
    match footprint_bytes.map(i64::try_from) {
        None => usage.withhold(COALITION_FOOTPRINT_BYTES, Absence::Refused),
        Some(Err(_)) => usage.withhold(COALITION_FOOTPRINT_BYTES, Absence::Overflow),
        Some(Ok(bytes)) => {
            let step = COALITION_STEPS[COALITION_FOOTPRINT_BYTES];
            usage.values[COALITION_FOOTPRINT_BYTES] = gauge_kept(bytes, step);
        }
    }
    usage
}

/// A counter's change from `before` to `now` in steps of `step`, or why it has none.
fn change(before: u64, now: u64, step: i64) -> Result<i64, Absence> {
    let change = now.checked_sub(before).ok_or(Absence::WentBack)?;
    let change = i64::try_from(change).map_err(|_| Absence::Overflow)?;
    let left_before = before.strict_rem(step.cast_unsigned()).cast_signed();
    Ok(change_kept(change, left_before, step))
}

pub(super) fn identity_of(
    pid: i32,
    creation: Option<ProcessCreation>,
    start_awake_ns: u64,
) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        unique_id: creation.map_or(0, |creation| creation.unique_id),
        pid_version: creation.map_or(0, |creation| creation.pid_version),
        start_awake_ns,
    }
}

/// A process's readings in the order of a second's, none where one passes an `i64`.
fn readings_of(process: &Process) -> [Option<i64>; PROCESS_READINGS] {
    process_readings(&process.usage, Some(&process.task))
}

/// An exit's final readings: its usage, without the task's counts, which an exit does not read.
fn exit_readings(usage: &crate::processes::Usage) -> [Option<i64>; PROCESS_READINGS] {
    process_readings(usage, None)
}

/// The readings of a process's `usage` and of its `task`, none where the task was not read, in
/// the order of a second's, none where one passes an `i64`.
fn process_readings(
    usage: &crate::processes::Usage,
    task: Option<&crate::processes::Task>,
) -> [Option<i64>; PROCESS_READINGS] {
    let task_count = |count: fn(&crate::processes::Task) -> i64| task.map(count);
    [
        signed(usage.user_ns),
        signed(usage.system_ns),
        signed(usage.energy_nj),
        signed(usage.instructions),
        signed(usage.fastest_ns),
        signed(usage.cycles),
        signed(usage.idle_wakeups),
        signed(usage.interrupt_wakeups),
        signed(usage.pageins),
        signed(usage.disk_read_bytes),
        signed(usage.disk_written_bytes),
        task_count(|task| i64::from(task.faults)),
        task_count(|task| i64::from(task.context_switches)),
        task_count(|task| i64::from(task.mach_syscalls)),
        task_count(|task| i64::from(task.unix_syscalls)),
        signed(usage.resident_bytes),
        signed(usage.footprint_bytes),
        task_count(|task| i64::from(task.threads)),
    ]
}

/// The slot of `slots` that `matches`, or a new one `new` makes where there is room, so a number
/// names one interface or one disk for the whole run; none past the room.
fn slot_met<Slot>(
    slots: &mut Vec<Slot>,
    matches: impl Fn(&Slot) -> bool,
    new: impl FnOnce() -> Slot,
) -> Option<usize> {
    if let Some(slot) = slots.iter().position(matches) {
        return Some(slot);
    }
    if slots.len() == slots.capacity() {
        return None;
    }
    slots.push(new());
    Some(slots.len() - 1)
}

/// The identity observation of `pid` in `observations`, which are in order of pid.
fn observation_of(observations: &[IdentityObservation], pid: i32) -> Option<&IdentityObservation> {
    observations
        .binary_search_by_key(&pid, |observation| observation.pid)
        .ok()
        .map(|index| &observations[index])
}

/// A count as the signed value a second holds, none past `i64::MAX`.
fn signed(value: u64) -> Option<i64> {
    i64::try_from(value).ok()
}

/// An index or a count of the fill's tables, which their bounds keep within a `u32`.
fn u32_of(value: usize) -> u32 {
    match u32::try_from(value) {
        Ok(value) => value,
        Err(error) => unreachable!("{error}"),
    }
}

fn u16_of(value: usize) -> u16 {
    match u16::try_from(value) {
        Ok(value) => value,
        Err(error) => unreachable!("{error}"),
    }
}
