//! The summaries a seal writes once (docs/recording-format.md, Summaries): for each whole-Mac
//! line, how many readings it has, what they add up to and the highest with its name; for each App
//! and process group, its sums and its highest. An App's keep integers in each counter's own unit,
//! so two files' summaries merge to the same value in any order, and a reader makes the f64 it
//! draws.
use std::cmp::Ordering;

use crate::Refusal;
use crate::convert::f64_from_u64;
use crate::machine::Kind;
use crate::second::{
    Absence, COALITION_CPU_NS, COALITION_DISK_READ_BYTES, COALITION_DISK_WRITTEN_BYTES,
    COALITION_ENERGY_NJ, COALITION_FASTEST_NS, COALITION_FOOTPRINT_BYTES, COALITION_IDLE_WAKEUPS,
    COALITION_INTERRUPT_WAKEUPS, COALITION_NETWORK_RECEIVED_BYTES, COALITION_NETWORK_SENT_BYTES,
    CONTEXT_SWITCHES, CYCLES, DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, FASTEST_NS, FAULTS,
    FOOTPRINT_BYTES, IDLE_WAKEUPS, INSTRUCTIONS, INTERRUPT_WAKEUPS, MACH_SYSCALLS,
    NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES, PAGEINS, PROCESS_READINGS, RESIDENT_BYTES,
    SYSTEM_NS, THREADS, UNIX_SYSCALLS, USER_NS, coalition_gauge, process_gauge,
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

/// A reading and its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Named {
    pub reading: Reading,
    pub name: Name,
}

/// The highest reading of a line and its name: within a file, the file's `Name`, and across files,
/// a name that orders as that one does, which a reader gives it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct High<N = Name> {
    pub value: f64,
    pub name: N,
}

/// The summary of one whole-Mac line over one span: how many of its seconds read the line, what
/// those readings add up to, and the highest. The sum's last bits depend on the order files merge
/// in, so a build merges its inputs in one order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineSummary<N = Name> {
    pub count: u64,
    pub sum: f64,
    pub high: Option<High<N>>,
}

impl<N> Default for LineSummary<N> {
    fn default() -> Self {
        Self {
            count: 0,
            sum: 0.0,
            high: None,
        }
    }
}

impl<N: Copy + Ord> LineSummary<N> {
    /// Takes in one reading. One that is not a number or is infinite is no reading a mean can
    /// take.
    pub fn add(&mut self, value: f64, name: N) {
        if !value.is_finite() {
            return;
        }
        self.merge(&Self {
            count: 1,
            sum: value,
            high: Some(High { value, name }),
        });
    }

    /// Takes in another file's summary of the same line and span.
    pub fn merge(&mut self, other: &Self) {
        self.count = self.count.strict_add(other.count);
        // Only a file a hand or a fault made adds up past the largest float, and a sum held
        // there is still one every reader takes.
        self.sum = (self.sum + other.sum).clamp(f64::MIN, f64::MAX);
        let Some(high) = other.high else {
            return;
        };
        let replaces = self
            .high
            .is_none_or(|mine| match high.value.total_cmp(&mine.value) {
                Ordering::Greater => true,
                Ordering::Equal => high.name < mine.name,
                Ordering::Less => false,
            });
        if replaces {
            self.high = Some(high);
        }
    }
}

impl<N> LineSummary<N> {
    /// The mean of the span's readings, none where no second read the line.
    #[must_use]
    pub fn mean(&self) -> Option<f64> {
        (self.count > 0).then(|| self.sum / f64_from_u64(self.count))
    }

    /// The summary with its highest named as `name_of` names it.
    pub fn named<M>(self, name_of: impl FnOnce(N) -> M) -> LineSummary<M> {
        LineSummary {
            count: self.count,
            sum: self.sum,
            high: self.high.map(|High { value, name }| High {
                value,
                name: name_of(name),
            }),
        }
    }
}

fn named_encode(named: Named, writer: &mut Writer<'_>) -> Result<(), Refusal> {
    writer.signed(named.reading.value)?;
    writer.unsigned(named.reading.elapsed)?;
    name_encode(named.name, writer)
}

fn named_decode(cursor: &mut Cursor<'_>) -> Result<Named, Refusal> {
    Ok(Named {
        reading: Reading {
            value: cursor.signed()?,
            elapsed: cursor.unsigned()?,
        },
        name: name_decode(cursor)?,
    })
}

fn name_encode(name: Name, writer: &mut Writer<'_>) -> Result<(), Refusal> {
    writer.unsigned(u64::from(name.offset))?;
    writer.unsigned(u64::from(name.run))?;
    writer.unsigned(u64::from(name.part))?;
    writer.unsigned(name.tick)
}

fn name_decode(cursor: &mut Cursor<'_>) -> Result<Name, Refusal> {
    Ok(Name {
        offset: cursor.unsigned_u32()?,
        run: cursor.unsigned_u32()?,
        part: cursor.unsigned_u32()?,
        tick: cursor.unsigned()?,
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
    /// The last of each of the two lists is a part of the others together, and the measure is what
    /// they come to without it.
    pub without_last: bool,
}

impl Measure {
    /// Whether a process that withholds readings for `absences` had ended by the tick under this
    /// gauge, so that it is known to have held nothing then.
    pub(crate) fn has_ended(&self, absences: &[Option<Absence>; PROCESS_READINGS]) -> bool {
        self.kind == Kind::Gauge
            && self
                .readings
                .iter()
                .all(|&reading| absences[reading] == Some(Absence::Gone))
    }
}

/// The measures the files keep sums of, the Overview's four first (CPU, memory, disk, power), so a
/// page that draws them reads their columns in one read. Those Flightdeck came to keep later follow
/// the others, since a file tells them apart by their numbers: the two that part the first by the
/// kind of core it was spent on, then the network's.
pub const MEASURES: [Measure; 15] = [
    Measure {
        name: "cpu_ns",
        kind: Kind::Counter,
        readings: &[USER_NS, SYSTEM_NS],
        coalition_readings: &[COALITION_CPU_NS],
        without_last: false,
    },
    Measure {
        name: "resident_bytes",
        kind: Kind::Gauge,
        readings: &[RESIDENT_BYTES],
        coalition_readings: &[],
        without_last: false,
    },
    Measure {
        name: "disk_bytes",
        kind: Kind::Counter,
        readings: &[DISK_READ_BYTES, DISK_WRITTEN_BYTES],
        coalition_readings: &[COALITION_DISK_READ_BYTES, COALITION_DISK_WRITTEN_BYTES],
        without_last: false,
    },
    Measure {
        name: "energy_nj",
        kind: Kind::Counter,
        readings: &[ENERGY_NJ],
        coalition_readings: &[COALITION_ENERGY_NJ],
        without_last: false,
    },
    Measure {
        name: "disk_read_bytes",
        kind: Kind::Counter,
        readings: &[DISK_READ_BYTES],
        coalition_readings: &[COALITION_DISK_READ_BYTES],
        without_last: false,
    },
    Measure {
        name: "disk_written_bytes",
        kind: Kind::Counter,
        readings: &[DISK_WRITTEN_BYTES],
        coalition_readings: &[COALITION_DISK_WRITTEN_BYTES],
        without_last: false,
    },
    Measure {
        name: "idle_wakeups",
        kind: Kind::Counter,
        readings: &[IDLE_WAKEUPS],
        coalition_readings: &[COALITION_IDLE_WAKEUPS],
        without_last: false,
    },
    Measure {
        name: "pageins",
        kind: Kind::Counter,
        readings: &[PAGEINS],
        coalition_readings: &[],
        without_last: false,
    },
    Measure {
        name: "footprint_bytes",
        kind: Kind::Gauge,
        readings: &[FOOTPRINT_BYTES],
        coalition_readings: &[COALITION_FOOTPRINT_BYTES],
        without_last: false,
    },
    Measure {
        name: "threads",
        kind: Kind::Gauge,
        readings: &[THREADS],
        coalition_readings: &[],
        without_last: false,
    },
    Measure {
        name: "fastest_ns",
        kind: Kind::Counter,
        readings: &[FASTEST_NS],
        coalition_readings: &[COALITION_FASTEST_NS],
        without_last: false,
    },
    Measure {
        name: "slower_ns",
        kind: Kind::Counter,
        readings: &[USER_NS, SYSTEM_NS, FASTEST_NS],
        coalition_readings: &[COALITION_CPU_NS, COALITION_FASTEST_NS],
        without_last: true,
    },
    Measure {
        name: "network_bytes",
        kind: Kind::Counter,
        readings: &[NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES],
        coalition_readings: &[
            COALITION_NETWORK_RECEIVED_BYTES,
            COALITION_NETWORK_SENT_BYTES,
        ],
        without_last: false,
    },
    Measure {
        name: "network_received_bytes",
        kind: Kind::Counter,
        readings: &[NETWORK_RECEIVED_BYTES],
        coalition_readings: &[COALITION_NETWORK_RECEIVED_BYTES],
        without_last: false,
    },
    Measure {
        name: "network_sent_bytes",
        kind: Kind::Counter,
        readings: &[NETWORK_SENT_BYTES],
        coalition_readings: &[COALITION_NETWORK_SENT_BYTES],
        without_last: false,
    },
];
/// The first of `MEASURES` that Flightdeck 0.8.19 and before kept no sums of. It and each after it
/// is in a file that has a column for it. Another file tells who ran and nothing of what those
/// read.
pub const MEASURES_LATER: usize = 10;
/// The measure whose members stand for those of a later one a file lacks: whoever ran has CPU time.
pub const LATER_MEMBERS: usize = 0;
const _: () = assert!(MEASURES_LATER < MEASURES.len());

/// The readings the files keep no sums of, so a read adds them up from the rows of each second.
/// They number on from `MEASURES`.
pub const ROW_MEASURES: [Measure; 9] = [
    row_measure("user_ns", &[USER_NS], &[]),
    row_measure("system_ns", &[SYSTEM_NS], &[]),
    row_measure("instructions", &[INSTRUCTIONS], &[]),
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
        without_last: false,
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

// A measure sums readings of its own kind, and each reading of a process is a measure alone.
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
        let mut at = 0_usize;
        while at < coalition_readings.len() {
            assert!(coalition_gauge(coalition_readings[at]) != counter);
            at = at.strict_add(1);
        }
        at = 0;
        while at < readings.len() {
            assert!(process_gauge(readings[at]) != counter);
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

impl AppSecond {
    /// Takes in a member that read `read`.
    #[inline]
    pub(crate) fn read_add(&mut self, read: i64) -> Result<(), Refusal> {
        self.known = self.known.strict_add(1);
        self.known_sum = self.known_sum.checked_add(read).ok_or(Refusal)?;
        Ok(())
    }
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
            self.high = highest(kind, self.high, Some(Named { reading, name }));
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
        self.high = highest(kind, self.high, other.high);
        Ok(())
    }
}

impl AppSummary {
    /// The same span under a counter the file is too old to hold: its members are those of this one
    /// and nobody read any of them, over all of its `elapsed` nanoseconds.
    pub(crate) fn unread(&self, elapsed: u64) -> Self {
        let evidence = crate::read::Evidence {
            measured: 0,
            missing: self.evidence.missing.saturating_add(self.evidence.measured),
            ..self.evidence
        };
        Self {
            sum: 0,
            evidence,
            withheld: elapsed,
            partial: self.partial.saturating_add(self.evidence.measured),
            high: None,
        }
    }

    /// The summary with its highest named as `name_of` names it, without one where it names none.
    pub(crate) fn high_named(self, name_of: impl FnOnce(Name) -> Option<Name>) -> Self {
        let high = self.high.and_then(|high| {
            let name = name_of(high.name)?;
            Some(Named { name, ..high })
        });
        Self { high, ..self }
    }

    /// Takes in what other processes read in the same seconds, as another App's of one program.
    /// Theirs overlaps, so the time each was withheld can't be added up. Where either has a value,
    /// that counts as none, and where neither has one, as the longer.
    pub(crate) fn merge_beside(&mut self, kind: Kind, other: &Self) -> Result<(), Refusal> {
        let withheld = if self.high.is_some() || other.high.is_some() {
            0
        } else {
            self.withheld.max(other.withheld)
        };
        self.merge(
            kind,
            &Self {
                withheld: 0,
                ..*other
            },
        )?;
        self.withheld = withheld;
        Ok(())
    }
}

/// The higher of `mine` and `other`, readings of one measure of `kind`, the earliest named of
/// equals.
fn highest(kind: Kind, mine: Option<Named>, other: Option<Named>) -> Option<Named> {
    let (Some(kept), Some(high)) = (mine, other) else {
        return mine.or(other);
    };
    match Reading::compare(kind, high.reading, kept.reading) {
        Ordering::Greater => other,
        Ordering::Equal if high.name < kept.name => other,
        Ordering::Equal | Ordering::Less => mine,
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
