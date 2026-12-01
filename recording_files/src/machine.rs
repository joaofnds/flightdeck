//! The whole-Mac readings a second can hold, each with its code, so a series is a reading and an
//! instance, such as CPU 7's user ticks. A new reading takes a new code, and a file without it
//! reads as a gap (docs/recording-format.md, Versions).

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
}

const fn reading(code: u16, name: &'static str, kind: Kind) -> MachineReading {
    MachineReading { code, name, kind }
}

use Kind::{Counter, Float, Gauge};

/// Every whole-Mac reading, in the order of its code, from today's catalog (model/src/catalog.rs).
/// A CPU's ticks take its CPU as their instance, an interface's counters its interface, a
/// frequency state's time its state, a core's state time the core times 256 plus the state, a
/// fan its fan and a disk's counters its disk.
pub const MACHINE_READINGS: [MachineReading; 66] = [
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
    reading(30, "cpu_user_ticks", Counter),
    reading(31, "cpu_system_ticks", Counter),
    reading(32, "cpu_nice_ticks", Counter),
    reading(33, "cpu_idle_ticks", Counter),
    reading(40, "interface_received_bytes", Counter),
    reading(41, "interface_sent_bytes", Counter),
    reading(42, "interface_received_packets", Counter),
    reading(43, "interface_sent_packets", Counter),
    reading(44, "interface_receive_errors", Counter),
    reading(45, "interface_send_errors", Counter),
    reading(46, "interface_receive_drops", Counter),
    reading(50, "gpu_state_active_ns", Counter),
    reading(51, "core_state_active_ns", Counter),
    reading(55, "fan_rpm", Float),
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
    reading(80, "disk_read_bytes", Counter),
    reading(81, "disk_written_bytes", Counter),
    reading(82, "disk_reads", Counter),
    reading(83, "disk_writes", Counter),
    reading(84, "disk_read_ns", Counter),
    reading(85, "disk_write_ns", Counter),
    reading(90, "load_average_1", Float),
    reading(91, "load_average_5", Float),
    reading(92, "load_average_15", Float),
    reading(93, "open_files", Gauge),
    reading(94, "open_files_limit", Gauge),
    reading(95, "thermal_pressure", Gauge),
    reading(96, "gpu_memory_in_use_bytes", Gauge),
    reading(97, "gpu_memory_allocated_bytes", Gauge),
    reading(100, "processes_refused", Gauge),
    reading(101, "processes_gone", Gauge),
    reading(102, "dropped_starts", Counter),
    reading(103, "dropped_execs_and_exits", Counter),
];

const _: () = {
    let mut index = 1;
    while index < MACHINE_READINGS.len() {
        assert!(MACHINE_READINGS[index - 1].code < MACHINE_READINGS[index].code);
        index += 1;
    }
};

/// The reading of `code`, none for a code this build does not know.
#[must_use]
pub fn machine_reading(code: u16) -> Option<&'static MachineReading> {
    let index = MACHINE_READINGS
        .binary_search_by_key(&code, |reading| reading.code)
        .ok()?;
    MACHINE_READINGS.get(index)
}
