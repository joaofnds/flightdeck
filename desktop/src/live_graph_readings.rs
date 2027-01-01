//! What a description calls each reading, and the unit a graph gives it. A description names
//! readings alone, so one reading has one unit in every graph.
use num_traits::ToPrimitive;
use recording_files::lines::{CpuLevel, GpuStatistic, Line};
use recording_files::summary::measure;

use crate::charts::states::StateRow;
use crate::live_board_format::Format;
use crate::live_projection::files_projection::line_of;

const GIBIBYTE: f32 = 1_073_741_824.0;
const MEBIBYTE: f32 = 1_048_576.0;
const MEGABYTE: f32 = 1e6;
/// A page of memory on a Mac with Apple silicon, the only one Flightdeck runs on.
const PAGE_BYTES: f32 = 16_384.0;
/// A full battery, so that its charge is always read against one.
const CHARGE_TOP_MIN: f32 = 100.0;
/// A tenth of a megabyte a second, since most of what a Mac sends is less than a disk moves.
const NETWORK_TOP_MIN: f32 = 0.1;

const NETWORK: Units = Units {
    top_min: NETWORK_TOP_MIN,
    ..Units::of(Format::Rate, MEGABYTE)
};

/// How a graph gives a reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Units {
    pub(crate) format: Format,
    /// What one of the format's unit is in the reading's own.
    pub(crate) divisor: f32,
    /// The lowest the graph's axis may end.
    pub(crate) top_min: f32,
}

impl Units {
    /// Those of a graph that draws nothing.
    pub(crate) const NONE: Self = Self::of(Format::Count, 1.0);

    /// Those of a graph of shares.
    pub(crate) const PERCENT: Self = Self::of(Format::Percent, 1.0);

    const fn of(format: Format, divisor: f32) -> Self {
        Self {
            format,
            divisor,
            top_min: format.top_min(),
        }
    }
}

/// How a graph gives a reading of processes. A part of the processor is known only beside how many
/// cores the Mac has, which the recording says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ProcessUnits {
    Of(Units),
    /// CPU time, as the part of all the time the cores it was spent on have.
    CoreTime(CoresOf),
}

/// The cores a reading of CPU time counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoresOf {
    Mac,
    Level(CpuLevel),
}

/// How many cores a Mac has, none where its recording doesn't say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CoreCounts {
    pub(crate) all: Option<u64>,
    /// Those of each performance level, the fastest first.
    pub(crate) levels: Option<[u64; 2]>,
}

/// What one percent of a second of one core is, in the nanoseconds of CPU time.
const CORE_PERCENT_NS: f32 = 1e7;

impl ProcessUnits {
    pub(crate) const fn format(self) -> Format {
        match self {
            Self::Of(units) => units.format,
            Self::CoreTime(_) => Format::Percent,
        }
    }

    /// Those of a Mac with `cores`, none for a part of the processor where nobody counted them.
    pub(crate) fn on(self, cores: CoreCounts) -> Option<Units> {
        match self {
            Self::Of(units) => Some(units),
            Self::CoreTime(CoresOf::Mac) => processor_units(cores.all),
            Self::CoreTime(CoresOf::Level(level)) => {
                processor_units(cores.levels.map(|[fastest, slower]| match level {
                    CpuLevel::Fastest => fastest,
                    CpuLevel::Slower => slower,
                }))
            }
        }
    }
}

/// How CPU time reads as a part of all that `cores` cores have, none where nobody counted them.
pub(crate) fn processor_units(cores: Option<u64>) -> Option<Units> {
    let cores = cores.filter(|cores| *cores > 0)?.to_f32()?;
    Some(Units {
        divisor: CORE_PERCENT_NS * cores,
        ..Units::PERCENT
    })
}

/// A reading of the whole Mac.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MacReading {
    pub(crate) resource: Option<&'static str>,
    pub(crate) key: String,
    pub(crate) channel: Option<usize>,
    pub(crate) line: Line,
    pub(crate) units: Units,
}

impl MacReading {
    /// The reading a description calls `name`, such as `network_rx_bps`, `storage.read_bps` or
    /// `load_average.0`: its key, after the device it is of and before its number among several.
    /// None where no reading has that name.
    pub(crate) fn named(name: &str) -> Option<Self> {
        let (resource, name) = match name.split_once('.') {
            Some(("storage", name)) => (Some("storage"), name),
            Some(("battery", name)) => (Some("battery"), name),
            _ => (None, name),
        };
        let numbered = name.rsplit_once('.');
        let (key, channel) = match numbered.map(|(key, number)| (key, number.parse::<usize>())) {
            Some((key, Ok(channel))) => (key, Some(channel)),
            _ => (name, None),
        };
        let line = line_of(resource, key, channel)?;
        Some(Self {
            resource,
            key: key.to_owned(),
            channel,
            line,
            units: line_units(line),
        })
    }

    /// Whether the reading goes below zero, as the battery's power does while it discharges.
    pub(crate) fn signed(&self) -> bool {
        self.line == Line::BatteryPower
    }

    /// What a row of a graph of states shows of the reading, none for one that names no states.
    pub(crate) fn state_row(&self) -> Option<StateRow> {
        match self.line {
            Line::MemoryPressure => Some(StateRow::MemoryPressure),
            Line::ThermalPressure => Some(StateRow::HeatPressure),
            Line::FanMean | Line::FanSpeed(_) => Some(StateRow::Fans),
            Line::BatteryPower => Some(StateRow::Battery),
            _ => None,
        }
    }

    /// The performance level the reading is of, whose name the Mac gives it.
    pub(crate) fn level(&self) -> Option<usize> {
        match self.line {
            Line::CpuLevelBusy(_) | Line::CpuLevelFrequency(_) => self.channel,
            _ => None,
        }
    }
}

/// How every graph gives `line`.
pub(crate) fn line_units(line: Line) -> Units {
    match line {
        Line::CpuBusy
        | Line::CpuBusySum
        | Line::CpuLevelBusy(_)
        | Line::LogicalCpuBusy(_)
        | Line::OpenFilesShare
        | Line::GpuActive
        | Line::BatteryHealth
        | Line::RecordingCpu => Units::of(Format::Percent, 1.0),
        Line::BatteryCharge => Units {
            top_min: CHARGE_TOP_MIN,
            ..Units::of(Format::Percent, 1.0)
        },
        Line::CpuLevelFrequency(_) => Units::of(Format::Clock, 1.0),
        Line::LoadAverage(_) => Units::of(Format::Load, 1.0),
        Line::CpuCelsius | Line::GpuCelsius | Line::SocCelsius => Units::of(Format::Degrees, 1.0),
        Line::GpuPower
        | Line::Power
        | Line::PowerRemainder
        | Line::BatteryPower
        | Line::BatteryAdapter => Units::of(Format::Watts, 1.0),
        Line::GpuMemoryInUse
        | Line::GpuMemoryAllocated
        | Line::MemoryApp
        | Line::MemoryWired
        | Line::MemoryCompressed
        | Line::MemoryTotal
        | Line::MemoryUsed
        | Line::MemoryFree
        | Line::MemoryFileBacked
        | Line::MemoryPurgeable => Units::of(Format::Gigabytes, GIBIBYTE),
        Line::RecordingFootprint => Units::of(Format::Megabytes, MEBIBYTE),
        Line::SwapUsed | Line::SwapTotal => Units::of(Format::Swap, GIBIBYTE),
        Line::SwapIn
        | Line::SwapOut
        | Line::DiskRead
        | Line::DiskWritten
        | Line::DiskReadWritten => Units::of(Format::Rate, MEGABYTE),
        Line::NetworkReceived | Line::NetworkSent | Line::NetworkReceivedSent => NETWORK,
        // macOS counts these in pages, which say how much memory they are only as bytes.
        Line::Compressions | Line::Decompressions => Units::of(Format::Rate, MEGABYTE / PAGE_BYTES),
        Line::Pageins
        | Line::NetworkReceivedPackets
        | Line::NetworkSentPackets
        | Line::NetworkReceiveErrors
        | Line::NetworkSendErrors
        | Line::DiskReads
        | Line::DiskWrites
        | Line::DiskReadErrors
        | Line::DiskWriteErrors => Units::of(Format::Events, 1.0),
        Line::FanSpeed(_) | Line::FanMean => Units::of(Format::Fans, 1.0),
        Line::DiskReadLatency | Line::DiskWriteLatency => Units::of(Format::Milliseconds, 1.0),
        Line::LogicalCpus | Line::OpenFiles | Line::BatteryCycles => Units::of(Format::Count, 1.0),
        Line::MemoryPressure => Units::of(Format::MemoryPressure, 1.0),
        Line::ThermalPressure => Units::of(Format::ThermalPressure, 1.0),
        Line::ThermalState => Units::of(Format::ThermalState, 1.0),
        Line::BatteryCharging => Units::of(Format::Charging, 1.0),
        Line::GpuDriver(statistic) => driver_units(statistic),
    }
}

fn driver_units(statistic: GpuStatistic) -> Units {
    match statistic {
        GpuStatistic::DevicePercent
        | GpuStatistic::RendererPercent
        | GpuStatistic::TilerPercent => Units::of(Format::Percent, 1.0),
        GpuStatistic::DriverInUseBytes | GpuStatistic::TiledSceneBytes => {
            Units::of(Format::Gigabytes, GIBIBYTE)
        }
        GpuStatistic::RecoveryCount
        | GpuStatistic::LastRecoveryTime
        | GpuStatistic::AllocatedPBSize
        | GpuStatistic::SplitSceneCount => Units::of(Format::Count, 1.0),
    }
}

/// How a graph gives the process reading of number `index`, whose counters it gives as what they
/// grew by in a second.
pub(crate) fn measure_units(index: usize) -> ProcessUnits {
    ProcessUnits::Of(match measure(index).name {
        "cpu_ns" | "user_ns" | "system_ns" => return ProcessUnits::CoreTime(CoresOf::Mac),
        "fastest_ns" => return ProcessUnits::CoreTime(CoresOf::Level(CpuLevel::Fastest)),
        "slower_ns" => return ProcessUnits::CoreTime(CoresOf::Level(CpuLevel::Slower)),
        "resident_bytes" | "footprint_bytes" => Units::of(Format::Gigabytes, GIBIBYTE),
        "disk_bytes" | "disk_read_bytes" | "disk_written_bytes" => {
            Units::of(Format::Rate, MEGABYTE)
        }
        "network_bytes" | "network_received_bytes" | "network_sent_bytes" => NETWORK,
        // Nanojoules per second.
        "energy_nj" => Units::of(Format::Watts, 1e9),
        "threads" => Units::of(Format::Count, 1.0),
        "idle_wakeups" | "interrupt_wakeups" | "pageins" | "faults" | "context_switches"
        | "mach_syscalls" | "unix_syscalls" => Units::of(Format::Events, 1.0),
        "instructions" | "cycles" => Units::of(Format::Instructions, 1.0),
        name => unreachable!("no graph has a unit for {name}"),
    })
}

#[cfg(test)]
#[path = "live_graph_readings_tests.rs"]
mod tests;
