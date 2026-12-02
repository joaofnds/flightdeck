//! The filling of each tick's second from the collector's readings (docs/recording-format.md,
//! What one second holds): every reading the ring takes, counters as their change since the tick
//! before of the run and gauges as read. Each table takes its room at startup, in zeroed memory
//! macOS gives untouched, so a run touches the pages of what it reads and allocates nothing after.
use recording_files::bounds::{LABEL_TEXT_BYTES_MAX, SECOND_COALITIONS_MAX};
use recording_files::facts::{Facts, Level, facts_encode};
use recording_files::machine::{CORE_STATE_STRIDE, DISKS_MAX, INTERFACES_MAX, STATES_MAX, code};
use recording_files::second::{
    Absence, Attribution, COALITION_READINGS, EVENT_EXEC, EVENT_EXIT, EVENT_START, Label,
    MachineValue, NOTICED_ALREADY_EXITED, NOTICED_ON_EXIT, PROCESS_GAUGE_FIRST, PROCESS_READINGS,
    ProcessIdentity, SOURCE_BATTERY, SOURCE_DISKS, SOURCE_IOREPORT, SOURCE_SMC, SOURCE_SYSTEM,
    Second, SecondCoalition, SecondEvent, SecondProcess, Series, Tick, Usage,
};

use super::UNIDENTIFIED;
use crate::collector::Collector;
use crate::ioreport::ACTIVE_STATES_MAX;
use crate::processes::{Process, Unreadable};
use crate::ring::{IdentityObservation, ObservationTimes, ProcessCreation, ProgramReference};
use crate::tracker::{Event, EventCreation, Noticed};

/// The largest pid macOS gives, `PID_MAX` of `sys/proc_internal.h`, plus one.
const PIDS: usize = 100_000;
/// The counters of a process: its readings before its gauges.
const COUNTERS: usize = PROCESS_GAUGE_FIRST;
/// The counters of the memory readings, of an interface and of a disk.
const MEMORY_COUNTERS: usize = 6;
const INTERFACE_COUNTERS: usize = 7;
const DISK_COUNTERS: usize = 8;

const _: () = assert!(STATES_MAX <= CORE_STATE_STRIDE);

/// The room a run's tables take: the CPUs and cores the collector reads and the coalitions it
/// may read in a tick.
#[derive(Clone, Copy)]
pub struct Room {
    pub cpus: usize,
    pub coalitions: usize,
}

/// What the filling of a second keeps from one tick to the next. Each table's `at` is the tick
/// it was last read in plus one, zero where never, so a change is known only where that is the
/// tick before.
pub struct SecondFill {
    processes: ProcessTables,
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
}

/// Each pid's counters, creation, program and tick at its last read, and the creation and
/// program of its last start or exec, which name the program of a process that exits before a
/// tick reads it.
struct ProcessTables {
    counters: Vec<i64>,
    unique_ids: Vec<u64>,
    programs: Vec<u32>,
    read_at: Vec<u64>,
    started_unique_ids: Vec<u64>,
    started_programs: Vec<u32>,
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

impl SecondFill {
    #[must_use]
    pub fn new(collector: &Collector) -> Self {
        let capacities = collector.capacities();
        Self::with_room(Room {
            cpus: capacities.cpus.max(capacities.cores),
            coalitions: capacities.coalitions,
        })
    }

    #[must_use]
    pub fn with_room(room: Room) -> Self {
        assert!(room.coalitions <= SECOND_COALITIONS_MAX);
        // A state's instance holds the most states the IOReport reader reads.
        assert!(ACTIVE_STATES_MAX <= usize_of(STATES_MAX));
        let empty_core = CoreSlot {
            states: [0; ACTIVE_STATES_MAX],
            count: 0,
        };
        Self {
            processes: ProcessTables {
                counters: vec![0; PIDS * COUNTERS],
                unique_ids: vec![0; PIDS],
                programs: vec![0; PIDS],
                read_at: vec![0; PIDS],
                started_unique_ids: vec![0; PIDS],
                started_programs: vec![0; PIDS],
            },
            previous: None,
            cpus: vec![[0; 4]; room.cpus],
            cpus_at: 0,
            memory: [0; MEMORY_COUNTERS],
            memory_at: 0,
            interfaces: Vec::with_capacity(usize_of(INTERFACES_MAX)),
            gpu_energy_nj: 0,
            gpu_states: [0; ACTIVE_STATES_MAX],
            gpu_state_count: 0,
            cores: vec![empty_core; room.cpus],
            ioreport_at: 0,
            disks: Vec::with_capacity(usize_of(DISKS_MAX)),
            coalitions: Vec::with_capacity(room.coalitions),
            coalitions_next: Vec::with_capacity(room.coalitions),
            coalitions_at: 0,
            event_number: 0,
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
        let mut machine = Machine {
            second,
            tick,
            left_out: 0,
        };
        self.machine_fill(&mut machine, collector, times);
        let left_out = machine.left_out;
        machine.gauge(code("machine_values_left_out"), 0, Some(left_out));
        let observations = collector.identities.observations();
        for process in &collector.processes.readings {
            let identity = observation_of(observations, process.pid);
            self.process_push(second, process, identity, tick, &program_number);
        }
        self.events_fill(second, collector, tick, &program_number);
        self.coalitions_fill(second, collector, tick);
        self.previous = Some((tick, times.continuous_ns));
    }

    fn machine_fill(
        &mut self,
        machine: &mut Machine<'_>,
        collector: &Collector,
        times: &ObservationTimes,
    ) {
        self.cpus_fill(machine, collector);
        self.memory_fill(machine, collector);
        self.interfaces_fill(machine, collector);
        if let Some(reading) = collector
            .ioreport
            .as_ref()
            .and_then(crate::ioreport::IOReport::reading)
        {
            machine.second.tick.sources |= SOURCE_IOREPORT;
            self.ioreport_fill(machine, &reading, collector.system.clock());
        }
        if let Some(reading) = collector.smc.as_ref().and_then(crate::smc::Smc::reading) {
            machine.second.tick.sources |= SOURCE_SMC;
            smc_fill(machine, &reading);
        }
        let battery = collector
            .battery
            .as_ref()
            .and_then(|battery| battery.reading(times.continuous_ns))
            .filter(|battery| battery.source_continuous_ns == times.continuous_ns);
        if let Some(battery) = battery {
            machine.second.tick.sources |= SOURCE_BATTERY;
            battery_fill(machine, battery);
        }
        let disks = collector
            .disks
            .as_ref()
            .map(crate::disks::Disks::snapshot)
            .filter(|snapshot| snapshot.source_continuous_ns == times.continuous_ns);
        if let Some(disks) = disks {
            machine.second.tick.sources |= SOURCE_DISKS;
            self.disks_fill(machine, disks);
        }
        machine.second.tick.sources |= SOURCE_SYSTEM;
        system_fill(machine, &collector.system.reading);
        counts_fill(machine, collector);
    }

    /// Each CPU's tick counts, as changes since the tick before.
    fn cpus_fill(&mut self, machine: &mut Machine<'_>, collector: &Collector) {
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
    fn memory_fill(&mut self, machine: &mut Machine<'_>, collector: &Collector) {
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
    fn interfaces_fill(&mut self, machine: &mut Machine<'_>, collector: &Collector) {
        let mut left_out = 0_u64;
        for interface in collector.interfaces.readings() {
            let found = self
                .interfaces
                .iter()
                .position(|slot| slot.index == interface.index && slot.name == interface.name);
            let slot = match found {
                Some(slot) => slot,
                None if self.interfaces.len() < self.interfaces.capacity() => {
                    self.interfaces.push(InterfaceSlot {
                        index: interface.index,
                        name: interface.name,
                        counters: [0; INTERFACE_COUNTERS],
                        at: 0,
                    });
                    self.interfaces.len() - 1
                }
                None => {
                    left_out += 1;
                    continue;
                }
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
    fn ioreport_fill(
        &mut self,
        machine: &mut Machine<'_>,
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
    fn disks_fill(&mut self, machine: &mut Machine<'_>, disks: &crate::disks::DiskSnapshot) {
        let state = match disks.state {
            crate::disks::ScanState::Complete => 0,
            crate::disks::ScanState::Failed => 1,
            crate::disks::ScanState::Exhausted => 2,
            crate::disks::ScanState::Partial => 3,
        };
        machine.gauge(code("disks_scan_state"), 0, Some(state));
        let mut left_out = 0_u64;
        for disk in &disks.records[..disks.count] {
            let found = self.disks.iter().position(|slot| {
                (slot.driver_id, slot.media_id) == (disk.driver_id, disk.media_id)
            });
            let slot = match found {
                Some(slot) => slot,
                None if self.disks.len() < self.disks.capacity() => {
                    self.disks.push(DiskSlot {
                        driver_id: disk.driver_id,
                        media_id: disk.media_id,
                        counters: [None; DISK_COUNTERS],
                        at: 0,
                    });
                    self.disks.len() - 1
                }
                None => {
                    left_out += 1;
                    continue;
                }
            };
            let instance = u32_of(slot);
            self.disk_fill(machine, disk, slot, instance);
        }
        machine.gauge(code("disks_left_out"), 0, Some(left_out));
    }

    fn disk_fill(
        &mut self,
        machine: &mut Machine<'_>,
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

    /// Pushes `process`'s row: its counters as changes since the tick before, where the same
    /// creation was read then, and its gauges as read.
    pub(crate) fn process_push(
        &mut self,
        second: &mut Second,
        process: &Process,
        identity: Option<&IdentityObservation>,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        let Ok(pid_index) = usize::try_from(process.pid) else {
            return;
        };
        if pid_index >= PIDS || second.processes.len() == second.processes.capacity() {
            return;
        }
        let (creation, program) = match identity.map(|observation| &observation.identity) {
            Some(crate::ring::ProcessIdentity::Measured { creation, program }) => {
                (Some(*creation), program_number(*program))
            }
            Some(crate::ring::ProcessIdentity::Unavailable { creation, .. }) => {
                (*creation, UNIDENTIFIED)
            }
            None => (None, UNIDENTIFIED),
        };
        let read = readings_of(process);
        let values = self
            .processes
            .usage(pid_index, creation, &read, tick, Absence::Overflow);
        self.processes.programs[pid_index] = program;
        second.processes.push(SecondProcess {
            identity: identity_of(process.pid, creation, process.usage.awake_ns_at_start),
            program,
            usage: values,
            attribution: Attribution::App,
        });
    }

    /// Each event of the tick, and for each exit the row of its final usage.
    fn events_fill(
        &mut self,
        second: &mut Second,
        collector: &Collector,
        tick: u64,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) {
        for (event, source) in collector.events().iter().zip(collector.event_identities()) {
            self.event_number += 1;
            if second.events.len() == second.events.capacity() {
                continue;
            }
            let filled = match event {
                Event::Start { pid, coalition } => {
                    let (identity, program) =
                        self.started(second, *pid, source.creation, program_number);
                    SecondEvent {
                        number: self.event_number,
                        kind: EVENT_START,
                        identity,
                        program,
                        coalition: coalition.unwrap_or(0),
                        noticed: 0,
                    }
                }
                Event::Exec { pid } => {
                    let (identity, program) =
                        self.started(second, *pid, source.creation, program_number);
                    SecondEvent {
                        number: self.event_number,
                        kind: EVENT_EXEC,
                        identity,
                        program,
                        coalition: 0,
                        noticed: 0,
                    }
                }
                Event::Exit { pid, last, noticed } => {
                    let EventCreation::Exit(creation) = source.creation else {
                        unreachable!("an exit's identity is an exit's");
                    };
                    let (identity, program) =
                        self.exit_push(second, *pid, creation.ok(), last, tick);
                    SecondEvent {
                        number: self.event_number,
                        kind: EVENT_EXIT,
                        identity,
                        program,
                        coalition: 0,
                        noticed: match noticed {
                            Noticed::OnExit => NOTICED_ON_EXIT,
                            Noticed::AlreadyExited => NOTICED_ALREADY_EXITED,
                        },
                    }
                }
            };
            second.events.push(filled);
        }
    }

    /// The identity and program of a start's or an exec's process, with its start where the
    /// tick read the process.
    fn started(
        &mut self,
        second: &Second,
        pid: i32,
        creation: EventCreation,
        program_number: &impl Fn(ProgramReference) -> u32,
    ) -> (ProcessIdentity, u32) {
        let (creation, program) = match creation {
            EventCreation::Program(crate::ring::ProcessIdentity::Measured {
                creation,
                program,
            }) => (Some(creation), program_number(program)),
            EventCreation::Program(crate::ring::ProcessIdentity::Unavailable {
                creation, ..
            }) => (creation, UNIDENTIFIED),
            EventCreation::NotApplicable => (None, UNIDENTIFIED),
            EventCreation::Exit(_) => unreachable!("a start's identity is a program's"),
        };
        let pid_index = usize::try_from(pid).ok().filter(|&index| index < PIDS);
        if let (Some(index), Some(creation)) = (pid_index, creation) {
            self.processes.started_unique_ids[index] = creation.unique_id;
            self.processes.started_programs[index] = program;
        }
        let read = identity_of(pid, creation, 0);
        let start = second
            .processes
            .iter()
            .find(|row| {
                (
                    row.identity.pid,
                    row.identity.unique_id,
                    row.identity.pid_version,
                ) == (read.pid, read.unique_id, read.pid_version)
            })
            .map_or(0, |row| row.identity.start_awake_ns);
        (identity_of(pid, creation, start), program)
    }

    /// Pushes the row of an exit's final usage and returns its identity and program: the
    /// program the run last read the pid run where it is the same creation.
    fn exit_push(
        &mut self,
        second: &mut Second,
        pid: i32,
        creation: Option<ProcessCreation>,
        last: &Result<crate::processes::Usage, Unreadable>,
        tick: u64,
    ) -> (ProcessIdentity, u32) {
        let pid_index = usize::try_from(pid).ok().filter(|&index| index < PIDS);
        let program = match (pid_index, creation) {
            (Some(index), Some(creation)) => self.processes.program_of(index, creation),
            _ => UNIDENTIFIED,
        };
        let start = last.as_ref().map_or(0, |usage| usage.awake_ns_at_start);
        let identity = identity_of(pid, creation, start);
        let mut values = Usage::read([0; PROCESS_READINGS]);
        match (last, pid_index) {
            (Ok(usage), Some(index)) => {
                let read = exit_readings(usage);
                values = self
                    .processes
                    .usage(index, creation, &read, tick, Absence::Gone);
                self.processes.read_at[index] = 0;
            }
            (Ok(_), None) | (Err(Unreadable::Gone), _) => {
                for reading in 0..PROCESS_READINGS {
                    values.withhold(reading, Absence::ExitUnknown);
                }
            }
            (Err(Unreadable::Refused), _) => {
                for reading in 0..PROCESS_READINGS {
                    values.withhold(reading, Absence::Refused);
                }
            }
        }
        let duplicate = second.processes.iter().any(|row| row.identity == identity);
        if !duplicate && second.processes.len() < second.processes.capacity() {
            second.processes.push(SecondProcess {
                identity,
                program,
                usage: values,
                attribution: Attribution::App,
            });
        }
        (identity, program)
    }

    /// Each coalition's totals, as changes since the tick before for a coalition read then.
    fn coalitions_fill(&mut self, second: &mut Second, collector: &Collector, tick: u64) {
        let readings = &collector.coalitions.readings;
        assert!(readings.len() <= self.coalitions_next.capacity());
        self.coalitions_next.clear();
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
            if second.coalitions.len() < second.coalitions.capacity() {
                second.coalitions.push(SecondCoalition {
                    coalition: now.id,
                    usage,
                });
            }
        }
        std::mem::swap(&mut self.coalitions, &mut self.coalitions_next);
        self.coalitions_at = tick + 1;
    }
}

impl ProcessTables {
    /// The program of the process `creation` names at pid `index`: the one its last read ran,
    /// or else the one its start or exec named, or the unidentified entry.
    fn program_of(&self, index: usize, creation: ProcessCreation) -> u32 {
        if self.unique_ids[index] == creation.unique_id {
            self.programs[index]
        } else if self.started_unique_ids[index] == creation.unique_id {
            self.started_programs[index]
        } else {
            UNIDENTIFIED
        }
    }

    /// A process's readings, counters as changes since its read at the tick before where the
    /// same creation was read then, a reading `read` lacks withheld for `missing`, and remembers
    /// them for the next tick.
    fn usage(
        &mut self,
        pid_index: usize,
        creation: Option<ProcessCreation>,
        read: &[Option<i64>; PROCESS_READINGS],
        tick: u64,
        missing: Absence,
    ) -> Usage<PROCESS_READINGS> {
        let now = read.map(|value| value.unwrap_or(0));
        let unique_id = creation.map_or(0, |creation| creation.unique_id);
        let mut values = Usage::read(now);
        for (reading, value) in read.iter().enumerate() {
            if value.is_none() {
                values.withhold(reading, missing);
            }
        }
        let baseline = self.read_at[pid_index] != 0 && self.read_at[pid_index] == tick;
        let same = creation.is_some() && self.unique_ids[pid_index] == unique_id;
        let row = pid_index * COUNTERS;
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
                *before = now[counter];
            }
        }
        self.unique_ids[pid_index] = unique_id;
        self.read_at[pid_index] = tick + 1;
        values
    }
}

/// The values of one second's whole-Mac readings and labels as the fill pushes them, counting
/// those past the second's room.
struct Machine<'second> {
    second: &'second mut Second,
    tick: u64,
    left_out: u64,
}

impl Machine<'_> {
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

fn smc_fill(machine: &mut Machine<'_>, reading: &crate::smc::SmcReadings<'_>) {
    machine.float(code("power_watts"), 0, Some(f64::from(reading.power_watts)));
    machine.float(code("soc_celsius"), 0, Some(f64::from(reading.soc_celsius)));
    machine.float(code("cpu_celsius"), 0, reading.cpu_celsius.map(f64::from));
    machine.float(code("gpu_celsius"), 0, reading.gpu_celsius.map(f64::from));
    for (fan, &rpm) in reading.fan_rpm.iter().enumerate() {
        machine.float(code("fan_rpm"), u32_of(fan), Some(f64::from(rpm)));
    }
}

fn battery_fill(machine: &mut Machine<'_>, battery: &crate::battery::BatteryReading) {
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

fn system_fill(machine: &mut Machine<'_>, reading: &crate::system::SystemReading) {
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
fn counts_fill(machine: &mut Machine<'_>, collector: &Collector) {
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

/// An exit's final readings: its usage, without the task's counts, which an exit does not read.
fn exit_readings(usage: &crate::processes::Usage) -> [Option<i64>; PROCESS_READINGS] {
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
        None,
        None,
        None,
        None,
        signed(usage.resident_bytes),
        signed(usage.footprint_bytes),
        None,
    ]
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

fn usize_of(value: u32) -> usize {
    match usize::try_from(value) {
        Ok(value) => value,
        Err(error) => unreachable!("{error}"),
    }
}
