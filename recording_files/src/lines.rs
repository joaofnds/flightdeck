//! The lines a chart draws of the whole Mac, each computed from one second by the one function
//! here, so every reader and every summary of a line reads it the same way
//! (docs/recording-format.md, Summaries).
use crate::convert::f64_from_u64;
use crate::machine::{CPUS_MAX, FANS_MAX, Kind, code, machine_reading};
use crate::second::{Label, MachineValue, Tick};

mod cpu;
mod disks;
#[cfg(test)]
pub(crate) mod tests;

/// The most instances a line has: one for each CPU, the most of any line.
pub const LINE_INSTANCES_MAX: u32 = CPUS_MAX;
const _: () = assert!(FANS_MAX <= LINE_INSTANCES_MAX);
/// The most lines a second draws: every line of one series, both levels' two lines, the three
/// load averages, and a line of each CPU and each fan a file holds.
pub const LINES_MAX: usize = ONE_SERIES.len() + 2 * 2 + 3 + LINE_CPUS_COUNT + LINE_FANS_COUNT;
const LINE_CPUS_COUNT: usize = 1_024;
const LINE_FANS_COUNT: usize = 10;
const _: () = assert!(CPUS_MAX == 1_024);
const _: () = assert!(FANS_MAX == 10);

/// A line a chart draws of the whole Mac. A summary column names it by its code, and a line of
/// several series, such as one of each CPU, by its instance too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Line {
    /// The share of every CPU's ticks that were busy, in percent.
    CpuBusy,
    /// The mean busy share of one performance level's CPUs, in percent.
    CpuLevelBusy(CpuLevel),
    /// The mean clock of one performance level's active cores, in GHz.
    CpuLevelFrequency(CpuLevel),
    /// The count of CPUs the second read.
    LogicalCpus,
    /// The busy share of one CPU, by its number, in percent.
    LogicalCpuBusy(u32),
    LoadAverage(LoadWindow),
    OpenFiles,
    /// The open files as a share of their limit, in percent.
    OpenFilesShare,
    CpuCelsius,
    /// The time the GPU spent in its active states, as a share of the second, in percent.
    GpuActive,
    /// The GPU's power, in watts.
    GpuPower,
    GpuMemoryInUse,
    GpuMemoryAllocated,
    GpuCelsius,
    /// Anonymous memory macOS may not purge, which Activity Monitor calls app memory.
    MemoryApp,
    MemoryWired,
    MemoryCompressed,
    MemoryTotal,
    /// App, wired and compressed memory, the memory chart's stacked total.
    MemoryUsed,
    MemoryPressure,
    SwapUsed,
    SwapTotal,
    /// Bytes swapped in per second.
    SwapIn,
    SwapOut,
    /// Page-ins per second.
    Pageins,
    Compressions,
    Decompressions,
    /// The system's power, in watts.
    Power,
    /// The system's power less the GPU's, in watts.
    PowerRemainder,
    SocCelsius,
    /// One fan's speed, by its number, in rpm.
    FanSpeed(u32),
    /// The mean speed of the fans read, in rpm.
    FanMean,
    ThermalPressure,
    /// Bytes every interface received per second.
    NetworkReceived,
    NetworkSent,
    NetworkReceivedPackets,
    NetworkSentPackets,
    NetworkReceiveErrors,
    NetworkSendErrors,
    /// Bytes every disk read per second.
    DiskRead,
    DiskWritten,
    /// Read operations of every disk per second.
    DiskReads,
    DiskWrites,
    /// The mean time of the disks' reads, in milliseconds.
    DiskReadLatency,
    DiskWriteLatency,
    DiskReadErrors,
    DiskWriteErrors,
    /// The battery's charge as a share of its full charge, in percent.
    BatteryCharge,
    /// The battery's power, in watts, negative while it discharges.
    BatteryPower,
    /// Whether the battery charges, one where it does.
    BatteryCharging,
}

/// One of the chip's two performance levels, as the machine's facts order them: the fastest
/// first, the instance 0 of a level's line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CpuLevel {
    Fastest,
    Slower,
}

/// The window of a load average: one, five or fifteen minutes, instances 0, 1 and 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LoadWindow {
    One,
    Five,
    Fifteen,
}

/// What a line reads of one second: its tick, its whole-Mac values sorted by series, the count
/// of logical CPUs of each performance level, the fastest first, where the facts hold them, and
/// the labels of its file sorted by series, which name each core state's clock.
#[derive(Clone, Copy, Debug)]
pub struct SecondReadings<'second> {
    pub tick: &'second Tick,
    pub machine: &'second [MachineValue],
    pub levels: Option<[u32; 2]>,
    pub labels: &'second [Label],
}

impl Line {
    /// The line's code in a summary column's id, which names it in every file, so a line keeps
    /// its code for good and a new line takes a code no line had.
    #[must_use]
    pub fn code(self) -> u16 {
        match self {
            Self::CpuBusy => 1,
            Self::CpuLevelBusy(_) => 2,
            Self::CpuLevelFrequency(_) => 3,
            Self::LogicalCpus => 4,
            Self::LogicalCpuBusy(_) => 5,
            Self::LoadAverage(_) => 10,
            Self::OpenFiles => 11,
            Self::OpenFilesShare => 12,
            Self::CpuCelsius => 13,
            Self::GpuActive => 20,
            Self::GpuPower => 21,
            Self::GpuMemoryInUse => 22,
            Self::GpuMemoryAllocated => 23,
            Self::GpuCelsius => 24,
            Self::MemoryApp => 30,
            Self::MemoryWired => 31,
            Self::MemoryCompressed => 32,
            Self::MemoryTotal => 33,
            Self::MemoryUsed => 34,
            Self::MemoryPressure => 35,
            Self::SwapUsed => 36,
            Self::SwapTotal => 37,
            Self::SwapIn => 38,
            Self::SwapOut => 39,
            Self::Pageins => 40,
            Self::Compressions => 41,
            Self::Decompressions => 42,
            Self::Power => 50,
            Self::PowerRemainder => 51,
            Self::SocCelsius => 52,
            Self::FanSpeed(_) => 53,
            Self::FanMean => 54,
            Self::ThermalPressure => 55,
            Self::NetworkReceived => 60,
            Self::NetworkSent => 61,
            Self::NetworkReceivedPackets => 62,
            Self::NetworkSentPackets => 63,
            Self::NetworkReceiveErrors => 64,
            Self::NetworkSendErrors => 65,
            Self::DiskRead => 70,
            Self::DiskWritten => 71,
            Self::DiskReads => 72,
            Self::DiskWrites => 73,
            Self::DiskReadLatency => 74,
            Self::DiskWriteLatency => 75,
            Self::DiskReadErrors => 76,
            Self::DiskWriteErrors => 77,
            Self::BatteryCharge => 80,
            Self::BatteryPower => 81,
            Self::BatteryCharging => 82,
        }
    }

    /// The line's instance: a level's or a load window's place, a CPU's or a fan's number, and
    /// zero for a line of one series.
    #[must_use]
    pub fn instance(self) -> u32 {
        match self {
            Self::CpuLevelBusy(level) | Self::CpuLevelFrequency(level) => level.instance(),
            Self::LoadAverage(window) => window.instance(),
            Self::LogicalCpuBusy(number) | Self::FanSpeed(number) => number,
            _ => 0,
        }
    }

    /// The line of code `code` and instance `instance`, none where no line has them.
    #[must_use]
    pub fn of(code: u16, instance: u32) -> Option<Self> {
        match code {
            2 => CpuLevel::of(instance).map(Self::CpuLevelBusy),
            3 => CpuLevel::of(instance).map(Self::CpuLevelFrequency),
            5 => (instance < CPUS_MAX).then_some(Self::LogicalCpuBusy(instance)),
            10 => LoadWindow::of(instance).map(Self::LoadAverage),
            53 => (instance < FANS_MAX).then_some(Self::FanSpeed(instance)),
            _ => {
                let line = ONE_SERIES
                    .binary_search_by_key(&code, |line| line.code())
                    .ok()
                    .map(|index| ONE_SERIES[index]);
                line.filter(|_| instance == 0)
            }
        }
    }
}

/// Every line of one series, in the order of its code.
const ONE_SERIES: [Line; 45] = [
    Line::CpuBusy,
    Line::LogicalCpus,
    Line::OpenFiles,
    Line::OpenFilesShare,
    Line::CpuCelsius,
    Line::GpuActive,
    Line::GpuPower,
    Line::GpuMemoryInUse,
    Line::GpuMemoryAllocated,
    Line::GpuCelsius,
    Line::MemoryApp,
    Line::MemoryWired,
    Line::MemoryCompressed,
    Line::MemoryTotal,
    Line::MemoryUsed,
    Line::MemoryPressure,
    Line::SwapUsed,
    Line::SwapTotal,
    Line::SwapIn,
    Line::SwapOut,
    Line::Pageins,
    Line::Compressions,
    Line::Decompressions,
    Line::Power,
    Line::PowerRemainder,
    Line::SocCelsius,
    Line::FanMean,
    Line::ThermalPressure,
    Line::NetworkReceived,
    Line::NetworkSent,
    Line::NetworkReceivedPackets,
    Line::NetworkSentPackets,
    Line::NetworkReceiveErrors,
    Line::NetworkSendErrors,
    Line::DiskRead,
    Line::DiskWritten,
    Line::DiskReads,
    Line::DiskWrites,
    Line::DiskReadLatency,
    Line::DiskWriteLatency,
    Line::DiskReadErrors,
    Line::DiskWriteErrors,
    Line::BatteryCharge,
    Line::BatteryPower,
    Line::BatteryCharging,
];

impl CpuLevel {
    const ALL: [Self; 2] = [Self::Fastest, Self::Slower];

    fn instance(self) -> u32 {
        match self {
            Self::Fastest => 0,
            Self::Slower => 1,
        }
    }

    fn of(instance: u32) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|level| level.instance() == instance)
    }
}

impl LoadWindow {
    const ALL: [Self; 3] = [Self::One, Self::Five, Self::Fifteen];

    fn instance(self) -> u32 {
        match self {
            Self::One => 0,
            Self::Five => 1,
            Self::Fifteen => 2,
        }
    }

    fn of(instance: u32) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|window| window.instance() == instance)
    }
}

/// Visits every line `second` may hold a value of: each line of one series, both levels' lines
/// where the facts hold levels, the three load averages, and a line of each CPU and each fan
/// the second read.
pub fn line_each(second: &SecondReadings<'_>, mut visit: impl FnMut(Line)) {
    for line in ONE_SERIES {
        visit(line);
    }
    if second.levels.is_some() {
        for level in CpuLevel::ALL {
            visit(Line::CpuLevelBusy(level));
            visit(Line::CpuLevelFrequency(level));
        }
    }
    for window in LoadWindow::ALL {
        visit(Line::LoadAverage(window));
    }
    for value in readings_of(second.machine, code("cpu_user_ticks")) {
        visit(Line::LogicalCpuBusy(value.series.instance));
    }
    for value in readings_of(second.machine, code("fan_rpm")) {
        visit(Line::FanSpeed(value.series.instance));
    }
}

/// What `line` reads of `second`, none where the second does not hold what it is made of or the
/// value is not a finite number, which no chart draws.
#[must_use]
pub fn line_value(line: Line, second: &SecondReadings<'_>) -> Option<f64> {
    // A reading's values are found by their series, so values out of that order would read as
    // a gap rather than fail.
    assert!(second.machine.is_sorted_by_key(|value| value.series));
    assert!(second.labels.is_sorted_by_key(|label| label.series));
    let value = match line {
        Line::CpuBusy
        | Line::CpuLevelBusy(_)
        | Line::CpuLevelFrequency(_)
        | Line::LogicalCpus
        | Line::LogicalCpuBusy(_) => cpu::line_value_cpu(line, second),
        Line::DiskRead
        | Line::DiskWritten
        | Line::DiskReads
        | Line::DiskWrites
        | Line::DiskReadLatency
        | Line::DiskWriteLatency
        | Line::DiskReadErrors
        | Line::DiskWriteErrors => disks::line_value_disks(line, second),
        _ => line_value_machine(line, second),
    }?;
    value.is_finite().then_some(value)
}

/// What a line of neither the CPUs nor the disks reads of `second`.
fn line_value_machine(line: Line, second: &SecondReadings<'_>) -> Option<f64> {
    let machine = second.machine;
    if let Some(&(_, [reading])) = AS_READ.iter().find(|(raw, _)| *raw == line) {
        return line_value_as_read(reading, second);
    }
    if let Some(&(_, [reading])) = NETWORK.iter().find(|(network, _)| *network == line) {
        // No interface read at all reads none sent, as the viewer's point_traffic does.
        let change = readings_of(machine, reading)
            .iter()
            .try_fold(0_u64, |sum, value| sum.checked_add(change_of(value)?))?;
        return rate(change, second);
    }
    match line {
        Line::FanSpeed(fan) => {
            let fans = readings_of(machine, code("fan_rpm"));
            let index = fans.binary_search_by_key(&fan, |value| value.series.instance);
            fan_speed(&fans[index.ok()?])
        }
        Line::FanMean => {
            let speeds = readings_of(machine, code("fan_rpm"))
                .iter()
                .filter_map(fan_speed);
            let (sum, count) = speeds.fold((0.0, 0_u32), |(sum, count), speed| {
                (sum + speed, count.strict_add(1))
            });
            (count > 0).then(|| sum / f64::from(count))
        }
        Line::OpenFilesShare => {
            let open = u64::try_from(reading_value(machine, code("open_files"))?).ok()?;
            let limit = u64::try_from(reading_value(machine, code("open_files_limit"))?).ok()?;
            share_percent(open, limit)
        }
        Line::GpuActive => {
            let states = readings_of(machine, code("gpu_state_active_ns"));
            let active = states
                .iter()
                .try_fold(0_u64, |sum, value| sum.checked_add(change_of(value)?))?;
            let elapsed = second.tick.elapsed_ns?;
            // No state read is no activity read, as the viewer's point_gpu reads it.
            if states.is_empty() {
                None
            } else {
                share_percent(active, elapsed)
            }
        }
        Line::GpuPower => line_value_gpu_power(second),
        Line::MemoryApp => line_value_memory_app(machine),
        Line::MemoryUsed => {
            let wired = as_read(machine, code("memory_wired_bytes"))?;
            let compressed = as_read(machine, code("memory_compressed_bytes"))?;
            Some(line_value_memory_app(machine)? + wired + compressed)
        }
        Line::PowerRemainder => {
            Some(as_read(machine, code("power_watts"))? - line_value_gpu_power(second)?)
        }
        Line::BatteryCharge => {
            let charge = reading_value(machine, code("battery_charge_current"))?;
            let maximum = reading_value(machine, code("battery_charge_maximum"))?;
            share_percent(u64::try_from(charge).ok()?, u64::try_from(maximum).ok()?)
        }
        Line::BatteryPower => {
            let current_ma = as_read(machine, code("battery_current_ma"))?;
            let voltage_mv = as_read(machine, code("battery_voltage_mv"))?;
            Some(current_ma * voltage_mv / 1e6)
        }
        _ => unreachable!("{line:?} is a line of the CPUs or the disks"),
    }
}

/// A gauge's or a float's value as read, or a counter's change per second.
fn line_value_as_read(reading: u16, second: &SecondReadings<'_>) -> Option<f64> {
    let Some(catalog) = machine_reading(reading) else {
        unreachable!("every line reads a reading of the catalog");
    };
    if catalog.kind == Kind::Counter {
        let value = readings_of(second.machine, reading)
            .iter()
            .find(|value| value.series.instance == 0)?;
        rate(change_of(value)?, second)
    } else {
        as_read(second.machine, reading)
    }
}

/// The GPU's energy change over the elapsed time: nanojoules over nanoseconds, in watts.
fn line_value_gpu_power(second: &SecondReadings<'_>) -> Option<f64> {
    let energy = readings_of(second.machine, code("gpu_energy_nj"))
        .iter()
        .find(|value| value.series.instance == 0)?;
    let elapsed = second.tick.elapsed_ns.filter(|&elapsed| elapsed > 0)?;
    Some(f64_from_u64(change_of(energy)?) / f64_from_u64(elapsed))
}

/// The speed a fan read, none where the SMC gave no number or a negative one, which is no
/// speed, as the viewer's `fan_speed` reads it.
fn fan_speed(value: &MachineValue) -> Option<f64> {
    let speed = number_of(Kind::Float, value.value);
    (speed.is_finite() && speed >= 0.0).then_some(speed)
}

/// Anonymous memory less what macOS may purge, none where the purgeable passes the anonymous.
fn line_value_memory_app(machine: &[MachineValue]) -> Option<f64> {
    let anonymous = reading_value(machine, code("memory_anonymous_bytes"))?;
    let purgeable = reading_value(machine, code("memory_purgeable_bytes"))?;
    let app = anonymous.checked_sub(purgeable)?;
    (app >= 0).then(|| f64_from_i64(app))
}

/// The whole-Mac readings `line` reads of a second.
#[must_use]
pub fn line_readings(line: Line) -> &'static [u16] {
    if let Some((_, readings)) = AS_READ.iter().find(|(raw, _)| *raw == line) {
        return readings;
    }
    if let Some((_, readings)) = NETWORK.iter().find(|(network, _)| *network == line) {
        return readings;
    }
    match line {
        Line::CpuBusy | Line::CpuLevelBusy(_) | Line::LogicalCpus | Line::LogicalCpuBusy(_) => {
            &cpu::CPU_TICKS
        }
        Line::CpuLevelFrequency(_) => &CORE_STATES,
        Line::DiskRead
        | Line::DiskWritten
        | Line::DiskReads
        | Line::DiskWrites
        | Line::DiskReadLatency
        | Line::DiskWriteLatency
        | Line::DiskReadErrors
        | Line::DiskWriteErrors => disks::line_readings_disks(line),
        Line::FanSpeed(_) | Line::FanMean => &FANS,
        Line::OpenFilesShare => &OPEN_FILES,
        Line::GpuActive => &GPU_STATES,
        Line::GpuPower => &GPU_ENERGY,
        Line::MemoryApp => &MEMORY_APP,
        Line::MemoryUsed => &MEMORY_USED,
        Line::PowerRemainder => &POWER_REMAINDER,
        Line::BatteryCharge => &BATTERY_CHARGE,
        Line::BatteryPower => &BATTERY_POWER,
        _ => unreachable!("{line:?} reads one reading as read"),
    }
}

/// Each line that draws one reading of one series: a gauge or a float as read, a counter as its
/// change per second.
static AS_READ: [(Line, [u16; 1]); 23] = [
    (Line::LoadAverage(LoadWindow::One), [code("load_average_1")]),
    (
        Line::LoadAverage(LoadWindow::Five),
        [code("load_average_5")],
    ),
    (
        Line::LoadAverage(LoadWindow::Fifteen),
        [code("load_average_15")],
    ),
    (Line::OpenFiles, [code("open_files")]),
    (Line::CpuCelsius, [code("cpu_celsius")]),
    (Line::GpuMemoryInUse, [code("gpu_memory_in_use_bytes")]),
    (
        Line::GpuMemoryAllocated,
        [code("gpu_memory_allocated_bytes")],
    ),
    (Line::GpuCelsius, [code("gpu_celsius")]),
    (Line::MemoryWired, [code("memory_wired_bytes")]),
    (Line::MemoryCompressed, [code("memory_compressed_bytes")]),
    (Line::MemoryTotal, [code("memory_total_bytes")]),
    (Line::MemoryPressure, [code("memory_pressure")]),
    (Line::SwapUsed, [code("swap_used_bytes")]),
    (Line::SwapTotal, [code("swap_total_bytes")]),
    (Line::SwapIn, [code("swapped_in_bytes")]),
    (Line::SwapOut, [code("swapped_out_bytes")]),
    (Line::Pageins, [code("memory_pageins")]),
    (Line::Compressions, [code("memory_compressions")]),
    (Line::Decompressions, [code("memory_decompressions")]),
    (Line::Power, [code("power_watts")]),
    (Line::SocCelsius, [code("soc_celsius")]),
    (Line::ThermalPressure, [code("thermal_pressure")]),
    (Line::BatteryCharging, [code("battery_charging")]),
];

/// Each network line and the counter of every interface it sums.
static NETWORK: [(Line, [u16; 1]); 6] = [
    (Line::NetworkReceived, [code("interface_received_bytes")]),
    (Line::NetworkSent, [code("interface_sent_bytes")]),
    (
        Line::NetworkReceivedPackets,
        [code("interface_received_packets")],
    ),
    (Line::NetworkSentPackets, [code("interface_sent_packets")]),
    (
        Line::NetworkReceiveErrors,
        [code("interface_receive_errors")],
    ),
    (Line::NetworkSendErrors, [code("interface_send_errors")]),
];

/// The time each core spent in each of its frequency states.
static CORE_STATES: [u16; 1] = [code("core_state_active_ns")];
static FANS: [u16; 1] = [code("fan_rpm")];
static OPEN_FILES: [u16; 2] = [code("open_files"), code("open_files_limit")];
static GPU_STATES: [u16; 1] = [code("gpu_state_active_ns")];
static GPU_ENERGY: [u16; 1] = [code("gpu_energy_nj")];
static MEMORY_APP: [u16; 2] = [
    code("memory_anonymous_bytes"),
    code("memory_purgeable_bytes"),
];
static MEMORY_USED: [u16; 4] = [
    code("memory_wired_bytes"),
    code("memory_compressed_bytes"),
    code("memory_anonymous_bytes"),
    code("memory_purgeable_bytes"),
];
static POWER_REMAINDER: [u16; 2] = [code("power_watts"), code("gpu_energy_nj")];
static BATTERY_CHARGE: [u16; 2] = [
    code("battery_charge_current"),
    code("battery_charge_maximum"),
];
static BATTERY_POWER: [u16; 2] = [code("battery_current_ma"), code("battery_voltage_mv")];

/// The change a counter's value holds, none where it went back, which no counter's change does.
fn change_of(value: &MachineValue) -> Option<u64> {
    u64::try_from(value.value).ok()
}

/// `change` per second of the time since the tick before, none where the tick has none, which a
/// run's first tick and a tick after a missed one lack, so the line breaks there.
fn rate(change: u64, second: &SecondReadings<'_>) -> Option<f64> {
    let elapsed = second.tick.elapsed_ns.filter(|&elapsed| elapsed > 0)?;
    Some(f64_from_u64(change) * 1e9 / f64_from_u64(elapsed))
}

/// The values of `reading` in `machine`, which is sorted by series, each instance once.
fn readings_of(machine: &[MachineValue], reading: u16) -> &[MachineValue] {
    let start = machine.partition_point(|value| value.series.reading < reading);
    let end = machine.partition_point(|value| value.series.reading <= reading);
    &machine[start..end]
}

/// The value of the one series of `reading`, its instance 0.
fn reading_value(machine: &[MachineValue], reading: u16) -> Option<i64> {
    readings_of(machine, reading)
        .iter()
        .find(|value| value.series.instance == 0)
        .map(|value| value.value)
}

/// What a reading of `kind` holds as a number: a gauge's value or a float's IEEE bits.
fn number_of(kind: Kind, value: i64) -> f64 {
    match kind {
        Kind::Float => f64::from_bits(value.cast_unsigned()),
        Kind::Gauge | Kind::Counter => f64_from_i64(value),
    }
}

/// `value` as the nearest float, without a cast.
fn f64_from_i64(value: i64) -> f64 {
    let magnitude = f64_from_u64(value.unsigned_abs());
    if value < 0 { -magnitude } else { magnitude }
}

/// `part` of `whole` in percent, none where `whole` is zero.
fn share_percent(part: u64, whole: u64) -> Option<f64> {
    if whole == 0 {
        return None;
    }
    Some(f64_from_u64(part) * 100.0 / f64_from_u64(whole))
}

/// The reading `reading` as read, a gauge's value or a float's, none for a counter.
fn as_read(machine: &[MachineValue], reading: u16) -> Option<f64> {
    let kind = machine_reading(reading)?.kind;
    assert_ne!(kind, Kind::Counter);
    reading_value(machine, reading).map(|value| number_of(kind, value))
}
