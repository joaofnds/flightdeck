use std::fmt::{self, Display, Formatter};

use recording_files::lines::{Line, SecondReadings, line_value};
use recording_files::second::Second;

use super::LINE_BYTES_MAX;
use super::progress::{encode_line, parse_number};

/// The readings of the whole Mac the process tells, in the order the line holds them.
pub const LINES: [Line; 16] = [
    Line::CpuBusySum,
    Line::CpuBusy,
    Line::LogicalCpus,
    Line::MemoryUsed,
    Line::MemoryTotal,
    Line::MemoryPressure,
    Line::GpuActive,
    Line::CpuCelsius,
    Line::FanMean,
    Line::Power,
    Line::DiskRead,
    Line::DiskWritten,
    Line::DiskReadWritten,
    Line::NetworkReceived,
    Line::NetworkSent,
    Line::BatteryCharge,
];

/// What one recorded second read of the whole Mac. Whoever shows the newest second need not read
/// it from the files, which costs a hundred times as much.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Readings {
    pub tick: u64,
    pub wall_second: u64,
    /// The value of each of `LINES`, none where the second holds none.
    pub values: [Option<f64>; LINES.len()],
}

const PREFIX: &str = "readings 1 ";
/// Stands in the place of a value the second does not hold.
const MISSING: &str = "-";
/// The longest an `f64` is in the exponent form, as `-2.2250738585072014e-308` is.
const VALUE_BYTES_MAX: usize = 24;
const NUMBER_BYTES_MAX: usize = 20;
const _: () = assert!(
    PREFIX.len() + 2 * NUMBER_BYTES_MAX + LINES.len() * (1 + VALUE_BYTES_MAX) + 1 < LINE_BYTES_MAX
);

impl Readings {
    #[must_use]
    pub fn of(second: &Second) -> Self {
        // None of the lines names a core's clock or level.
        let readings = SecondReadings::new(&second.tick, &second.machine, None, &[]);
        Self {
            tick: second.tick.tick,
            // Floors to the second it fell due in.
            wall_second: second.tick.wall_ns / 1_000_000_000,
            values: LINES.map(|line| line_value(line, &readings)),
        }
    }

    /// The value of `line`, one of `LINES`.
    #[must_use]
    pub fn value(&self, line: Line) -> Option<f64> {
        let Some(index) = LINES.iter().position(|told| *told == line) else {
            unreachable!("the process tells no {line:?}");
        };
        self.values[index]
    }

    /// The readings as a line without its newline.
    pub fn encode<'a>(&self, buffer: &'a mut [u8; LINE_BYTES_MAX]) -> &'a str {
        encode_line(
            buffer,
            format_args!(
                "{PREFIX}{} {}{}",
                self.tick,
                self.wall_second,
                Values(&self.values)
            ),
        )
    }

    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        if line.len() >= LINE_BYTES_MAX {
            return None;
        }
        let mut fields = line.strip_prefix(PREFIX)?.split(' ');
        let tick = parse_number(fields.next()?)?;
        let wall_second = parse_number(fields.next()?)?;
        let mut values = [None; LINES.len()];
        for value in &mut values {
            *value = match fields.next()? {
                MISSING => None,
                field => Some(field.parse().ok().filter(|value: &f64| value.is_finite())?),
            };
        }
        let whole = fields.next().is_none();
        whole.then_some(Self {
            tick,
            wall_second,
            values,
        })
    }
}

/// Values as the line holds them, each after a space.
struct Values<'a>(&'a [Option<f64>]);

impl Display for Values<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        for value in self.0 {
            match value {
                Some(value) => write!(formatter, " {value:e}")?,
                None => write!(formatter, " {MISSING}")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
