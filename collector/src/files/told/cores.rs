use std::fmt::{self, Display, Formatter};

use recording_files::lines::{Line, SecondReadings, line_value};
use recording_files::second::Second;

use super::LINE_BYTES_MAX;
use super::progress::{encode_line, parse_number};

/// The most cores the process tells of, twice as many as the largest Mac has.
pub const CORES_MAX: usize = 64;

/// How busy each core was in one recorded second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cores {
    pub tick: u64,
    /// How many cores the second counts.
    count: usize,
    /// By the numbers macOS gives them, in whole percent, none where the second holds none.
    busy_percents: [Option<u8>; CORES_MAX],
}

const PREFIX: &str = "cores 1 ";
/// Stands in the place of a core the second does not hold.
const MISSING: &str = "-";
const NUMBER_BYTES_MAX: usize = 20;
/// A space and at most `100`.
const CORE_BYTES_MAX: usize = 4;
const _: () =
    assert!(PREFIX.len() + NUMBER_BYTES_MAX + CORES_MAX * CORE_BYTES_MAX + 1 < LINE_BYTES_MAX);

impl Cores {
    #[must_use]
    pub fn of(second: &Second) -> Self {
        // A core's busy share needs no clock and no level of it.
        let readings = SecondReadings::new(&second.tick, &second.machine, None, &[]);
        let busy = |cpu: usize| {
            let cpu = u32::try_from(cpu).ok()?;
            line_value(Line::LogicalCpuBusy(cpu), &readings).and_then(whole_percent)
        };
        let mut cores = Self {
            tick: second.tick.tick,
            count: line_value(Line::LogicalCpus, &readings).map_or(0, count),
            busy_percents: [None; CORES_MAX],
        };
        for cpu in 0..cores.count {
            cores.busy_percents[cpu] = busy(cpu);
        }
        cores
    }

    #[must_use]
    pub fn busy_percents(&self) -> &[Option<u8>] {
        &self.busy_percents[..self.count]
    }

    /// The cores as a line without its newline.
    pub fn encode<'a>(&self, buffer: &'a mut [u8; LINE_BYTES_MAX]) -> &'a str {
        let busy = Percents(self.busy_percents());
        encode_line(buffer, format_args!("{PREFIX}{}{busy}", self.tick))
    }

    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        if line.len() >= LINE_BYTES_MAX {
            return None;
        }
        let mut fields = line.strip_prefix(PREFIX)?.split(' ');
        let mut cores = Self {
            tick: parse_number(fields.next()?)?,
            count: 0,
            busy_percents: [None; CORES_MAX],
        };
        for field in fields {
            let core = cores.busy_percents.get_mut(cores.count)?;
            *core = match field {
                MISSING => None,
                field => Some(field.parse().ok().filter(|percent| *percent <= 100)?),
            };
            cores.count += 1;
        }
        Some(cores)
    }
}

/// `value`, a count of cores, of which at most `CORES_MAX` are told.
fn count(value: f64) -> usize {
    let counts = 0_u32..;
    let cores = counts.take(CORES_MAX);
    cores.take_while(|core| f64::from(*core) < value).count()
}

/// `percent` to the nearest whole one, none for one that is no share.
fn whole_percent(percent: f64) -> Option<u8> {
    let whole = (0..=100_u8).find(|whole| percent < f64::from(*whole) + 0.5);
    whole.filter(|_| percent >= 0.0)
}

/// Busy shares as the line holds them, each after a space.
struct Percents<'a>(&'a [Option<u8>]);

impl Display for Percents<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        for percent in self.0 {
            match percent {
                Some(percent) => write!(formatter, " {percent}")?,
                None => write!(formatter, " {MISSING}")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
