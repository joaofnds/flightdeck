//! The whole Mac's half of a second, apart from the processes, so what reads the Mac between two
//! ticks gives its readings by the same rules as the recording.
use recording_files::bounds::MACHINE_VALUES_PER_SECOND_MAX;
use recording_files::machine::{
    CORE_STATE_STRIDE, DISKS_MAX, DisksScan, EVENT_OMISSIONS, INTERFACES_MAX, code, detail,
};
use recording_files::second::{
    Absence, Label, MachineValue, SOURCE_BATTERY, SOURCE_DISKS, SOURCE_IOREPORT, SOURCE_SMC,
    SOURCE_SYSTEM, Second, Series,
};
use recording_files::steps::{celsius_kept, machine_step};

use super::{change, u16_of, u32_of};
use crate::battery::Battery;
use crate::disks::Disks;
use crate::interfaces::Interfaces;
use crate::ioreport::{ACTIVE_STATES_MAX, IOReport};
use crate::machine::{CPUTicks, Machine, Memory};
use crate::smc::Smc;
use crate::system::System;

/// The counters of the memory readings, of an interface and of a disk.
const MEMORY_COUNTERS: usize = 6;
const INTERFACE_COUNTERS: usize = 7;
const DISK_COUNTERS: usize = 8;

/// The sources of the whole Mac's readings, each none where it was not read.
pub(crate) struct MachineRead<'read> {
    pub(crate) machine: &'read Machine,
    pub(crate) interfaces: &'read Interfaces,
    pub(crate) ioreport: Option<&'read IOReport>,
    pub(crate) smc: Option<&'read Smc>,
    pub(crate) battery: Option<&'read Battery>,
    pub(crate) disks: Option<&'read Disks>,
    pub(crate) system: &'read System,
    /// When they were read.
    pub(crate) continuous_ns: u64,
}

/// What the whole Mac's readings keep from one tick to the next. Each table's `at` is the tick
/// it was last read in plus one, zero where never, so a change is known only where that is the
/// tick before.
pub(crate) struct MachineFill {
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

impl MachineFill {
    /// With room for `cpus` CPUs and as many cores.
    pub(crate) fn with_room(cpus: usize) -> Self {
        let empty_core = CoreSlot {
            states: [0; ACTIVE_STATES_MAX],
            count: 0,
        };
        Self {
            cpus: vec![[0; 4]; cpus],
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
            cores: vec![empty_core; cpus],
            ioreport_at: 0,
            disks: Vec::with_capacity(crate::usize_from_u32(DISKS_MAX)),
        }
    }

    /// Fills `machine` from what `read` holds.
    pub(crate) fn fill(&mut self, machine: &mut MachineValues<'_>, read: &MachineRead<'_>) {
        self.fill_cpus(machine, read.machine.cpus());
        self.fill_memory(machine, &read.machine.memory);
        if !read.interfaces.failed() {
            self.fill_interfaces(machine, read.interfaces.readings());
        }
        if let Some(reading) = read.ioreport.and_then(IOReport::reading) {
            machine.second.tick.sources |= SOURCE_IOREPORT;
            let clock = core_clocks(read.system, reading.cores);
            self.fill_ioreport(machine, &reading, clock);
        }
        if let Some(reading) = read.smc.and_then(Smc::reading) {
            machine.second.tick.sources |= SOURCE_SMC;
            fill_smc(machine, &reading);
        }
        // The battery is read once a minute, so each tick holds the reading while it is fresh,
        // and only the tick that read it names the battery among its sources.
        let battery = read
            .battery
            .and_then(|battery| battery.reading(read.continuous_ns));
        if let Some(battery) = battery {
            if battery.source_continuous_ns == read.continuous_ns {
                machine.second.tick.sources |= SOURCE_BATTERY;
            }
            fill_battery(machine, battery);
        }
        let disks = read
            .disks
            .map(Disks::snapshot)
            .filter(|snapshot| snapshot.source_continuous_ns == read.continuous_ns);
        if let Some(disks) = disks {
            machine.second.tick.sources |= SOURCE_DISKS;
            self.fill_disks(machine, disks);
        }
        machine.second.tick.sources |= SOURCE_SYSTEM;
        let system = &read.system.reading;
        fill_system(machine, system);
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
    }

    /// Each CPU's tick counts, as changes since the tick before.
    fn fill_cpus(&mut self, machine: &mut MachineValues<'_>, cpus: &[CPUTicks]) {
        let baseline = machine.follows(self.cpus_at);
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
    fn fill_memory(&mut self, machine: &mut MachineValues<'_>, memory: &Memory) {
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
    fn fill_interfaces(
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
    fn fill_ioreport(
        &mut self,
        machine: &mut MachineValues<'_>,
        reading: &crate::ioreport::IOReportReadings<'_>,
        clock: Option<&crate::clock_states::ClockTables>,
    ) {
        let baseline = machine.follows(self.ioreport_at);
        self.fill_ioreport_gpu(machine, reading, baseline);
        self.fill_ioreport_cores(machine, reading.cores, baseline, clock);
        self.ioreport_at = machine.tick + 1;
    }

    fn fill_ioreport_gpu(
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

    fn fill_ioreport_cores(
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
    fn fill_disks(&mut self, machine: &mut MachineValues<'_>, disks: &crate::disks::DiskSnapshot) {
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
            self.fill_disks_disk(machine, disk, slot, instance);
        }
        machine.count(code("disks_left_out"), left_out);
    }

    fn fill_disks_disk(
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

/// The values of one second's whole-Mac readings and labels as the fill pushes them, counting
/// those past the second's room.
pub(crate) struct MachineValues<'second> {
    pub(crate) second: &'second mut Second,
    tick: u64,
    pub(crate) left_out: u64,
    counts: [(u16, u64); COUNTS_MAX],
    count: usize,
}

impl<'second> MachineValues<'second> {
    pub(crate) fn new(second: &'second mut Second, tick: u64) -> Self {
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

    pub(super) fn push(&mut self, reading: u16, instance: u32, value: i64) {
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
    pub(super) fn count(&mut self, reading: u16, count: u64) {
        self.counts[self.count] = (reading, count);
        self.count += 1;
    }

    /// Count displaced values as well as those refused earlier.
    pub(crate) fn finish(mut self, stream: Option<&crate::tracker::stream::Interval>) -> u64 {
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
    pub(super) fn counter(&mut self, reading: u16, instance: u32, before: Option<u64>, now: u64) {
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
    pub(super) fn gauge(&mut self, reading: u16, instance: u32, value: Option<u64>) {
        match value.map(i64::try_from) {
            Some(Ok(value)) => self.push(reading, instance, value),
            Some(Err(_)) => self.left_out += 1,
            None => {}
        }
    }

    pub(super) fn float(&mut self, reading: u16, instance: u32, value: Option<f64>) {
        if let Some(value) = value {
            self.push(reading, instance, value.to_bits().cast_signed());
        }
    }

    pub(super) fn label(&mut self, series: Series, number: u64, text: &[u8]) {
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
    system: &'a System,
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

pub(super) fn fill_machine_temperatures(
    machine: &mut MachineValues<'_>,
    readings: &[(u32, Option<f32>)],
) {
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

fn fill_smc(machine: &mut MachineValues<'_>, reading: &crate::smc::SmcReadings<'_>) {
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

fn fill_battery(machine: &mut MachineValues<'_>, battery: &crate::battery::BatteryReading) {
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

fn fill_system(machine: &mut MachineValues<'_>, reading: &crate::system::SystemReading) {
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

#[cfg(test)]
mod tests;
