//! The filling of each tick's second from the collector's readings (docs/recording-format.md,
//! What one second holds): every reading the ring takes, counters as their change since the tick
//! before of the run and gauges as read. Each table takes its room at startup, in zeroed memory
//! macOS gives untouched, so a run touches the pages of what it reads and allocates nothing after.
use model::apps::{Creation, ProgramRead, Unavailable, derive_app_attribution};
use recording_files::bounds::{LABEL_TEXT_BYTES_MAX, SECOND_EVENTS_MAX};
use recording_files::facts::{Facts, Level, facts_encode};
use recording_files::machine::{
    CORE_STATE_STRIDE, DISKS_MAX, DisksScan, INTERFACES_MAX, STATES_MAX, code,
};
use recording_files::second::{
    Absence, Attribution, COALITION_READINGS, EventKind, ExitNoticed, FOOTPRINT_BYTES, Label,
    MachineValue, PROCESS_GAUGE_FIRST, PROCESS_READINGS, PROGRAM_UNREAD, ProcessIdentity,
    ProgramUnavailable, SOURCE_BATTERY, SOURCE_DISKS, SOURCE_IOREPORT, SOURCE_SMC, SOURCE_SYSTEM,
    SYSTEM_NS, Second, SecondCoalition, SecondEvent, SecondProcess, Series, Tick, USER_NS, Usage,
};

use super::ExitCPU;
use crate::coalitions::Coalition;
use crate::collector::Collector;
use crate::ioreport::ACTIVE_STATES_MAX;
use crate::processes::{Process, Unreadable};
use crate::ring::{
    IdentityObservation, IdentityUnavailable, ObservationTimes, ProcessCreation, ProgramReference,
};
use crate::tracker::{EVENTS_PER_TICK_MAX, Event, EventCreation, EventIdentity, Noticed};

/// The counters of a process: its readings before its gauges.
const COUNTERS: usize = PROCESS_GAUGE_FIRST;
/// The counters of the memory readings, of an interface and of a disk.
const MEMORY_COUNTERS: usize = 6;
const INTERFACE_COUNTERS: usize = 7;
const DISK_COUNTERS: usize = 8;

const _: () = assert!(STATES_MAX <= CORE_STATE_STRIDE);
// A second holds every event a tick drains.
const _: () = assert!(EVENTS_PER_TICK_MAX <= SECOND_EVENTS_MAX);
const _: () = assert!(EVENTS_PER_TICK_MAX < 1 << u16::BITS);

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
pub struct SecondFill {
    processes: ProcessTables,
    exit_cpu: Vec<ExitCPU>,
    /// The tick of the previous second, and its continuous clock.
    previous: Option<(u64, u64)>,
    cpus: Vec<[u64; 4]>,
    cpus_at: u64,
    memory: [u64; MEMORY_COUNTERS],
    memory_at: u64,
    interfaces: Vec<InterfaceSlot>,
    gpu_energy_nj: u64,
    gpu_states: [u64; ACTIVE_STATES_MAX],
    gpu_state_count: usize,
    cores: Vec<CoreSlot>,
    ioreport_at: u64,
    disks: Vec<DiskSlot>,
    coalitions: Vec<CoalitionSlot>,
    coalitions_next: Vec<CoalitionSlot>,
    coalitions_at: u64,
    /// The number of the run's last event; the ring numbers a run's events from one.
    event_number: u64,
    /// The process rows of the tick past the second's room or a pid past macOS's bound.
    process_rows_left_out: u64,
    /// The coalitions of the tick past the second's room.
    coalition_rows_left_out: u64,
    /// The pid of the process that records, whose own row is what the recording costs.
    recording_pid: i32,
}

/// Each process's counters, creation, start, program and tick at its last read, the creation and
/// program of its last start or exec, which name the program of a process that exits before a
/// tick reads it, and its row in the tick's second, as entries a pid's slot names. A tick keeps
/// the entry of each pid the tracker lists or the tick read or started, and frees the rest, so
/// the entries hold the processes alive and a tick's newly gone, never every pid a run meets,
/// and a freed entry is taken again first, so a run touches the pages of as many entries as
/// were ever alive at once.
struct ProcessTables {
    /// Each slot's entry number plus one, zero where empty, found by the pid's hash and the
    /// slots after it.
    slots: Vec<u32>,
    /// Each entry's pid, `NO_PID` where the entry is free.
    pids: Vec<i32>,
    free: Vec<u32>,
    /// One past the highest entry ever taken, so a sweep visits only entries a run has touched.
    taken_end: usize,
    /// The tick each entry's pid was last listed in plus one.
    listed_at: Vec<u64>,
    counters: Vec<i64>,
    unique_ids: Vec<u64>,
    pid_versions: Vec<i32>,
    starts: Vec<u64>,
    programs: Vec<u32>,
    read_at: Vec<u64>,
    started_unique_ids: Vec<u64>,
    started_programs: Vec<u32>,
    /// Positions plus one of this tick's last measured and last unavailable program.
    program_events: Vec<[u16; 2]>,
    started_at: Vec<u64>,
    rows: Vec<u32>,
    rows_at: Vec<u64>,
    /// The reads live reads of other creations took the place of in this tick, at most one an
    /// event, since only an exit of the tick reads them.
    replaced: Vec<Replaced>,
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
    counters: [u64; COALITION_READINGS],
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
            exit_cpu: Vec::with_capacity(EVENTS_PER_TICK_MAX),
            previous: None,
            cpus: vec![[0; 4]; room.cpus],
            cpus_at: 0,
            memory: [0; MEMORY_COUNTERS],
            memory_at: 0,
            interfaces: Vec::with_capacity(crate::usize_from_u32(INTERFACES_MAX)),
            gpu_energy_nj: 0,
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
            recording_pid,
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
        let follows = self.previous.filter(|&(previous, _)| previous + 1 == tick);
        second.tick = Tick {
            tick,
            wall_ns: times.wall_ns,
            continuous_ns: times.continuous_ns,
            awake_ns: times.awake_ns,
            elapsed_ns: follows
                .and_then(|(_, continuous)| times.continuous_ns.checked_sub(continuous)),
            sources: 0,
        };
        let mut machine = MachineValues {
            second,
            tick,
            left_out: 0,
        };
        self.fill_machine(&mut machine, collector, times);
        let machine_left_out = machine.left_out;
        let read = ProcessesRead {
            processes: &collector.processes.readings,
            identities: collector.identities.observations(),
            events: collector.events(),
            event_identities: collector.event_identities(),
            listing: collector.tracker.last_listing(),
        };
        self.fill_processes(second, &read, tick, &program_number);
        self.fill_coalitions(second, &collector.coalitions.readings, tick);
        let recording_left_out = self.fill_recording(second, tick);
        let mut machine = MachineValues {
            second,
            tick,
            left_out: machine_left_out + recording_left_out,
        };
        machine.gauge(
            code("process_rows_left_out"),
            0,
            Some(self.process_rows_left_out),
        );
        machine.gauge(
            code("coalition_rows_left_out"),
            0,
            Some(self.coalition_rows_left_out),
        );
        let left_out = machine.left_out;
        machine.gauge(code("machine_values_left_out"), 0, Some(left_out));
        self.previous = Some((tick, times.continuous_ns));
    }

    fn fill_machine(
        &mut self,
        machine: &mut MachineValues<'_>,
        collector: &Collector,
        times: &ObservationTimes,
    ) {
        self.fill_machine_cpus(machine, collector);
        self.fill_machine_memory(machine, collector);
        self.fill_machine_interfaces(machine, collector);
        if let Some(reading) = collector
            .ioreport
            .as_ref()
            .and_then(crate::ioreport::IOReport::reading)
        {
            machine.second.tick.sources |= SOURCE_IOREPORT;
            self.fill_machine_ioreport(machine, &reading, collector.system.clock());
        }
        if let Some(reading) = collector.smc.as_ref().and_then(crate::smc::Smc::reading) {
            machine.second.tick.sources |= SOURCE_SMC;
            fill_machine_smc(machine, &reading);
        }
        // The battery is read once a minute, so each tick holds the reading while it is fresh, as
        // the ring does, and only the tick that read it names the battery among its sources.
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
        fill_machine_system(machine, &collector.system.reading);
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
        machine.gauge(code("memory_pressure"), 0, Some(pressure));
    }

    /// Each interface's counters under its instance, which its label names by index and name.
    fn fill_machine_interfaces(&mut self, machine: &mut MachineValues<'_>, collector: &Collector) {
        let mut left_out = 0_u64;
        for interface in collector.interfaces.readings() {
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
        machine.gauge(code("interfaces_left_out"), 0, Some(left_out));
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
        let before = baseline.then_some(self.gpu_energy_nj);
        machine.counter(code("gpu_energy_nj"), 0, before, reading.gpu_energy_nj);
        self.gpu_energy_nj = reading.gpu_energy_nj;
        let gpu = reading.gpu_active_ns;
        assert!(gpu.len() <= ACTIVE_STATES_MAX);
        let gpu_baseline = baseline && self.gpu_state_count == gpu.len();
        for (state, &now) in gpu.iter().enumerate() {
            let before = gpu_baseline.then_some(self.gpu_states[state]);
            machine.counter(code("gpu_state_active_ns"), u32_of(state), before, now);
            self.gpu_states[state] = now;
        }
        self.gpu_state_count = gpu.len();
        assert!(reading.cores.len() <= self.cores.len());
        for (core, states) in reading.cores.iter().enumerate() {
            let now = states.active_ns();
            assert!(now.len() <= ACTIVE_STATES_MAX);
            let slot = &mut self.cores[core];
            let core_baseline = baseline && slot.count == now.len();
            let clocks = clock.and_then(|clock| clock.for_states(now.len()));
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
        self.ioreport_at = machine.tick + 1;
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
        machine.gauge(code("disks_scan_state"), 0, Some(state.value()));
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
        machine.gauge(code("disks_left_out"), 0, Some(left_out));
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

    /// Fills `second` with what the recording process cost in tick `tick`, whose process rows
    /// it holds: the CPU time and the footprint its own row holds, none where the tick pushed no
    /// row for it or the row withholds the reading. Returns the values left out, a CPU time past
    /// an `i64` or a value past the second's room.
    pub(crate) fn fill_recording(&self, second: &mut Second, tick: u64) -> u64 {
        let mut machine = MachineValues {
            second,
            tick,
            left_out: 0,
        };
        let Some(row) = self
            .processes
            .row_of_pid(machine.second, self.recording_pid, tick)
        else {
            return 0;
        };
        // A copy, so the row's borrow of the second ends before the second takes the values.
        let usage = row.usage;
        if usage.has(USER_NS) && usage.has(SYSTEM_NS) {
            match usage.values[USER_NS].checked_add(usage.values[SYSTEM_NS]) {
                Some(cpu_ns) => machine.push(code("recording_cpu_ns"), 0, cpu_ns),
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

    /// The processes the fill keeps state for at once.
    #[cfg(test)]
    pub(crate) fn process_entries_count(&self) -> usize {
        self.processes.pids.len()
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
        assert!(read.events.len() <= second.events.capacity());
        self.processes.replaced.clear();
        self.process_rows_left_out = 0;
        for process in read.processes {
            let identity = observation_of(read.identities, process.pid);
            self.fill_processes_live(second, process, identity, tick, program_number);
        }
        self.fill_processes_events(second, read, tick, program_number);
        self.processes.keep_alive(read.listing, tick);
    }

    /// Pushes `process`'s row: its counters as changes since the tick before, where the same
    /// creation was read then, its gauges as read, and whether its App takes its changes.
    fn fill_processes_live(
        &mut self,
        second: &mut Second,
        process: &Process,
        identity: Option<&IdentityObservation>,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        if second.processes.len() == second.processes.capacity() {
            self.process_rows_left_out += 1;
            return;
        }
        let Some(pid_index) = self.processes.entry(process.pid) else {
            self.process_rows_left_out += 1;
            return;
        };
        let identity = identity.map_or(IdentityObservation::EMPTY.identity, |observation| {
            observation.identity
        });
        let (creation, program) = program_of_identity(identity, program_number);
        let start = process.usage.awake_ns_at_start;
        let read = readings_of(process);
        let tables = &mut self.processes;
        let previous = tables.previous(pid_index, creation, tick);
        if previous.is_none() && tables.read_at[pid_index] == tick {
            tables.replace(pid_index);
        }
        let values = tables.usage(pid_index, previous, start, &read, Absence::Overflow);
        let attribution = attribution_of(previous, creation, program);
        tables.remember(pid_index, creation, start, program.ok(), tick);
        let identity = identity_of(process.pid, creation, start);
        tables.row_index(pid_index, second.processes.len(), tick);
        second.processes.push(SecondProcess {
            identity,
            program: program.unwrap_or(PROGRAM_UNREAD),
            usage: values,
            attribution,
        });
    }

    /// One lifetime observation per exit of the last fill, independent of process row room.
    #[must_use]
    pub fn exit_cpu(&self) -> &[ExitCPU] {
        &self.exit_cpu
    }

    /// Each event of the tick, and for each exit the row of its final usage.
    fn fill_processes_events(
        &mut self,
        second: &mut Second,
        read: &ProcessesRead<'_>,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        assert_eq!(read.events.len(), read.event_identities.len());
        assert!(read.events.len() <= EVENTS_PER_TICK_MAX);
        self.exit_cpu.clear();
        for (event, source) in read.events.iter().zip(read.event_identities) {
            self.event_number += 1;
            let mut started = |pid| {
                self.fill_processes_started(second, pid, source.creation, tick, program_number)
            };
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
                    let program =
                        self.processes
                            .observed_program(read, *pid, &exit, program_number);
                    crate::push_without_growing(
                        &mut self.exit_cpu,
                        ExitCPU::new(self.event_number, *pid, *noticed, &exit, last, program),
                    );
                    let noticed = match noticed {
                        Noticed::OnExit => ExitNoticed::OnExit,
                        Noticed::AlreadyExited => ExitNoticed::AlreadyExited,
                    };
                    (
                        EventKind::Exit(noticed),
                        self.fill_processes_exit(second, *pid, &exit, last, tick),
                    )
                }
            };
            second.events.push(SecondEvent {
                number: self.event_number,
                kind,
                identity,
                program,
            });
        }
    }

    /// The identity and program of a start's or an exec's process, with its start where the
    /// tick read the process, remembered so its exit can name its program.
    fn fill_processes_started(
        &mut self,
        second: &Second,
        pid: i32,
        creation: EventCreation,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) -> (ProcessIdentity, u32) {
        let identity = match creation {
            EventCreation::Program(identity) => identity,
            EventCreation::NotApplicable => IdentityObservation::EMPTY.identity,
            EventCreation::Exit(_) => unreachable!("a start's identity is a program's"),
        };
        let (creation, program) = program_of_identity(identity, program_number);
        let read = identity_of(pid, creation, 0);
        let Some(index) = self.processes.entry(pid) else {
            return (read, program.unwrap_or(PROGRAM_UNREAD));
        };
        let unavailable = usize::from(program.is_err());
        self.processes.program_events[index][unavailable] = u16_of(second.events.len() + 1);
        if let (Some(creation), Ok(program)) = (creation, program) {
            self.processes.started_unique_ids[index] = creation.unique_id;
            self.processes.started_programs[index] = program;
            self.processes.started_at[index] = tick + 1;
        }
        let start = self
            .processes
            .row_of(second, index, tick)
            .filter(|row| same_process(&row.identity, &read))
            .map_or(0, |row| row.identity.start_awake_ns);
        (
            identity_of(pid, creation, start),
            program.unwrap_or(PROGRAM_UNREAD),
        )
    }

    /// Pushes the row of an exit's final usage and returns its identity and program: the
    /// program the process's exec or start of this tick named, or else the one the run last
    /// read it run, or else the one an earlier start or exec named.
    fn fill_processes_exit(
        &mut self,
        second: &mut Second,
        pid: i32,
        exit: &crate::tracker::ExitSource,
        last: &Result<crate::processes::Usage, Unreadable>,
        tick: u64,
    ) -> (ProcessIdentity, u32) {
        let creation = exit.identity();
        let start = match last {
            Ok(usage) if !exit.overflow.start => usage.awake_ns_at_start,
            _ => 0,
        };
        let mut identity = identity_of(pid, creation.ok(), start);
        let Some(index) = self.processes.entry(pid) else {
            self.process_rows_left_out += 1;
            return (identity, PROGRAM_UNREAD);
        };
        let ended = creation.ok();
        let program = match ended {
            Some(ended) => self.processes.exit_program(index, ended, tick),
            None => None,
        };
        let live = self.processes.row_of(second, index, tick);
        if exit.overflow.start
            && ended.is_some()
            && let Some(row) = live.filter(|row| same_process(&row.identity, &identity))
        {
            identity.start_awake_ns = row.identity.start_awake_ns;
        }
        let row = live.is_some_and(|row| row.identity == identity);
        let previous = ended
            .filter(|_| last.is_ok() && !exit.overflow.start)
            .and_then(|ended| self.processes.previous_exited(index, ended, tick));
        let values = self
            .processes
            .usage_exited(previous, start, last, exit.overflow);
        // No read named the program of a process that exited before one could.
        let program = match creation {
            Err(reason) => Err(program_unavailable(reason)),
            Ok(_) => program.ok_or(ProgramUnavailable::Gone),
        };
        let attribution = attribution_of(previous, ended, program);
        let program = program.unwrap_or(PROGRAM_UNREAD);
        if row {
            return (identity, program);
        }
        if second.processes.len() == second.processes.capacity() {
            self.process_rows_left_out += 1;
            return (identity, program);
        }
        self.processes
            .row_index(index, second.processes.len(), tick);
        second.processes.push(SecondProcess {
            identity,
            program,
            usage: values,
            attribution,
        });
        (identity, program)
    }

    /// Each coalition's totals, as changes since the tick before for a coalition read then.
    pub(crate) fn fill_coalitions(
        &mut self,
        second: &mut Second,
        readings: &[Coalition],
        tick: u64,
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
                ],
            });
        }
        self.coalitions_next.sort_unstable_by_key(|slot| slot.id);
        let baseline = self.coalitions_at != 0 && self.coalitions_at == tick;
        for now in &self.coalitions_next {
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
            let mut usage = Usage::read([0; COALITION_READINGS]);
            for (reading, &value) in now.counters.iter().enumerate() {
                match before.map(|before| change(before[reading], value)) {
                    None => usage.withhold(reading, Absence::NoBaseline),
                    Some(Ok(change)) => usage.values[reading] = change,
                    Some(Err(absence)) => usage.withhold(reading, absence),
                }
            }
            crate::push_without_growing(
                &mut second.coalitions,
                SecondCoalition {
                    coalition: now.id,
                    usage,
                },
            );
        }
        std::mem::swap(&mut self.coalitions, &mut self.coalitions_next);
        self.coalitions_at = tick + 1;
    }
}

impl ProcessTables {
    /// Tables with room for the entries of `processes` processes alive at once over two ticks,
    /// and of two ticks' events, whose processes may have started or exited between listings.
    fn with_room(processes: usize) -> Self {
        let entries = processes.strict_add(EVENTS_PER_TICK_MAX).strict_mul(2);
        assert!(entries < crate::usize_from_u32(u32::MAX));
        let mut free: Vec<u32> = Vec::with_capacity(entries);
        // The lowest entries are taken first, so a run touches as few pages as it can.
        free.extend((0..entries).rev().map(u32_of));
        Self {
            slots: vec![0; entries.strict_mul(2).next_power_of_two()],
            pids: vec![NO_PID; entries],
            free,
            taken_end: 0,
            listed_at: vec![0; entries],
            counters: vec![0; entries * COUNTERS],
            unique_ids: vec![0; entries],
            pid_versions: vec![0; entries],
            starts: vec![0; entries],
            programs: vec![0; entries],
            read_at: vec![0; entries],
            started_unique_ids: vec![0; entries],
            started_programs: vec![0; entries],
            program_events: vec![[0; 2]; entries],
            started_at: vec![0; entries],
            rows: vec![0; entries],
            rows_at: vec![0; entries],
            replaced: Vec::with_capacity(EVENTS_PER_TICK_MAX),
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
        self.started_unique_ids[entry] = 0;
        self.started_at[entry] = 0;
        self.rows_at[entry] = 0;
        self.slots[slot] = u32_of(entry) + 1;
        self.taken_end = self.taken_end.max(entry + 1);
        Some(entry)
    }

    /// Frees each entry whose pid the tracker no longer lists, `listing`, and that tick `tick`
    /// neither read nor started, since no later tick asks for its process: it is gone, and its
    /// exit, if any, came in this tick.
    fn keep_alive(&mut self, listing: &[i32], tick: u64) {
        for &pid in listing {
            let slot = self.slot_of(pid);
            if self.slots[slot] != 0 {
                let entry = crate::usize_from_u32(self.slots[slot] - 1);
                self.listed_at[entry] = tick + 1;
            }
        }
        for entry in 0..self.taken_end {
            let pid = self.pids[entry];
            self.program_events[entry] = [0; 2];
            let kept = [
                self.listed_at[entry],
                self.read_at[entry],
                self.started_at[entry],
            ]
            .contains(&(tick + 1));
            if pid != NO_PID && !kept {
                self.entry_free(pid, entry);
            }
        }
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
        let creation = creation?;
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

    /// The read at the tick before of the exited process `ended` at pid `index`: the pid's own
    /// where it is of the same unique id, or else the one a live read of another creation took
    /// its place from in this tick.
    fn previous_exited(&self, index: usize, ended: ProcessCreation, tick: u64) -> Option<Previous> {
        if let Some(previous) = self.previous(index, Some(ended), tick) {
            return Some(previous);
        }
        let pid = self.pids[index];
        let place = self
            .replaced
            .iter()
            .position(|replaced| replaced.pid == pid && replaced.unique_id == ended.unique_id)?;
        let replaced = &self.replaced[place];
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

    /// Keeps the read at pid `index`, which a live read of another creation is about to take
    /// the place of, for an exit of it later in the tick. Past the room, the exit has no
    /// baseline.
    fn replace(&mut self, index: usize) {
        if self.replaced.len() == self.replaced.capacity() {
            return;
        }
        let row = index * COUNTERS;
        let mut counters = [0; COUNTERS];
        counters.copy_from_slice(&self.counters[row..row + COUNTERS]);
        self.replaced.push(Replaced {
            pid: self.pids[index],
            unique_id: self.unique_ids[index],
            pid_version: self.pid_versions[index],
            start: self.starts[index],
            program: self.programs[index],
            counters,
        });
    }

    /// A live process's readings, counters as changes since `previous`, where its start agrees,
    /// a reading `read` lacks withheld as past an `i64`, and keeps them for the next tick.
    fn usage(
        &mut self,
        index: usize,
        previous: Option<Previous>,
        start: u64,
        read: &[Option<i64>; PROCESS_READINGS],
        missing: Absence,
    ) -> Usage<PROCESS_READINGS> {
        let row = index * COUNTERS;
        let mut before = [0; COUNTERS];
        before.copy_from_slice(&self.counters[row..row + COUNTERS]);
        let values = usage_since(
            previous.map(|previous| (previous, before)),
            start,
            read,
            missing,
        );
        for (counter, value) in read[..COUNTERS].iter().enumerate() {
            if let Some(value) = value {
                self.counters[row + counter] = *value;
            }
        }
        values
    }

    /// An exited process's readings, counters as changes since `previous`. The pid's own read
    /// is forgotten, since its process is gone.
    fn usage_exited(
        &mut self,
        previous: Option<Previous>,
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

        let before = match previous.map(|previous| previous.row) {
            Some(PreviousRow::Table(index)) => {
                let row = index * COUNTERS;
                self.read_at[index] = 0;
                let mut before = [0; COUNTERS];
                before.copy_from_slice(&self.counters[row..row + COUNTERS]);
                Some(before)
            }
            Some(PreviousRow::Replaced(place)) => Some(self.replaced[place].counters),
            None => None,
        };
        let baseline = previous.zip(before);
        let readings = exit_readings(usage);
        let mut values = usage_since(baseline, start, &readings, Absence::Gone);
        if overflow.user || readings[USER_NS].is_none() {
            values.withhold(USER_NS, Absence::Overflow);
        }
        if overflow.system || readings[SYSTEM_NS].is_none() {
            values.withhold(SYSTEM_NS, Absence::Overflow);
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
        self.unique_ids[index] = creation.map_or(0, |creation| creation.unique_id);
        self.pid_versions[index] = creation.map_or(0, |creation| creation.pid_version);
        self.starts[index] = start;
        self.programs[index] = program.unwrap_or(PROGRAM_UNREAD);
        self.read_at[index] = tick + 1;
    }

    /// A program number from an earlier tick can have been reclaimed. Keep the current
    /// tick's evidence distinct from the event's historical program candidate.
    fn observed_program(
        &self,
        read: &ProcessesRead<'_>,
        pid: i32,
        exit: &crate::tracker::ExitSource,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) -> Result<u32, ProgramUnavailable> {
        let ended = exit.watched_creation().map_err(program_unavailable)?;
        let entry = self.slots[self.slot_of(pid)];
        let positions = entry.checked_sub(1).map_or([0; 2], |index| {
            self.program_events[crate::usize_from_u32(index)]
        });
        let events = positions.into_iter().filter_map(|position| {
            let position = usize::from(position.checked_sub(1)?);
            let source = &read.event_identities[position];
            assert_eq!(source.pid, pid);
            match source.creation {
                EventCreation::Program(identity) => Some(identity),
                _ => None,
            }
        });
        let live = observation_of(read.identities, pid).map(|observation| observation.identity);
        let mut reason = None;
        for identity in events.chain(live) {
            let (creation, program) = program_of_identity(identity, program_number);
            if creation == Some(ended) {
                match program {
                    Ok(number) => return Ok(number),
                    Err(error) => reason = Some(error),
                }
            } else if creation.is_some() {
                reason.get_or_insert(ProgramUnavailable::Changed);
            }
        }

        Err(reason.unwrap_or(ProgramUnavailable::Unsupported))
    }

    /// The program of the exited process `ended` at pid `index`: the one its exec or start of
    /// this tick named, or else the one the run last read it run, or else the one an earlier
    /// start or exec named, as the App rule's exit program reads them, none where no read
    /// named it.
    fn exit_program(&self, index: usize, ended: ProcessCreation, tick: u64) -> Option<u32> {
        let started = self.started_unique_ids[index] == ended.unique_id;
        if started && self.started_at[index] == tick + 1 {
            return Some(self.started_programs[index]);
        }
        if self.read_at[index] != 0 && self.unique_ids[index] == ended.unique_id {
            return known(self.programs[index]);
        }
        let pid = self.pids[index];
        if let Some(replaced) = self
            .replaced
            .iter()
            .find(|replaced| replaced.pid == pid && replaced.unique_id == ended.unique_id)
        {
            return known(replaced.program);
        }
        started.then_some(self.started_programs[index])
    }

    /// Notes that the row of pid `index` in this tick's second is `row`.
    fn row_index(&mut self, index: usize, row: usize, tick: u64) {
        self.rows[index] = u32_of(row);
        self.rows_at[index] = tick + 1;
    }

    /// The row the tick pushed last for process `pid`, if it pushed one.
    fn row_of_pid<'second>(
        &self,
        second: &'second Second,
        pid: i32,
        tick: u64,
    ) -> Option<&'second SecondProcess> {
        let entry = self.slots[self.slot_of(pid)];
        if entry == 0 {
            return None;
        }
        self.row_of(second, crate::usize_from_u32(entry - 1), tick)
    }

    /// The row the tick pushed last for pid `index`, if it pushed one.
    fn row_of<'second>(
        &self,
        second: &'second Second,
        index: usize,
        tick: u64,
    ) -> Option<&'second SecondProcess> {
        (self.rows_at[index] == tick + 1)
            .then(|| &second.processes[crate::usize_from_u32(self.rows[index])])
    }
}

/// A process's read at the tick before, which its changes are taken since: in the pid's own
/// tables, or in the reads a live read of another creation took the place of this tick.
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

/// A pid's read that a live read of another creation took the place of in this tick.
#[derive(Clone, Copy)]
struct Replaced {
    pid: i32,
    unique_id: u64,
    pid_version: i32,
    start: u64,
    program: u32,
    counters: [i64; COUNTERS],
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
}

/// A process's readings, counters as changes since `baseline`, the read at the tick before and
/// its counters, where it is of the same start, gauges as read, and a reading `read` lacks
/// withheld for `missing`.
fn usage_since(
    baseline: Option<(Previous, [i64; COUNTERS])>,
    start: u64,
    read: &[Option<i64>; PROCESS_READINGS],
    missing: Absence,
) -> Usage<PROCESS_READINGS> {
    let now = read.map(|value| value.unwrap_or(0));
    let mut values = Usage::read(now);
    for (reading, value) in read.iter().enumerate() {
        if value.is_none() {
            values.withhold(reading, missing);
        }
    }
    for counter in 0..COUNTERS {
        if !values.has(counter) {
            continue;
        }
        match baseline {
            None => values.withhold(counter, Absence::NoBaseline),
            Some((previous, _)) if previous.start != start => {
                values.withhold(counter, Absence::OtherCreation);
            }
            Some((_, before)) => match now[counter].checked_sub(before[counter]) {
                Some(change) if change >= 0 => values.values[counter] = change,
                Some(_) | None => values.withhold(counter, Absence::WentBack),
            },
        }
    }
    values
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
    identity: crate::ring::ProcessIdentity,
    program_number: &impl Fn(ProgramReference) -> u32,
) -> (Option<ProcessCreation>, Result<u32, ProgramUnavailable>) {
    match identity {
        crate::ring::ProcessIdentity::Measured { creation, program } => {
            (Some(creation), Ok(program_number(program)))
        }
        crate::ring::ProcessIdentity::Unavailable { creation, reason } => {
            (creation, Err(program_unavailable(reason)))
        }
    }
}

/// Why an identity names no program, as the App rule names it.
fn program_unavailable(reason: IdentityUnavailable) -> ProgramUnavailable {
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
    (left.pid, left.unique_id, left.pid_version) == (right.pid, right.unique_id, right.pid_version)
}

/// The values of one second's whole-Mac readings and labels as the fill pushes them, counting
/// those past the second's room.
struct MachineValues<'second> {
    second: &'second mut Second,
    tick: u64,
    left_out: u64,
}

impl MachineValues<'_> {
    /// Whether a table last read at `at` was read at the tick before.
    fn follows(&self, at: u64) -> bool {
        at != 0 && at == self.tick
    }

    fn push(&mut self, reading: u16, instance: u32, value: i64) {
        if self.second.machine.len() < self.second.machine.capacity() {
            self.second.machine.push(MachineValue {
                series: Series { reading, instance },
                value,
            });
        } else {
            self.left_out += 1;
        }
    }

    /// A counter's change from `before`, none where there is no value before or it went back.
    fn counter(&mut self, reading: u16, instance: u32, before: Option<u64>, now: u64) {
        if let Some(Ok(change)) = before.map(|before| change(before, now)) {
            self.push(reading, instance, change);
        }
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

fn fill_machine_smc(machine: &mut MachineValues<'_>, reading: &crate::smc::SmcReadings<'_>) {
    machine.float(code("power_watts"), 0, Some(f64::from(reading.power_watts)));
    machine.float(code("soc_celsius"), 0, Some(f64::from(reading.soc_celsius)));
    machine.float(code("cpu_celsius"), 0, reading.cpu_celsius.map(f64::from));
    machine.float(code("gpu_celsius"), 0, reading.gpu_celsius.map(f64::from));
    for (fan, &rpm) in reading.fan_rpm.iter().enumerate() {
        machine.float(code("fan_rpm"), u32_of(fan), Some(f64::from(rpm)));
    }
}

fn fill_machine_battery(machine: &mut MachineValues<'_>, battery: &crate::battery::BatteryReading) {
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
    machine.gauge(
        code("thermal_pressure"),
        0,
        reading.thermal_pressure.map(u64::from),
    );
    let gpu = reading.gpu_memory;
    machine.gauge(
        code("gpu_memory_in_use_bytes"),
        0,
        gpu.and_then(|gpu| gpu.in_use_bytes),
    );
    machine.gauge(
        code("gpu_memory_allocated_bytes"),
        0,
        gpu.and_then(|gpu| gpu.allocated_bytes),
    );
}

/// The processes the tick could not read, and the events the tracker dropped, by kind, as the
/// tick's counts, which are their own changes.
fn fill_machine_counts(machine: &mut MachineValues<'_>, collector: &Collector) {
    machine.gauge(
        code("processes_refused"),
        0,
        Some(u64::from(collector.processes.refused)),
    );
    machine.gauge(
        code("processes_gone"),
        0,
        Some(u64::from(collector.processes.gone)),
    );
    let counts = collector.counts_tick();
    machine.gauge(code("dropped_starts"), 0, Some(counts.dropped_starts));
    machine.gauge(code("dropped_execs"), 0, Some(counts.dropped_execs));
    machine.gauge(code("dropped_exits"), 0, Some(counts.dropped_exits));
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

/// A counter's change from `before` to `now`, or why it has none.
fn change(before: u64, now: u64) -> Result<i64, Absence> {
    let change = now.checked_sub(before).ok_or(Absence::WentBack)?;
    i64::try_from(change).map_err(|_| Absence::Overflow)
}

fn identity_of(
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
        signed(usage.super_instructions),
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
