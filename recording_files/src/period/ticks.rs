//! The ticks of an hour or a day, in the order of their names, each with its elapsed time
//! (docs/recording-format.md, Ticks). A highest is kept as its place among the ticks of its span,
//! so one table holds the names every App and every line would otherwise repeat.
use super::Period;
use crate::Refusal;
use crate::bounds::{
    COLUMN_BYTES_MAX, COLUMN_VALUES_MAX, DAY_INPUTS_MAX, HOUR_INPUTS_MAX, SECONDS_MAX,
};
use crate::convert::{u32_from_usize, usize_from_u32, usize_from_u64};
use crate::level::Level;
use crate::summary::Name;
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer, zigzag, zigzag_decode};
use std::ops::Range;

#[cfg(test)]
mod tests;

/// One tick of a period.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PeriodTick {
    pub name: Name,
    /// None for a run's first tick and one after a missed tick, which gave no counter a change.
    pub elapsed_ns: Option<u64>,
}

/// The fields a tick takes in the column, each a varint.
const FIELDS: usize = 5;
/// The most bytes a tick takes: an offset, a run and a part of at most 32 bits, and the change of
/// its number and of its elapsed time.
const TICK_BYTES_MAX: usize = 3 * 5 + 2 * VARINT_BYTES_MAX;
const DAY_TICKS_MAX: usize = 120 * 48 * SECONDS_MAX;
const _: () = assert!(HOUR_INPUTS_MAX * DAY_INPUTS_MAX == 120 * 48);
const _: () = assert!(DAY_TICKS_MAX * FIELDS <= COLUMN_VALUES_MAX);
const _: () = assert!(DAY_TICKS_MAX * TICK_BYTES_MAX <= COLUMN_BYTES_MAX);

/// The most ticks a file of `period` holds: every second of every input.
pub(super) fn ticks_max(period: Period) -> usize {
    let hour = usize_from_u64(HOUR_INPUTS_MAX).strict_mul(SECONDS_MAX);
    match period {
        Period::Hour => hour,
        Period::Day => hour.strict_mul(usize_from_u64(DAY_INPUTS_MAX)),
    }
}

/// The ticks of a period and where each of its spans starts among them.
pub(super) struct Ticks {
    period: Period,
    held: Vec<PeriodTick>,
    /// The first tick of each span of the period's level of the most spans, and the count of the
    /// ticks after them.
    starts: Vec<u32>,
}

impl Ticks {
    pub(super) fn new(period: Period) -> Self {
        Self {
            period,
            held: Vec::new(),
            starts: Vec::new(),
        }
    }

    /// Ticks with room for the most a period holds.
    pub(super) fn with_room(period: Period) -> Self {
        Self {
            period,
            held: Vec::with_capacity(ticks_max(period)),
            starts: Vec::with_capacity(period.spans(finest(period)).strict_add(1)),
        }
    }

    pub(super) fn clear(&mut self) {
        self.held.clear();
        self.starts.clear();
    }

    pub(super) fn len(&self) -> usize {
        self.held.len()
    }

    /// Lets go of the ticks after the first `count`, such as those of an input left out.
    pub(super) fn truncate(&mut self, count: usize) {
        self.held.truncate(count);
    }

    /// Adds a tick, in any order until `order` puts them in theirs. Refuses one past the bound.
    pub(super) fn push(&mut self, tick: PeriodTick) -> Result<(), Refusal> {
        if self.held.len() >= ticks_max(self.period) {
            return Err(Refusal);
        }
        self.held.push(tick);
        Ok(())
    }

    /// Puts the ticks in the order of their names and finds each span's first.
    pub(super) fn order(&mut self) {
        self.held.sort_unstable();
        self.held.dedup_by_key(|tick| tick.name);
        self.starts_find();
    }

    fn starts_find(&mut self) {
        let level = finest(self.period);
        let (ticks, starts) = (&self.held, &mut self.starts);
        starts.clear();
        let mut next = 0_usize;
        for span in 0..self.period.spans(level) {
            starts.push(u32_from_usize(next));
            let within = ticks[next..]
                .iter()
                .take_while(|tick| span_of(tick.name, level) == span);
            next = next.strict_add(within.count());
        }
        starts.push(u32_from_usize(ticks.len()));
    }

    /// The ticks of span `span` of `level`.
    fn within(&self, level: Level, span: usize) -> Range<usize> {
        let finest = finest(self.period);
        let ratio = usize_from_u64(level.span_seconds().strict_div(finest.span_seconds()));
        let start = |span: usize| usize_from_u32(self.starts[span.strict_mul(ratio)]);
        start(span)..start(span.strict_add(1))
    }

    /// The place of the tick `name` among those of its span `span` of `level`, none where the
    /// period holds no such tick.
    pub(super) fn place(&self, level: Level, span: usize, name: Name) -> Option<usize> {
        let ticks = &self.held[self.within(level, span)];
        ticks.binary_search_by_key(&name, |tick| tick.name).ok()
    }

    /// The tick at `place` among those of span `span` of `level`.
    pub(super) fn at(&self, level: Level, span: usize, place: usize) -> Option<&PeriodTick> {
        self.held[self.within(level, span)].get(place)
    }

    /// The tick `name`, none where the period holds no such tick.
    pub(super) fn find(&self, name: Name) -> Option<&PeriodTick> {
        let level = finest(self.period);
        let span = span_of(name, level);
        if span >= self.period.spans(level) {
            return None;
        }
        self.at(level, span, self.place(level, span, name)?)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &PeriodTick> {
        self.held.iter()
    }

    /// Writes the ticks a field at a time, so like values lie together, and returns how many.
    pub(super) fn write(&self, values: &mut Writer<'_>) -> Result<usize, Refusal> {
        let mut offset = 0_u32;
        for tick in &self.held {
            values.unsigned(u64::from(tick.name.offset.strict_sub(offset)))?;
            offset = tick.name.offset;
        }
        for tick in &self.held {
            values.unsigned(u64::from(tick.name.run))?;
        }
        for tick in &self.held {
            values.unsigned(u64::from(tick.name.part))?;
        }
        for changes in [number, elapsed_code] {
            let mut last = 0_u64;
            for tick in &self.held {
                let value = changes(tick);
                values.unsigned(zigzag(value.wrapping_sub(last).cast_signed()))?;
                last = value;
            }
        }
        Ok(self.held.len())
    }

    /// Reads the `count` ticks of `bytes`, of a period of `runs` runs. Refuses ticks past the
    /// bound, out of the order of their names, or outside the period or its runs.
    pub(super) fn read(&mut self, bytes: &[u8], count: usize, runs: usize) -> Result<(), Refusal> {
        self.clear();
        let read = self.read_fields(bytes, count, runs);
        if read.is_ok() {
            self.starts_find();
        } else {
            self.clear();
        }
        read
    }

    fn read_fields(&mut self, bytes: &[u8], count: usize, runs: usize) -> Result<(), Refusal> {
        if count > ticks_max(self.period) {
            return Err(Refusal);
        }
        let mut cursor = Cursor::new(bytes);
        let ticks = &mut self.held;
        let mut offset = 0_u32;
        for _ in 0..count {
            offset = offset.checked_add(cursor.unsigned_u32()?).ok_or(Refusal)?;
            if u64::from(offset) >= self.period.seconds() {
                return Err(Refusal);
            }
            let name = Name {
                offset,
                run: 0,
                part: 0,
                tick: 0,
            };
            ticks.push(PeriodTick {
                name,
                elapsed_ns: None,
            });
        }
        for tick in ticks.iter_mut() {
            tick.name.run = u32_from_usize(cursor.index(runs)?);
        }
        for tick in ticks.iter_mut() {
            tick.name.part = cursor.unsigned_u32()?;
        }
        let mut last = 0_u64;
        for tick in ticks.iter_mut() {
            last = last.wrapping_add(zigzag_decode(cursor.unsigned()?).cast_unsigned());
            tick.name.tick = last;
        }
        let mut last = 0_u64;
        for tick in ticks.iter_mut() {
            last = last.wrapping_add(zigzag_decode(cursor.unsigned()?).cast_unsigned());
            tick.elapsed_ns = last.checked_sub(1);
        }
        let ordered = ticks.windows(2).all(|pair| pair[0].name < pair[1].name);
        if cursor.is_empty() && ordered {
            Ok(())
        } else {
            Err(Refusal)
        }
    }
}

fn number(tick: &PeriodTick) -> u64 {
    tick.name.tick
}

/// The elapsed time and one, or zero for none. A run's clock never counts to the largest `u64`.
fn elapsed_code(tick: &PeriodTick) -> u64 {
    tick.elapsed_ns
        .map_or(0, |elapsed| elapsed.saturating_add(1))
}

/// The period's level of the most spans, which are the shortest.
fn finest(period: Period) -> Level {
    period.levels()[1]
}

/// The span of `level` the tick `name` falls in.
fn span_of(name: Name, level: Level) -> usize {
    usize_from_u64(u64::from(name.offset).strict_div(level.span_seconds())) // floors
}
