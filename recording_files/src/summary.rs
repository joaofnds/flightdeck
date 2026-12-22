//! The summaries a seal writes once (docs/recording-format.md, Summaries): for each whole-Mac
//! series, its first and its highest reading and the name of the highest; for each App and
//! process group, its sums and its highest. They keep integers in each counter's own unit, so two
//! files' summaries merge to the same value in any order, and a reader makes the f64 it draws.
use std::cmp::Ordering;

use crate::Refusal;
use crate::convert::usize_from_u32;
use crate::lines::{LINE_INSTANCES_MAX, Line};
use crate::machine::{Kind, MachineReading, instances_max, machine_reading};
use crate::second::{
    COALITION_CPU_NS, COALITION_DISK_READ_BYTES, COALITION_DISK_WRITTEN_BYTES, COALITION_ENERGY_NJ,
    COALITION_IDLE_WAKEUPS, COALITION_INTERRUPT_WAKEUPS, CONTEXT_SWITCHES, CYCLES, DISK_READ_BYTES,
    DISK_WRITTEN_BYTES, ENERGY_NJ, FAULTS, FOOTPRINT_BYTES, IDLE_WAKEUPS, INSTRUCTIONS,
    INTERRUPT_WAKEUPS, MACH_SYSCALLS, PAGEINS, PROCESS_GAUGE_FIRST, PROCESS_READINGS,
    RESIDENT_BYTES, SUPER_INSTRUCTIONS, SYSTEM_NS, THREADS, UNIX_SYSCALLS, USER_NS,
};
use crate::varint::{Cursor, Writer};

#[cfg(test)]
mod tests;

/// A reading as a summary compares it: a counter's change over its second's elapsed time, or a
/// gauge's or a float's value, whose elapsed time is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub value: i64,
    pub elapsed: u64,
}

impl Reading {
    /// A line's value as a summary keeps it: the float's bits, over one second.
    #[must_use]
    pub fn line(value: f64) -> Self {
        Self {
            value: value.to_bits().cast_signed(),
            elapsed: 1,
        }
    }

    /// The value of the line reading [`Reading::line`] made.
    #[must_use]
    pub fn line_value(self) -> f64 {
        float(self.value)
    }

    /// Orders two readings of a series of `kind`: rates by multiplying across in 128 bits, so
    /// no rounding decides it, and floats by their value.
    #[must_use]
    pub fn compare(kind: Kind, left: Self, right: Self) -> Ordering {
        match kind {
            Kind::Counter => {
                // An i64 times a u64 always fits an i128.
                let left_side = i128::from(left.value).strict_mul(i128::from(right.elapsed));
                let right_side = i128::from(right.value).strict_mul(i128::from(left.elapsed));
                left_side.cmp(&right_side)
            }
            Kind::Gauge => left.value.cmp(&right.value),
            Kind::Float => {
                let (left, right) = (float(left.value), float(right.value));
                left.total_cmp(&right)
            }
        }
    }
}

fn float(bits: i64) -> f64 {
    f64::from_bits(bits.cast_unsigned())
}

/// What a whole-Mac summary column summarizes: a reading's series as read, or a line a chart
/// draws of the readings (`crate::lines`), each by its code. Only a code this build knows makes
/// one, so a column of a code it does not know is left out where its id is read, and nothing
/// after checks the code again. The readings order before the lines, as their columns lie in a
/// file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Summarized {
    line: bool,
    code: u16,
}

impl Summarized {
    /// The reading of code `code` as read, none where this build knows no such reading.
    #[must_use]
    pub fn reading(code: u16) -> Option<Self> {
        machine_reading(code).map(|_| Self { line: false, code })
    }

    /// The line of code `code`, none where this build knows no such line.
    #[must_use]
    pub fn line(code: u16) -> Option<Self> {
        Line::of(code, 0).map(|_| Self { line: true, code })
    }

    /// Whether it is a line rather than a reading.
    #[must_use]
    pub fn is_line(self) -> bool {
        self.line
    }

    /// The code of its reading or its line.
    #[must_use]
    pub fn code(self) -> u16 {
        self.code
    }

    /// The kind its summaries compare by and the most instances a file holds of it. A line's
    /// values are the floats its function computes.
    #[must_use]
    pub fn shape(self) -> (Kind, usize) {
        if self.line {
            (Kind::Float, usize_from_u32(LINE_INSTANCES_MAX))
        } else {
            let reading = self.catalog_reading();
            (reading.kind, instances_max(reading))
        }
    }

    /// Whether it has instance `instance`.
    #[must_use]
    pub fn has(self, instance: u32) -> bool {
        if self.line {
            Line::of(self.code, instance).is_some()
        } else {
            instance < self.catalog_reading().instances
        }
    }

    fn catalog_reading(self) -> &'static MachineReading {
        let Some(reading) = machine_reading(self.code) else {
            unreachable!("only a reading of the catalog makes a Summarized reading");
        };
        reading
    }
}

/// Whether a reading of `kind` is one a summary may keep: any integer, and a float that is
/// neither a NaN nor infinite (docs/recording-format.md, Every read checks its bytes and
/// bounds).
#[must_use]
pub fn reading_finite(kind: Kind, reading: Reading) -> bool {
    kind != Kind::Float || float(reading.value).is_finite()
}

/// Checks that each reading `summary` keeps is one a summary may keep.
pub fn series_summary_check(kind: Kind, summary: &SeriesSummary) -> Result<(), Refusal> {
    for named in [summary.first, summary.high].into_iter().flatten() {
        if !reading_finite(kind, named.reading) {
            return Err(Refusal);
        }
    }
    Ok(())
}

/// What names a reading: its wall second's offset in the file's minute or hour, its run's index
/// in the file's run table, its part and its tick number. Ties anywhere in the format break in
/// that order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Name {
    pub offset: u32,
    pub run: u32,
    pub part: u32,
    pub tick: u64,
}

/// A reading and its name: within a file, the file's `Name`, and across files, a name that
/// orders as that one does, which a reader gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Named<N = Name> {
    pub reading: Reading,
    pub name: N,
}

/// The summary of one whole-Mac series over one span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeriesSummary<N = Name> {
    pub first: Option<Named<N>>,
    pub high: Option<Named<N>>,
}

impl<N> Default for SeriesSummary<N> {
    fn default() -> Self {
        Self {
            first: None,
            high: None,
        }
    }
}

impl<N: Copy + Ord> SeriesSummary<N> {
    /// Takes in one reading. A counter's reading of a second with no elapsed time has no rate,
    /// and a float that is not a number or is infinite is no reading every reader takes, so
    /// neither is first or highest.
    pub fn add(&mut self, kind: Kind, reading: Named<N>) {
        if kind == Kind::Counter && reading.reading.elapsed == 0 {
            return;
        }
        if !reading_finite(kind, reading.reading) {
            return;
        }
        self.merge(
            kind,
            &Self {
                first: Some(reading),
                high: Some(reading),
            },
        );
    }

    /// Takes in another file's summary of the same series and span.
    pub fn merge(&mut self, kind: Kind, other: &Self) {
        if let Some(first) = other.first {
            if self.first.is_none_or(|mine| first.name < mine.name) {
                self.first = Some(first);
            }
        }
        if let Some(high) = other.high {
            let replaces = self.high.is_none_or(|mine| {
                match Reading::compare(kind, high.reading, mine.reading) {
                    Ordering::Greater => true,
                    Ordering::Equal => high.name < mine.name,
                    Ordering::Less => false,
                }
            });
            if replaces {
                self.high = Some(high);
            }
        }
    }
}

/// The values a span's summary of one series takes in a column: a flag, then, where it holds a
/// reading, the first and the highest, each a value, an elapsed time and a name.
pub const SERIES_SUMMARY_VALUES_MAX: usize = 1 + 2 * NAMED_VALUES;

pub fn series_summary_encode(
    summary: &SeriesSummary,
    writer: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    if let (Some(first), Some(high)) = (summary.first, summary.high) {
        writer.unsigned(1)?;
        named_encode(first, writer)?;
        named_encode(high, writer)?;
        Ok(SERIES_SUMMARY_VALUES_MAX)
    } else {
        writer.unsigned(0)?;
        Ok(1)
    }
}

pub fn series_summary_decode(cursor: &mut Cursor<'_>) -> Result<(SeriesSummary, usize), Refusal> {
    match cursor.unsigned()? {
        0 => Ok((SeriesSummary::default(), 1)),
        1 => {
            let first = named_decode(cursor)?;
            let high = named_decode(cursor)?;
            Ok((
                SeriesSummary {
                    first: Some(first),
                    high: Some(high),
                },
                SERIES_SUMMARY_VALUES_MAX,
            ))
        }
        _ => Err(Refusal),
    }
}

pub(crate) fn named_encode(named: Named, writer: &mut Writer<'_>) -> Result<(), Refusal> {
    writer.signed(named.reading.value)?;
    writer.unsigned(named.reading.elapsed)?;
    writer.unsigned(u64::from(named.name.offset))?;
    writer.unsigned(u64::from(named.name.run))?;
    writer.unsigned(u64::from(named.name.part))?;
    writer.unsigned(named.name.tick)
}

pub(crate) fn named_decode(cursor: &mut Cursor<'_>) -> Result<Named, Refusal> {
    Ok(Named {
        reading: Reading {
            value: cursor.signed()?,
            elapsed: cursor.unsigned()?,
        },
        name: Name {
            offset: cursor.unsigned_u32()?,
            run: cursor.unsigned_u32()?,
            part: cursor.unsigned_u32()?,
            tick: cursor.unsigned()?,
        },
    })
}

/// A measure of an App or a process group: what it sums of each process's readings and of each
/// coalition's, and whether it is drawn as a rate or as a value. macOS keeps totals of only some
/// of what a process reads, so a coalition is no member of its App under a measure it has no
/// reading of.
#[derive(Clone, Copy, Debug)]
pub struct Measure {
    pub name: &'static str,
    pub kind: Kind,
    pub readings: &'static [usize],
    pub coalition_readings: &'static [usize],
}

/// The measures the files keep sums of, the Overview's four first (CPU, memory, disk, power), so a
/// page that draws them reads their columns in one read.
pub const MEASURES: [Measure; 10] = [
    Measure {
        name: "cpu_ns",
        kind: Kind::Counter,
        readings: &[USER_NS, SYSTEM_NS],
        coalition_readings: &[COALITION_CPU_NS],
    },
    Measure {
        name: "resident_bytes",
        kind: Kind::Gauge,
        readings: &[RESIDENT_BYTES],
        coalition_readings: &[],
    },
    Measure {
        name: "disk_bytes",
        kind: Kind::Counter,
        readings: &[DISK_READ_BYTES, DISK_WRITTEN_BYTES],
        coalition_readings: &[COALITION_DISK_READ_BYTES, COALITION_DISK_WRITTEN_BYTES],
    },
    Measure {
        name: "energy_nj",
        kind: Kind::Counter,
        readings: &[ENERGY_NJ],
        coalition_readings: &[COALITION_ENERGY_NJ],
    },
    Measure {
        name: "disk_read_bytes",
        kind: Kind::Counter,
        readings: &[DISK_READ_BYTES],
        coalition_readings: &[COALITION_DISK_READ_BYTES],
    },
    Measure {
        name: "disk_written_bytes",
        kind: Kind::Counter,
        readings: &[DISK_WRITTEN_BYTES],
        coalition_readings: &[COALITION_DISK_WRITTEN_BYTES],
    },
    Measure {
        name: "idle_wakeups",
        kind: Kind::Counter,
        readings: &[IDLE_WAKEUPS],
        coalition_readings: &[COALITION_IDLE_WAKEUPS],
    },
    Measure {
        name: "pageins",
        kind: Kind::Counter,
        readings: &[PAGEINS],
        coalition_readings: &[],
    },
    Measure {
        name: "footprint_bytes",
        kind: Kind::Gauge,
        readings: &[FOOTPRINT_BYTES],
        coalition_readings: &[],
    },
    Measure {
        name: "threads",
        kind: Kind::Gauge,
        readings: &[THREADS],
        coalition_readings: &[],
    },
];

/// The readings the files keep no sums of, so a read adds them up from the rows of each second.
/// They number on from `MEASURES`.
pub const ROW_MEASURES: [Measure; 10] = [
    row_measure("user_ns", &[USER_NS], &[]),
    row_measure("system_ns", &[SYSTEM_NS], &[]),
    row_measure("instructions", &[INSTRUCTIONS], &[]),
    row_measure("super_instructions", &[SUPER_INSTRUCTIONS], &[]),
    row_measure("cycles", &[CYCLES], &[]),
    row_measure(
        "interrupt_wakeups",
        &[INTERRUPT_WAKEUPS],
        &[COALITION_INTERRUPT_WAKEUPS],
    ),
    row_measure("faults", &[FAULTS], &[]),
    row_measure("context_switches", &[CONTEXT_SWITCHES], &[]),
    row_measure("mach_syscalls", &[MACH_SYSCALLS], &[]),
    row_measure("unix_syscalls", &[UNIX_SYSCALLS], &[]),
];
pub const MEASURES_ALL: usize = MEASURES.len() + ROW_MEASURES.len();

/// Every gauge of a process has its sums kept, so a measure without them is a counter.
const fn row_measure(
    name: &'static str,
    readings: &'static [usize],
    coalition_readings: &'static [usize],
) -> Measure {
    Measure {
        name,
        kind: Kind::Counter,
        readings,
        coalition_readings,
    }
}

/// Measure number `index`, of `MEASURES`, then of `ROW_MEASURES`.
#[must_use]
pub const fn measure(index: usize) -> &'static Measure {
    const SAVED: &[Measure] = &MEASURES;
    const ROWS: &[Measure] = &ROW_MEASURES;
    assert!(index < MEASURES_ALL);
    if index < SAVED.len() {
        &SAVED[index]
    } else {
        &ROWS[index.strict_sub(SAVED.len())]
    }
}

/// The number of the measure named `name`, none where no measure has that name.
#[must_use]
pub fn measure_named(name: &str) -> Option<usize> {
    (0..MEASURES_ALL).find(|&index| measure(index).name == name)
}

// A coalition's totals are all counters, so they give rates only. A measure sums readings of its
// own kind, and each reading of a process is a measure alone.
const _: () = {
    let mut alone = 0_u32;
    let mut index = 0_usize;
    while index < MEASURES_ALL {
        let Measure {
            kind,
            readings,
            coalition_readings,
            ..
        } = measure(index);
        let counter = matches!(kind, Kind::Counter);
        assert!(coalition_readings.is_empty() || counter);
        let mut at = 0_usize;
        while at < readings.len() {
            assert!((readings[at] < PROCESS_GAUGE_FIRST) == counter);
            at = at.strict_add(1);
        }
        if readings.len() == 1 {
            assert!(alone & (1 << readings[0]) == 0);
            alone |= 1 << readings[0];
        }
        index = index.strict_add(1);
    }
    assert!(alone == (1 << PROCESS_READINGS) - 1);
};

/// One second of an App or a process group under one measure: the sum of its members whose
/// value is known, and how many members it had of each kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppSecond {
    pub known_sum: i64,
    pub known: u32,
    pub unknown: u32,
}

/// The summary of an App or a process group under one measure over one span. The mean is `sum`
/// over the span's elapsed time, or its second count for a gauge, less `withheld`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppSummary {
    pub sum: i64,
    /// The process observations contributing to this subtotal, including losses.
    pub evidence: crate::read::Evidence,
    /// A counter's elapsed nanoseconds, or a gauge's seconds, in which every member's value was
    /// withheld.
    pub withheld: u64,
    /// The members whose value was not known, over the span's seconds.
    pub partial: u64,
    pub high: Option<Named>,
}

impl AppSummary {
    /// Takes in one second of the App, whose elapsed time is `elapsed`, none for a run's first
    /// tick and after a missed tick, where a counter has no change. Refuses a second that would
    /// take a sum past its type, which only an open file a hand or a fault made holds.
    pub fn add(
        &mut self,
        kind: Kind,
        second: AppSecond,
        elapsed: Option<u64>,
        name: Name,
    ) -> Result<(), Refusal> {
        let elapsed = match (kind, elapsed) {
            (Kind::Counter, None) => return Ok(()),
            (Kind::Counter, Some(elapsed)) => elapsed,
            (Kind::Gauge | Kind::Float, _) => 1,
        };
        self.partial = self
            .partial
            .checked_add(u64::from(second.unknown))
            .ok_or(Refusal)?;
        if second.known > 0 {
            self.sum = self.sum.checked_add(second.known_sum).ok_or(Refusal)?;
            let reading = Reading {
                value: second.known_sum,
                elapsed,
            };
            let mut high = SeriesSummary {
                first: None,
                high: self.high,
            };
            high.merge(
                kind,
                &SeriesSummary {
                    first: None,
                    high: Some(Named { reading, name }),
                },
            );
            self.high = high.high;
        } else if second.unknown > 0 {
            self.withheld = self.withheld.checked_add(elapsed).ok_or(Refusal)?;
        }
        Ok(())
    }

    /// One member is measured exactly when its value could contribute to a high.
    /// Baselines can add missing members without increasing withheld time.
    pub(crate) fn check_evidence(&self) -> Result<(), Refusal> {
        let counts = &self.evidence;
        let missing = counts
            .missing
            .checked_add(counts.refused)
            .and_then(|total| total.checked_add(counts.dropped))
            .ok_or(Refusal)?;
        if (counts.measured > 0) != self.high.is_some()
            || missing < self.partial
            || (counts.measured == 0 && (missing == 0 || self.sum != 0))
        {
            return Err(Refusal);
        }
        Ok(())
    }

    /// Checks that each of the summary's sums lies within `sum_max`, the bound of the file
    /// that keeps it (bounds.rs, `MINUTE_SUM_MAX`).
    pub fn check(&self, sum_max: u64) -> Result<(), Refusal> {
        let within = self.sum.unsigned_abs() <= sum_max
            && self.withheld <= sum_max
            && self.partial <= sum_max;
        if within { Ok(()) } else { Err(Refusal) }
    }

    /// Takes in another file's summary of the same App or group, measure and span. Sums of
    /// integers merge to the same value in any order.
    pub fn merge(&mut self, kind: Kind, other: &Self) -> Result<(), Refusal> {
        self.sum = self.sum.checked_add(other.sum).ok_or(Refusal)?;
        self.withheld = self.withheld.checked_add(other.withheld).ok_or(Refusal)?;
        self.partial = self.partial.checked_add(other.partial).ok_or(Refusal)?;
        self.evidence.merge(&other.evidence)?;
        let mut high = SeriesSummary {
            first: None,
            high: self.high,
        };
        high.merge(
            kind,
            &SeriesSummary {
                first: None,
                high: other.high,
            },
        );
        self.high = high.high;
        Ok(())
    }
}

/// The most values a span's App summary takes in a column.
/// The values of an App's summary over a span without its highest: its sum, withheld time,
/// partial count and the flag of its highest.
pub const APP_SUMMARY_VALUES_MIN: usize = 4;
/// The values of a highest's reading and name: value, elapsed time, offset, run, part and tick.
pub const NAMED_VALUES: usize = 6;
/// The values of an App's summary over a span with its highest.
pub const APP_SUMMARY_VALUES_MAX: usize = APP_SUMMARY_VALUES_MIN + NAMED_VALUES;

pub fn app_summary_encode(summary: &AppSummary, writer: &mut Writer<'_>) -> Result<usize, Refusal> {
    writer.signed(summary.sum)?;
    writer.unsigned(summary.withheld)?;
    writer.unsigned(summary.partial)?;
    if let Some(high) = summary.high {
        writer.unsigned(1)?;
        named_encode(high, writer)?;
        Ok(APP_SUMMARY_VALUES_MAX)
    } else {
        writer.unsigned(0)?;
        Ok(APP_SUMMARY_VALUES_MIN)
    }
}

pub fn app_summary_decode(cursor: &mut Cursor<'_>) -> Result<(AppSummary, usize), Refusal> {
    let sum = cursor.signed()?;
    let withheld = cursor.unsigned()?;
    let partial = cursor.unsigned()?;
    let (high, count) = match cursor.unsigned()? {
        0 => (None, APP_SUMMARY_VALUES_MIN),
        1 => (Some(named_decode(cursor)?), APP_SUMMARY_VALUES_MAX),
        _ => return Err(Refusal),
    };
    Ok((
        AppSummary {
            evidence: crate::read::Evidence::default(),
            sum,
            withheld,
            partial,
            high,
        },
        count,
    ))
}
