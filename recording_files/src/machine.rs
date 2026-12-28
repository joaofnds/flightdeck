//! The whole-Mac readings a second can hold, each with its code, so a series is a reading and an
//! instance, such as CPU 7's user ticks. A new reading takes a new code, and a file without it
//! reads as a gap (docs/recording-format.md, Versions).

use Kind::{Counter, Float, Gauge};

/// Evidence for one second only. Keep these out of the summary catalog because
/// identities, states and the age of a particular sample cannot be averaged.
pub mod detail {
    pub const BATTERY_AGE_NS: u16 = 112;
    pub const BATTERY_REGISTRY_ID: u16 = 113;
    pub const GPU_REGISTRY_ID: u16 = 114;
    /// Channel ID, with driver ID and channel name in the series label.
    pub const CORE_CHANNEL: u16 = 115;
    /// Temperature instances use SOC, CPU and GPU below. Keys are four big-endian bytes.
    pub const SENSOR_KEY: u16 = 116;
    pub const SENSORS_MEASURED: u16 = 117;
    pub const SENSORS_EXPECTED: u16 = 118;
    pub const SOC: u32 = 0;
    pub const CPU: u32 = 1;
    pub const GPU: u32 = 2;
    /// Changes between adjacent observations, carrying the new level.
    pub const THERMAL_STATE_CHANGED: u16 = 119;
    pub const THERMAL_PRESSURE_CHANGED: u16 = 120;
    pub const MEMORY_PRESSURE_CHANGED: u16 = 121;
    pub const FANS_EXPECTED: u16 = 122;
    /// Instances 0 and 1 are GPU energy and performance states respectively.
    pub const GPU_CHANNEL: u16 = 123;
    pub const CORE_UNIT: u16 = 124;
    pub const GPU_UNIT: u16 = 125;
    pub const CORE_CLOCK_INFERRED: u16 = 126;
    pub const SENSOR_LIST_COMPLETE: u16 = 127;
    /// Instance is the four-byte SMC key, big-endian. Value is the raw f32 bits or -1.
    pub const TEMPERATURE_CELSIUS: u16 = 137;
    pub const TEMPERATURE_AGE_NS: u16 = 138;
    pub const TEMPERATURE_COUNT: u16 = 139;
}

/// How a reading is summarized and drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A count that grows, stored as its change since the previous tick of the run, and drawn
    /// as its rate over the second's elapsed time.
    Counter,
    /// A value as read.
    Gauge,
    /// A value as read whose IEEE bits the series holds.
    Float,
}

#[derive(Clone, Copy, Debug)]
pub struct MachineReading {
    pub code: u16,
    pub name: &'static str,
    pub kind: Kind,
    /// The bound its instances lie under: one for a reading of the whole Mac, and the format's
    /// bound of CPUs, interfaces, frequency states, disks or fans for one of each
    /// (docs/recording-format.md, Bounds and what the writer does at each).
    pub instances: u32,
}

/// The most CPUs and cores, network interfaces, frequency states of a core or the GPU, physical
/// disks and fans a file names. An interface's or a disk's instance is its number among those the
/// run met, in the order it met them, so it names one interface or disk for the whole run, and
/// those past the bound are left out and counted.
pub const CPUS_MAX: u32 = 1_024;
pub const INTERFACES_MAX: u32 = 1_024;
pub const STATES_MAX: u32 = 64;
pub const DISKS_MAX: u32 = 256;
pub const FANS_MAX: u32 = 10;
/// The stride of a core's frequency states in a core state's instance, core times 256 plus
/// state.
pub const CORE_STATE_STRIDE: u32 = 256;

const _: () = assert!(STATES_MAX <= CORE_STATE_STRIDE);

/// The state of a second's disk scan, which `disks_scan_state` holds as its value: complete,
/// failed, exhausted where the scan reached its bound before it met every disk, or partial where
/// a disk or its counters could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisksScan {
    Complete,
    Failed,
    Exhausted,
    Partial,
}

impl DisksScan {
    /// The state's value in `disks_scan_state`, which names it in every file, so a state keeps
    /// its value for good.
    #[must_use]
    pub fn value(self) -> u64 {
        match self {
            Self::Complete => 0,
            Self::Failed => 1,
            Self::Exhausted => 2,
            Self::Partial => 3,
        }
    }
}

/// A reading of the whole Mac, with one instance.
const fn reading(code: u16, name: &'static str, kind: Kind) -> MachineReading {
    readings(code, name, kind, 1)
}

/// A reading of each of `instances` CPUs, interfaces, states, disks or fans.
const fn readings(code: u16, name: &'static str, kind: Kind, instances: u32) -> MachineReading {
    MachineReading {
        code,
        name,
        kind,
        instances,
    }
}

/// Whole-Mac readings in code order, including dropped values and recorder costs.
/// A CPU's ticks take its CPU as their instance, an
/// interface's counters its interface, a frequency state's time its state, a core's state time
/// the core times 256 plus the state, a fan its fan and a disk's counters its disk.
pub const MACHINE_READINGS: [MachineReading; 89] = [
    reading(1, "gpu_energy_nj", Counter),
    reading(2, "power_watts", Float),
    reading(3, "soc_celsius", Float),
    reading(4, "cpu_celsius", Float),
    reading(5, "gpu_celsius", Float),
    reading(10, "memory_total_bytes", Gauge),
    reading(11, "memory_free_bytes", Gauge),
    reading(12, "memory_active_bytes", Gauge),
    reading(13, "memory_inactive_bytes", Gauge),
    reading(14, "memory_speculative_bytes", Gauge),
    reading(15, "memory_wired_bytes", Gauge),
    reading(16, "memory_compressed_bytes", Gauge),
    reading(17, "memory_anonymous_bytes", Gauge),
    reading(18, "memory_file_backed_bytes", Gauge),
    reading(19, "memory_purgeable_bytes", Gauge),
    reading(20, "swap_total_bytes", Gauge),
    reading(21, "swap_used_bytes", Gauge),
    reading(22, "swapped_in_bytes", Counter),
    reading(23, "swapped_out_bytes", Counter),
    reading(24, "memory_pageins", Counter),
    reading(25, "memory_pageouts", Counter),
    reading(26, "memory_compressions", Counter),
    reading(27, "memory_decompressions", Counter),
    reading(28, "memory_pressure", Gauge),
    readings(30, "cpu_user_ticks", Counter, CPUS_MAX),
    readings(31, "cpu_system_ticks", Counter, CPUS_MAX),
    readings(32, "cpu_nice_ticks", Counter, CPUS_MAX),
    readings(33, "cpu_idle_ticks", Counter, CPUS_MAX),
    readings(40, "interface_received_bytes", Counter, INTERFACES_MAX),
    readings(41, "interface_sent_bytes", Counter, INTERFACES_MAX),
    readings(42, "interface_received_packets", Counter, INTERFACES_MAX),
    readings(43, "interface_sent_packets", Counter, INTERFACES_MAX),
    readings(44, "interface_receive_errors", Counter, INTERFACES_MAX),
    readings(45, "interface_send_errors", Counter, INTERFACES_MAX),
    readings(46, "interface_receive_drops", Counter, INTERFACES_MAX),
    reading(47, "interfaces_left_out", Gauge),
    readings(50, "gpu_state_active_ns", Counter, STATES_MAX),
    readings(
        51,
        "core_state_active_ns",
        Counter,
        CPUS_MAX * CORE_STATE_STRIDE,
    ),
    readings(55, "fan_rpm", Float, FANS_MAX),
    reading(60, "battery_charge_current", Gauge),
    reading(61, "battery_charge_maximum", Gauge),
    reading(62, "battery_full_charge_capacity", Gauge),
    reading(63, "battery_design_capacity", Gauge),
    reading(64, "battery_cycle_count", Gauge),
    reading(65, "battery_charging", Gauge),
    reading(66, "battery_external_power", Gauge),
    reading(67, "battery_voltage_mv", Gauge),
    reading(68, "battery_current_ma", Gauge),
    reading(69, "battery_adapter_watts", Gauge),
    readings(80, "disk_read_bytes", Counter, DISKS_MAX),
    readings(81, "disk_written_bytes", Counter, DISKS_MAX),
    readings(82, "disk_reads", Counter, DISKS_MAX),
    readings(83, "disk_writes", Counter, DISKS_MAX),
    readings(84, "disk_read_ns", Counter, DISKS_MAX),
    readings(85, "disk_write_ns", Counter, DISKS_MAX),
    readings(86, "disk_read_errors", Counter, DISKS_MAX),
    readings(87, "disk_write_errors", Counter, DISKS_MAX),
    readings(88, "disk_failed", Gauge, DISKS_MAX),
    reading(89, "disks_scan_state", Gauge),
    reading(90, "load_average_1", Float),
    reading(91, "load_average_5", Float),
    reading(92, "load_average_15", Float),
    reading(93, "open_files", Gauge),
    reading(94, "open_files_limit", Gauge),
    reading(95, "thermal_pressure", Gauge),
    reading(96, "gpu_memory_in_use_bytes", Gauge),
    reading(97, "gpu_memory_allocated_bytes", Gauge),
    reading(98, "disks_left_out", Gauge),
    reading(100, "processes_refused", Gauge),
    reading(101, "processes_gone", Gauge),
    reading(102, "dropped_starts", Counter),
    reading(103, "dropped_execs", Counter),
    reading(104, "dropped_exits", Counter),
    reading(105, "machine_values_left_out", Gauge),
    reading(106, "process_rows_left_out", Gauge),
    reading(107, "recording_cpu_ns", Counter),
    reading(108, "recording_footprint_bytes", Gauge),
    reading(109, "coalition_rows_left_out", Gauge),
    // Interfaces present this tick with a slot in the run, including any without a change.
    reading(110, "interfaces_seen", Gauge),
    // Foundation's thermal state, independent of the notification's pressure level.
    reading(111, "thermal_state", Gauge),
    // Accelerator snapshots. Counts are driver totals as observed, including at startup.
    reading(128, "gpu_device_percent", Gauge),
    reading(129, "gpu_renderer_percent", Gauge),
    reading(130, "gpu_tiler_percent", Gauge),
    reading(131, "gpu_recovery_count", Gauge),
    reading(132, "gpu_last_recovery_time", Gauge),
    reading(133, "gpu_driver_in_use_bytes", Gauge),
    reading(134, "gpu_allocated_pb_size", Gauge),
    reading(135, "gpu_split_scene_count", Gauge),
    reading(136, "gpu_tiled_scene_bytes", Gauge),
];

const _: () = {
    let mut index = 1;
    while index < MACHINE_READINGS.len() {
        let code = MACHINE_READINGS[index].code;
        assert!(code < detail::BATTERY_AGE_NS || code > detail::SENSOR_LIST_COMPLETE);
        assert!(code < detail::TEMPERATURE_CELSIUS || code > detail::TEMPERATURE_COUNT);
        assert!(MACHINE_READINGS[index - 1].code < MACHINE_READINGS[index].code);
        index += 1;
    }
};

/// Starts, execs and exits beyond the sample's inline prefix, in that order.
pub const EVENT_OMISSIONS: [u16; 3] = [
    code("dropped_starts"),
    code("dropped_execs"),
    code("dropped_exits"),
];

/// The code of the reading named `name`, which fails the build where no reading has that name,
/// so a writer names each reading it fills rather than repeat its number.
#[must_use]
pub const fn code(name: &str) -> u16 {
    let mut index = 0;
    while index < MACHINE_READINGS.len() {
        if bytes_equal(MACHINE_READINGS[index].name.as_bytes(), name.as_bytes()) {
            return MACHINE_READINGS[index].code;
        }
        index = index.strict_add(1);
    }
    panic!("no whole-Mac reading has this name");
}

const fn bytes_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut index = 0;
    while index < left.len() {
        if left[index] != right[index] {
            return false;
        }
        index = index.strict_add(1);
    }
    true
}

/// The most instances of reading `reading` a file holds: its instance bound, within the most
/// whole-Mac series a file names.
#[must_use]
pub fn instances_max(reading: &MachineReading) -> usize {
    crate::convert::usize_from_u32(reading.instances).min(crate::bounds::MACHINE_SERIES_MAX)
}

/// The reading of `code`, none for a code this build does not know.
#[must_use]
pub fn machine_reading(code: u16) -> Option<&'static MachineReading> {
    let index = MACHINE_READINGS
        .binary_search_by_key(&code, |reading| reading.code)
        .ok()?;
    MACHINE_READINGS.get(index)
}
