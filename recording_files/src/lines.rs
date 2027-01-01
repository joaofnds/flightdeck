//! The lines a page reads of the whole Mac, each computed from one second by the one function
//! here, so every reader and every summary of a line reads it the same way
//! (docs/recording-format.md, Summaries).
use crate::convert::{f64_from_i64, f64_from_u64};
use crate::machine::{CPUS_MAX, FANS_MAX, Kind, code, machine_reading};
use crate::second::{Label, MachineValue, Tick};

pub(crate) mod counts;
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
/// The codes of the lines: one for each line of one series, and one for each of the five kinds
/// of several, a level's busy share and clock, a CPU's busy share, a load average and a fan's
/// speed.
pub const LINE_CODES_COUNT: usize = ONE_SERIES.len() + 5;
const LINE_FANS_COUNT: usize = 10;
const _: () = assert!(CPUS_MAX == 1_024);
const _: () = assert!(FANS_MAX == 10);

/// A line a page reads of the whole Mac. A summary column names it by its code, and a line of
/// several series, such as one of each CPU, by its instance too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Line {
    /// The share of every CPU's ticks that were busy, in percent.
    CpuBusy,
    /// The mean busy share of one performance level's CPUs, in percent.
    CpuLevelBusy(CpuLevel),
    /// The mean clock of one performance level's active cores, in GHz.
    CpuLevelFrequency(CpuLevel),
    /// Each CPU's busy share added up, in percent, so one CPU busy all second reads 100%.
    CpuBusySum,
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
    /// Driver snapshots, distinct from the `IOReport` time in active states.
    GpuDriver(GpuStatistic),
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
    /// Memory macOS has not given to any use.
    MemoryFree,
    /// Memory holding files' contents, which macOS can drop and read again.
    MemoryFileBacked,
    /// Memory apps gave back for macOS to reclaim when it runs short.
    MemoryPurgeable,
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
    /// The heat macOS says the Mac is under, from 0 for nominal to 3 for critical.
    ThermalState,
    /// Bytes every interface received per second.
    NetworkReceived,
    NetworkSent,
    NetworkReceivedPackets,
    NetworkSentPackets,
    NetworkReceiveErrors,
    NetworkSendErrors,
    /// Bytes every interface received and sent per second.
    NetworkReceivedSent,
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
    /// Bytes every disk read and wrote per second.
    DiskReadWritten,
    /// The battery's charge as a share of its full charge, in percent.
    BatteryCharge,
    /// The battery's power, in watts, negative while it discharges.
    BatteryPower,
    /// Whether the battery charges, one where it does.
    BatteryCharging,
    /// What the battery holds when full as a share of what it was designed to hold, in percent.
    BatteryHealth,
    /// The charge cycles the battery has been through.
    BatteryCycles,
    /// The rating of the power adapter the Mac is plugged into, in watts.
    BatteryAdapter,
    /// The CPU time the recording process spent over the time since the tick before, in percent
    /// of one core.
    RecordingCpu,
    /// The recording process's memory footprint.
    RecordingFootprint,
}

/// The code of a line this build knows. A column of a code it does not know is left out where its
/// id is read, and nothing after checks the code again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LineCode(u16);

impl LineCode {
    /// The code `code`, none where this build knows no such line.
    #[must_use]
    pub fn of(code: u16) -> Option<Self> {
        Line::of(code, 0).map(|_| Self(code))
    }

    #[must_use]
    pub fn code(self) -> u16 {
        self.0
    }

    /// Whether its line has instance `instance`.
    #[must_use]
    pub fn has(self, instance: u32) -> bool {
        Line::of(self.0, instance).is_some()
    }
}

/// An individual field from the GPU driver's performance statistics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GpuStatistic {
    DevicePercent,
    RendererPercent,
    TilerPercent,
    RecoveryCount,
    LastRecoveryTime,
    DriverInUseBytes,
    AllocatedPBSize,
    SplitSceneCount,
    TiledSceneBytes,
}

impl GpuStatistic {
    /// Each statistic has a permanent summary code and a single source gauge.
    fn codes(self) -> (u16, &'static [u16]) {
        match self {
            Self::DevicePercent => (100, const { &[code("gpu_device_percent")] }),
            Self::RendererPercent => (101, const { &[code("gpu_renderer_percent")] }),
            Self::TilerPercent => (102, const { &[code("gpu_tiler_percent")] }),
            Self::RecoveryCount => (103, const { &[code("gpu_recovery_count")] }),
            Self::LastRecoveryTime => (104, const { &[code("gpu_last_recovery_time")] }),
            Self::DriverInUseBytes => (105, const { &[code("gpu_driver_in_use_bytes")] }),
            Self::AllocatedPBSize => (106, const { &[code("gpu_allocated_pb_size")] }),
            Self::SplitSceneCount => (107, const { &[code("gpu_split_scene_count")] }),
            Self::TiledSceneBytes => (108, const { &[code("gpu_tiled_scene_bytes")] }),
        }
    }

    fn sample(self, machine: &[MachineValue]) -> Option<Sample> {
        let raw = u64::try_from(reading_value(machine, self.codes().1[0])?).ok()?;
        if matches!(
            self,
            Self::DevicePercent | Self::RendererPercent | Self::TilerPercent
        ) && raw > 100
        {
            return None;
        }
        Some(Sample::Unsigned(raw))
    }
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

/// What a line reads of one second: its tick, its whole-Mac values sorted by series, one of
/// each, the count of logical CPUs of each performance level, the fastest first, where the
/// facts hold them, and the labels of its file sorted by series, which name each core state's
/// clock.
#[derive(Clone, Copy, Debug)]
pub struct SecondReadings<'second> {
    tick: &'second Tick,
    machine: &'second [MachineValue],
    levels: Option<[u32; 2]>,
    labels: &'second [Label],
    refused: &'second [u16],
}

impl<'second> SecondReadings<'second> {
    /// The readings of the second `tick` read `machine` in, with the levels `levels` and the
    /// labels `labels`.
    ///
    /// # Panics
    ///
    /// Where `machine` or `labels` is out of series order, or `machine` holds a series twice,
    /// since a line finds a reading's values and a state's clock by their series, so a value
    /// out of that order would read as a gap and one held twice would count twice, rather than
    /// fail.
    #[must_use]
    pub fn new(
        tick: &'second Tick,
        machine: &'second [MachineValue],
        levels: Option<[u32; 2]>,
        labels: &'second [Label],
    ) -> Self {
        assert!(machine.is_sorted_by(|left, right| left.series < right.series));
        assert!(labels.is_sorted_by_key(|label| label.series));
        Self {
            tick,
            machine,
            levels,
            labels,
            refused: &[],
        }
    }

    pub(crate) fn with_refused(mut self, refused: &'second [u16]) -> Self {
        self.refused = refused;
        self
    }
}

impl Line {
    /// The line's code in a summary column's id, which names it in every file, so a line keeps
    /// its code for good and a new line takes a code no line had. A change to what a line
    /// computes makes a new line, with a new code, since the files already written keep the
    /// values the old function computed.
    #[must_use]
    pub fn code(self) -> u16 {
        match self {
            Self::CpuBusy => 1,
            Self::CpuLevelBusy(_) => 2,
            Self::CpuLevelFrequency(_) => 3,
            Self::LogicalCpus => 4,
            Self::LogicalCpuBusy(_) => 5,
            Self::CpuBusySum => 6,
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
            Self::MemoryFree => 43,
            Self::MemoryFileBacked => 44,
            Self::MemoryPurgeable => 45,
            Self::Power => 50,
            Self::PowerRemainder => 51,
            Self::SocCelsius => 52,
            Self::FanSpeed(_) => 53,
            Self::FanMean => 54,
            Self::ThermalPressure => 55,
            Self::ThermalState => 56,
            Self::NetworkReceived => 60,
            Self::NetworkSent => 61,
            Self::NetworkReceivedPackets => 62,
            Self::NetworkSentPackets => 63,
            Self::NetworkReceiveErrors => 64,
            Self::NetworkSendErrors => 65,
            Self::NetworkReceivedSent => 66,
            Self::DiskRead => 70,
            Self::DiskWritten => 71,
            Self::DiskReads => 72,
            Self::DiskWrites => 73,
            Self::DiskReadLatency => 74,
            Self::DiskWriteLatency => 75,
            Self::DiskReadErrors => 76,
            Self::DiskWriteErrors => 77,
            Self::DiskReadWritten => 78,
            Self::BatteryCharge => 80,
            Self::BatteryPower => 81,
            Self::BatteryCharging => 82,
            Self::BatteryHealth => 83,
            Self::BatteryCycles => 84,
            Self::BatteryAdapter => 85,
            Self::RecordingCpu => 90,
            Self::RecordingFootprint => 91,
            Self::GpuDriver(field) => field.codes().0,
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
            Self::CpuBusy
            | Self::CpuBusySum
            | Self::LogicalCpus
            | Self::OpenFiles
            | Self::OpenFilesShare
            | Self::CpuCelsius
            | Self::GpuActive
            | Self::GpuPower
            | Self::GpuMemoryInUse
            | Self::GpuMemoryAllocated
            | Self::GpuCelsius
            | Self::GpuDriver(_)
            | Self::MemoryApp
            | Self::MemoryWired
            | Self::MemoryCompressed
            | Self::MemoryTotal
            | Self::MemoryUsed
            | Self::MemoryPressure
            | Self::SwapUsed
            | Self::SwapTotal
            | Self::SwapIn
            | Self::SwapOut
            | Self::Pageins
            | Self::Compressions
            | Self::Decompressions
            | Self::MemoryFree
            | Self::MemoryFileBacked
            | Self::MemoryPurgeable
            | Self::Power
            | Self::PowerRemainder
            | Self::SocCelsius
            | Self::FanMean
            | Self::ThermalPressure
            | Self::ThermalState
            | Self::NetworkReceived
            | Self::NetworkSent
            | Self::NetworkReceivedPackets
            | Self::NetworkSentPackets
            | Self::NetworkReceiveErrors
            | Self::NetworkSendErrors
            | Self::NetworkReceivedSent
            | Self::DiskRead
            | Self::DiskWritten
            | Self::DiskReads
            | Self::DiskWrites
            | Self::DiskReadLatency
            | Self::DiskWriteLatency
            | Self::DiskReadErrors
            | Self::DiskWriteErrors
            | Self::DiskReadWritten
            | Self::BatteryCharge
            | Self::BatteryPower
            | Self::BatteryCharging
            | Self::BatteryHealth
            | Self::BatteryCycles
            | Self::BatteryAdapter
            | Self::RecordingCpu
            | Self::RecordingFootprint => 0,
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
const ONE_SERIES: [Line; 66] = [
    Line::CpuBusy,
    Line::LogicalCpus,
    Line::CpuBusySum,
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
    Line::MemoryFree,
    Line::MemoryFileBacked,
    Line::MemoryPurgeable,
    Line::Power,
    Line::PowerRemainder,
    Line::SocCelsius,
    Line::FanMean,
    Line::ThermalPressure,
    Line::ThermalState,
    Line::NetworkReceived,
    Line::NetworkSent,
    Line::NetworkReceivedPackets,
    Line::NetworkSentPackets,
    Line::NetworkReceiveErrors,
    Line::NetworkSendErrors,
    Line::NetworkReceivedSent,
    Line::DiskRead,
    Line::DiskWritten,
    Line::DiskReads,
    Line::DiskWrites,
    Line::DiskReadLatency,
    Line::DiskWriteLatency,
    Line::DiskReadErrors,
    Line::DiskWriteErrors,
    Line::DiskReadWritten,
    Line::BatteryCharge,
    Line::BatteryPower,
    Line::BatteryCharging,
    Line::BatteryHealth,
    Line::BatteryCycles,
    Line::BatteryAdapter,
    Line::RecordingCpu,
    Line::RecordingFootprint,
    Line::GpuDriver(GpuStatistic::DevicePercent),
    Line::GpuDriver(GpuStatistic::RendererPercent),
    Line::GpuDriver(GpuStatistic::TilerPercent),
    Line::GpuDriver(GpuStatistic::RecoveryCount),
    Line::GpuDriver(GpuStatistic::LastRecoveryTime),
    Line::GpuDriver(GpuStatistic::DriverInUseBytes),
    Line::GpuDriver(GpuStatistic::AllocatedPBSize),
    Line::GpuDriver(GpuStatistic::SplitSceneCount),
    Line::GpuDriver(GpuStatistic::TiledSceneBytes),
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
    line_sample(line, second)?.value()
}

/// Without active time or completed operations a mean has no denominator.
/// Keep it distinct from a missing tick without assigning it a numeric value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Sample {
    Value(f64),
    /// Keep the exact integer for inspection even when a summary rounds it.
    Unsigned(u64),
    Idle,
}

const _: () = assert!(size_of::<Option<Sample>>() == size_of::<Option<f64>>());

impl Sample {
    pub(crate) fn value(self) -> Option<f64> {
        match self {
            Self::Value(value) => Some(value),
            Self::Unsigned(value) => Some(f64_from_u64(value)),
            Self::Idle => None,
        }
    }
}

pub(crate) fn line_sample(line: Line, second: &SecondReadings<'_>) -> Option<Sample> {
    let machine = second.machine;
    let value = match line {
        Line::CpuBusy => cpu::line_value_cpu_busy(second),
        Line::CpuLevelBusy(level) => cpu::line_value_cpu_level_busy(second, level),
        Line::CpuLevelFrequency(level) => return cpu::line_value_cpu_frequency(second, level),
        Line::LogicalCpus => cpu::line_value_logical_cpus(second),
        Line::LogicalCpuBusy(cpu) => cpu::line_value_logical_cpu_busy(second, cpu),
        Line::CpuBusySum => cpu::line_value_cpu_busy_sum(second),
        Line::LoadAverage(_)
        | Line::OpenFiles
        | Line::CpuCelsius
        | Line::GpuMemoryInUse
        | Line::GpuMemoryAllocated
        | Line::GpuCelsius
        | Line::MemoryWired
        | Line::MemoryCompressed
        | Line::MemoryTotal
        | Line::MemoryPressure
        | Line::SwapUsed
        | Line::SwapTotal
        | Line::SwapIn
        | Line::SwapOut
        | Line::Pageins
        | Line::Compressions
        | Line::Decompressions
        | Line::MemoryFree
        | Line::MemoryFileBacked
        | Line::MemoryPurgeable
        | Line::Power
        | Line::SocCelsius
        | Line::ThermalPressure
        | Line::ThermalState
        | Line::BatteryCharging
        | Line::BatteryCycles
        | Line::BatteryAdapter
        | Line::RecordingFootprint => line_value_as_read(line_reading(line), second),
        Line::GpuDriver(field) => return field.sample(machine),
        Line::NetworkReceived
        | Line::NetworkSent
        | Line::NetworkReceivedPackets
        | Line::NetworkSentPackets
        | Line::NetworkReceiveErrors
        | Line::NetworkSendErrors
        | Line::NetworkReceivedSent => line_value_network(line_readings(line), second),
        Line::DiskRead
        | Line::DiskWritten
        | Line::DiskReads
        | Line::DiskWrites
        | Line::DiskReadErrors
        | Line::DiskWriteErrors => disks::line_value_disks_sum(line_readings(line), second),
        Line::DiskReadWritten => disks::line_value_disks_read_written(second),
        Line::DiskReadLatency | Line::DiskWriteLatency => {
            return disks::line_value_disks_latency(line_readings(line), second);
        }
        Line::FanSpeed(fan) => line_value_fan_speed(machine, fan),
        Line::FanMean => line_value_fan_mean(machine),
        Line::OpenFilesShare => line_value_open_files_share(machine),
        Line::GpuActive => line_value_gpu_active(second),
        Line::GpuPower => line_value_gpu_power(second),
        Line::MemoryApp => line_value_memory_app(machine),
        Line::MemoryUsed => line_value_memory_used(machine),
        Line::PowerRemainder => line_value_power_remainder(second),
        Line::BatteryCharge => line_value_battery_charge(machine),
        Line::BatteryPower => line_value_battery_power(machine),
        Line::BatteryHealth => line_value_battery_health(machine),
        Line::RecordingCpu => line_value_recording_cpu(second),
    }?;
    value.is_finite().then_some(Sample::Value(value))
}

/// The one reading a line of one reading reads, as `line_readings` names it.
fn line_reading(line: Line) -> u16 {
    let &[reading] = line_readings(line) else {
        unreachable!("{line:?} reads one reading");
    };
    reading
}

/// A gauge's or a float's value as read, or a counter's change per second.
fn line_value_as_read(reading: u16, second: &SecondReadings<'_>) -> Option<f64> {
    if reading_kind(reading) == Kind::Counter {
        let value = readings_of(second.machine, reading)
            .iter()
            .find(|value| value.series.instance == 0)?;
        rate(change_of(value)?, second)
    } else {
        as_read(second.machine, reading)
    }
}

/// The change per second of `counters` summed over the interfaces the second holds a change of,
/// which leaves out an interface the tick before did not read, such as one that came up since, and
/// one whose counter went back, rather than break the line where the others were read. None where
/// it holds no change of one of them.
fn line_value_network(counters: &[u16], second: &SecondReadings<'_>) -> Option<f64> {
    let change = counters.iter().try_fold(0_u64, |sum, &counter| {
        let values = readings_of(second.machine, counter);
        if values.is_empty() {
            return None;
        }
        let mut values = values.iter();
        values.try_fold(sum, |sum, value| sum.checked_add(change_of(value)?))
    })?;
    rate(change, second)
}

/// The speed of the fan numbered `fan`.
fn line_value_fan_speed(machine: &[MachineValue], fan: u32) -> Option<f64> {
    let fans = readings_of(machine, code("fan_rpm"));
    let index = fans.binary_search_by_key(&fan, |value| value.series.instance);
    fan_speed(&fans[index.ok()?])
}

/// The open files as a share of their limit.
fn line_value_open_files_share(machine: &[MachineValue]) -> Option<f64> {
    let open = u64::try_from(reading_value(machine, code("open_files"))?).ok()?;
    let limit = u64::try_from(reading_value(machine, code("open_files_limit"))?).ok()?;
    share_percent(open, limit)
}

/// The mean speed of the fans that read one.
fn line_value_fan_mean(machine: &[MachineValue]) -> Option<f64> {
    let speeds = readings_of(machine, code("fan_rpm"))
        .iter()
        .filter_map(fan_speed);
    let (sum, count) = speeds.fold((0.0, 0_u32), |(sum, count), speed| {
        (sum + speed, count.strict_add(1))
    });
    (count > 0).then(|| sum / f64::from(count))
}

/// The time the GPU spent in its active states as a share of the time since the tick before.
fn line_value_gpu_active(second: &SecondReadings<'_>) -> Option<f64> {
    let states = readings_of(second.machine, code("gpu_state_active_ns"));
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

/// The CPU time the recording process spent over the elapsed time, in percent of one core.
fn line_value_recording_cpu(second: &SecondReadings<'_>) -> Option<f64> {
    let cpu = readings_of(second.machine, code("recording_cpu_ns"))
        .iter()
        .find(|value| value.series.instance == 0)?;
    share_percent(change_of(cpu)?, second.tick.elapsed_ns?)
}

/// The system's power less the GPU's, in watts.
fn line_value_power_remainder(second: &SecondReadings<'_>) -> Option<f64> {
    Some(as_read(second.machine, code("power_watts"))? - line_value_gpu_power(second)?)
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

/// App, wired and compressed memory.
fn line_value_memory_used(machine: &[MachineValue]) -> Option<f64> {
    let wired = as_read(machine, code("memory_wired_bytes"))?;
    let compressed = as_read(machine, code("memory_compressed_bytes"))?;
    Some(line_value_memory_app(machine)? + wired + compressed)
}

/// The battery's charge as a share of its full charge.
fn line_value_battery_charge(machine: &[MachineValue]) -> Option<f64> {
    let charge = reading_value(machine, code("battery_charge_current"))?;
    let maximum = reading_value(machine, code("battery_charge_maximum"))?;
    share_percent(u64::try_from(charge).ok()?, u64::try_from(maximum).ok()?)
}

/// What the battery holds when full as a share of its design, in percent.
fn line_value_battery_health(machine: &[MachineValue]) -> Option<f64> {
    let full = reading_value(machine, code("battery_full_charge_capacity"))?;
    let design = reading_value(machine, code("battery_design_capacity"))?;
    share_percent(u64::try_from(full).ok()?, u64::try_from(design).ok()?)
}

/// The battery's current times its voltage: milliamps by millivolts, in watts.
fn line_value_battery_power(machine: &[MachineValue]) -> Option<f64> {
    let current_ma = as_read(machine, code("battery_current_ma"))?;
    let voltage_mv = as_read(machine, code("battery_voltage_mv"))?;
    Some(current_ma * voltage_mv / 1e6)
}

/// Whether `line` reads the labels of its readings too, as a level's clock reads the clock of
/// each frequency state.
#[must_use]
pub fn line_reads_labels(line: Line) -> bool {
    matches!(line, Line::CpuLevelFrequency(_))
}

/// The whole-Mac readings `line` reads of a second.
#[must_use]
pub fn line_readings(line: Line) -> &'static [u16] {
    match line {
        Line::CpuBusy
        | Line::CpuLevelBusy(_)
        | Line::CpuBusySum
        | Line::LogicalCpus
        | Line::LogicalCpuBusy(_) => &cpu::CPU_TICKS,
        // The time each core spent in each of its frequency states.
        Line::CpuLevelFrequency(_) => const { &[code("core_state_active_ns")] },
        Line::LoadAverage(LoadWindow::One) => const { &[code("load_average_1")] },
        Line::LoadAverage(LoadWindow::Five) => const { &[code("load_average_5")] },
        Line::LoadAverage(LoadWindow::Fifteen) => const { &[code("load_average_15")] },
        Line::OpenFiles => const { &[code("open_files")] },
        Line::CpuCelsius => const { &[code("cpu_celsius")] },
        Line::GpuMemoryInUse => const { &[code("gpu_memory_in_use_bytes")] },
        Line::GpuMemoryAllocated => const { &[code("gpu_memory_allocated_bytes")] },
        Line::GpuCelsius => const { &[code("gpu_celsius")] },
        Line::GpuDriver(field) => field.codes().1,
        Line::MemoryWired => const { &[code("memory_wired_bytes")] },
        Line::MemoryCompressed => const { &[code("memory_compressed_bytes")] },
        Line::MemoryTotal => const { &[code("memory_total_bytes")] },
        Line::MemoryPressure => const { &[code("memory_pressure")] },
        Line::SwapUsed => const { &[code("swap_used_bytes")] },
        Line::SwapTotal => const { &[code("swap_total_bytes")] },
        Line::SwapIn => const { &[code("swapped_in_bytes")] },
        Line::SwapOut => const { &[code("swapped_out_bytes")] },
        Line::Pageins => const { &[code("memory_pageins")] },
        Line::Compressions => const { &[code("memory_compressions")] },
        Line::Decompressions => const { &[code("memory_decompressions")] },
        Line::MemoryFree => const { &[code("memory_free_bytes")] },
        Line::MemoryFileBacked => const { &[code("memory_file_backed_bytes")] },
        Line::MemoryPurgeable => const { &[code("memory_purgeable_bytes")] },
        Line::Power => const { &[code("power_watts")] },
        Line::SocCelsius => const { &[code("soc_celsius")] },
        Line::ThermalPressure => const { &[code("thermal_pressure")] },
        Line::ThermalState => const { &[code("thermal_state")] },
        Line::BatteryCharging => const { &[code("battery_charging")] },
        Line::BatteryCycles => const { &[code("battery_cycle_count")] },
        Line::BatteryAdapter => const { &[code("battery_adapter_watts")] },
        Line::NetworkReceived => const { &[code("interface_received_bytes")] },
        Line::NetworkSent => const { &[code("interface_sent_bytes")] },
        Line::NetworkReceivedPackets => const { &[code("interface_received_packets")] },
        Line::NetworkSentPackets => const { &[code("interface_sent_packets")] },
        Line::NetworkReceiveErrors => const { &[code("interface_receive_errors")] },
        Line::NetworkSendErrors => const { &[code("interface_send_errors")] },
        Line::NetworkReceivedSent => &NETWORK_RECEIVED_SENT,
        Line::DiskRead => const { &disks::sum_readings("disk_read_bytes") },
        Line::DiskWritten => const { &disks::sum_readings("disk_written_bytes") },
        Line::DiskReads => const { &disks::sum_readings("disk_reads") },
        Line::DiskWrites => const { &disks::sum_readings("disk_writes") },
        Line::DiskReadErrors => const { &disks::sum_readings("disk_read_errors") },
        Line::DiskWriteErrors => const { &disks::sum_readings("disk_write_errors") },
        Line::DiskReadWritten => &disks::READ_WRITTEN,
        Line::DiskReadLatency => &disks::READ_LATENCY,
        Line::DiskWriteLatency => &disks::WRITE_LATENCY,
        Line::FanSpeed(_) | Line::FanMean => const { &[code("fan_rpm")] },
        Line::OpenFilesShare => const { &[code("open_files"), code("open_files_limit")] },
        Line::GpuActive => const { &[code("gpu_state_active_ns")] },
        Line::GpuPower => const { &[code("gpu_energy_nj")] },
        Line::MemoryApp => &MEMORY_APP,
        Line::MemoryUsed => &MEMORY_USED,
        Line::PowerRemainder => const { &[code("power_watts"), code("gpu_energy_nj")] },
        Line::BatteryCharge => &BATTERY_CHARGE,
        Line::BatteryPower => const { &[code("battery_current_ma"), code("battery_voltage_mv")] },
        Line::BatteryHealth => &BATTERY_HEALTH,
        Line::RecordingCpu => const { &[code("recording_cpu_ns")] },
        Line::RecordingFootprint => const { &[code("recording_footprint_bytes")] },
    }
}

static NETWORK_RECEIVED_SENT: [u16; 2] = [
    code("interface_received_bytes"),
    code("interface_sent_bytes"),
];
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
static BATTERY_CHARGE: [u16; 2] = [
    code("battery_charge_current"),
    code("battery_charge_maximum"),
];
static BATTERY_HEALTH: [u16; 2] = [
    code("battery_full_charge_capacity"),
    code("battery_design_capacity"),
];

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
pub(crate) fn readings_of(machine: &[MachineValue], reading: u16) -> &[MachineValue] {
    let start = machine.partition_point(|value| value.series.reading < reading);
    let end = machine.partition_point(|value| value.series.reading <= reading);
    &machine[start..end]
}

/// The value of the one series of `reading`, its instance 0.
pub(crate) fn reading_value(machine: &[MachineValue], reading: u16) -> Option<i64> {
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

/// `part` of `whole` in percent, none where `whole` is zero.
fn share_percent(part: u64, whole: u64) -> Option<f64> {
    if whole == 0 {
        return None;
    }
    Some(f64_from_u64(part) * 100.0 / f64_from_u64(whole))
}

/// The reading `reading`, a gauge or a float, as read, none where the second did not read it.
fn as_read(machine: &[MachineValue], reading: u16) -> Option<f64> {
    let kind = reading_kind(reading);
    assert_ne!(kind, Kind::Counter);
    reading_value(machine, reading).map(|value| number_of(kind, value))
}

/// The kind of `reading`, which a line names by a code of the catalog.
fn reading_kind(reading: u16) -> Kind {
    let Some(catalog) = machine_reading(reading) else {
        unreachable!("every line reads a reading of the catalog");
    };
    catalog.kind
}
