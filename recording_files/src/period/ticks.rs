//! The ticks of an hour or a day, in the order of their names (docs/recording-format.md, Ticks). A
//! highest is kept as its place among the ticks of its span, so one table holds the names every App
//! and every line would otherwise repeat. Each tick of a minute follows the one before by a second
//! and a number, so the table holds each stretch of such ticks once, and a chart of a month reads
//! under fifty thousand stretches, not 2.6 million ticks. How long each tick took is a column of
//! its own, which only the rate of an App's highest needs.
use std::ops::Range;

use super::Period;
use crate::Refusal;
use crate::bounds::{
    COLUMN_BYTES_MAX, COLUMN_VALUES_MAX, DAY_INPUTS_MAX, HOUR_INPUTS_MAX, SECONDS_MAX,
};
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u32, usize_from_u64};
use crate::level::Level;
use crate::summary::Name;
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer, zigzag, zigzag_decode};

#[cfg(test)]
mod tests;

/// One tick of a period.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PeriodTick {
    pub name: Name,
    /// None for a run's first tick and one after a missed tick, which gave no counter a change.
    pub elapsed_ns: Option<u64>,
}

/// The most bytes a stretch takes: an offset, a count, a run and a part of at most 32 bits, and
/// the change of its first tick's number.
const STRETCH_BYTES_MAX: usize = 4 * 5 + VARINT_BYTES_MAX;
/// The most bytes a tick takes in the column of elapsed times: its code and the time, where no code
/// says it.
const ELAPSED_BYTES_MAX: usize = 1 + VARINT_BYTES_MAX;
const DAY_TICKS_MAX: usize = 120 * 48 * SECONDS_MAX;
const _: () = assert!(HOUR_INPUTS_MAX * DAY_INPUTS_MAX == 120 * 48);
const _: () = assert!(DAY_TICKS_MAX <= COLUMN_VALUES_MAX);
const _: () = assert!(DAY_TICKS_MAX * STRETCH_BYTES_MAX <= COLUMN_BYTES_MAX);
const _: () = assert!(DAY_TICKS_MAX * ELAPSED_BYTES_MAX <= COLUMN_BYTES_MAX);

/// The most ticks a file of `period` holds: every second of every input.
pub(super) fn ticks_max(period: Period) -> usize {
    let hour = usize_from_u64(HOUR_INPUTS_MAX).strict_mul(SECONDS_MAX);
    match period {
        Period::Hour => hour,
        Period::Day => hour.strict_mul(usize_from_u64(DAY_INPUTS_MAX)),
    }
}

/// The time between two ticks of a recorder on time.
const TICK_NS: u64 = 1_000_000_000;
/// The step a tick's elapsed time is kept to, a four thousandth of a second, so a rate is off by
/// less than its fourth digit.
const ELAPSED_STEP_NS: u64 = 250_000;
/// The code of a tick that took `TICK_NS`, one more for each step longer.
const ON_TIME: u64 = 128;
/// The code of a tick with no elapsed time, and of one whose time no code says.
const UNTIMED: u8 = 0;
const LISTED: u8 = 255;

/// The code of an elapsed time.
fn elapsed_code(elapsed_ns: u64) -> u8 {
    let half = ELAPSED_STEP_NS.strict_div(2);
    // The time the code before the first says, from which each code is one step longer.
    let first = TICK_NS.strict_sub(ON_TIME.strict_mul(ELAPSED_STEP_NS));
    elapsed_ns
        .checked_sub(first)
        .and_then(|past| past.checked_add(half))
        .map(|past| past.strict_div(ELAPSED_STEP_NS)) // rounds to the nearest
        .and_then(|code| u8::try_from(code).ok())
        .filter(|&code| code != UNTIMED)
        .unwrap_or(LISTED)
}

/// What a file of an hour or a day keeps of an elapsed time.
pub(super) fn elapsed_kept(elapsed_ns: u64) -> u64 {
    match elapsed_code(elapsed_ns) {
        LISTED => elapsed_ns,
        code => elapsed_of(code),
    }
}

fn elapsed_of(code: u8) -> u64 {
    assert!(code != UNTIMED);
    assert!(code != LISTED);
    let shortest = TICK_NS.strict_sub(ON_TIME.strict_mul(ELAPSED_STEP_NS));
    shortest.strict_add(u64::from(code).strict_mul(ELAPSED_STEP_NS))
}

/// Ticks of one run and part that follow one another, each a second and a number after the one
/// before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stretch {
    first: Name,
    count: u32,
    /// How many ticks the stretches before it hold.
    start: u32,
}

impl Stretch {
    /// Its tick `place` after the first.
    fn name(self, place: u32) -> Name {
        assert!(place < self.count);
        Name {
            offset: self.first.offset.strict_add(place),
            tick: self.first.tick.strict_add(u64::from(place)),
            ..self.first
        }
    }

    fn last(self) -> Name {
        self.name(self.count.strict_sub(1))
    }

    /// Whether a tick `name` is the one after its last.
    fn goes_on_with(self, name: Name) -> bool {
        let last = self.last();
        (name.run, name.part) == (last.run, last.part)
            && last.offset.checked_add(1) == Some(name.offset)
            && last.tick.checked_add(1) == Some(name.tick)
    }
}

/// Where the ticks of a span start: the place of the first among them all, and that of its stretch
/// among the stretches.
#[derive(Clone, Copy)]
struct Start {
    tick: usize,
    stretch: usize,
}

/// The ticks of a period, which a build adds in any order and a reader reads.
pub(super) struct Ticks {
    period: Period,
    /// The ticks a build added since `clear`, until `order` puts them in stretches.
    added: Vec<PeriodTick>,
    stretches: Vec<Stretch>,
    /// The start of each span of the period's level of the most spans, and that of what follows
    /// the last.
    starts: Vec<Start>,
    /// The code of each tick's elapsed time, none before they are read.
    elapsed: Vec<u8>,
    /// Each tick whose elapsed time no code says, by its place, and that time.
    listed: Vec<(u32, u64)>,
}

impl Ticks {
    pub(super) fn new(period: Period) -> Self {
        Self {
            period,
            added: Vec::new(),
            stretches: Vec::new(),
            starts: Vec::new(),
            elapsed: Vec::new(),
            listed: Vec::new(),
        }
    }

    /// Ticks with room to read the most a period holds.
    pub(super) fn with_room(period: Period) -> Self {
        let most = ticks_max(period);
        Self {
            stretches: Vec::with_capacity(most),
            starts: Vec::with_capacity(period.spans(finest(period)).strict_add(1)),
            elapsed: Vec::with_capacity(most),
            listed: Vec::with_capacity(most),
            ..Self::new(period)
        }
    }

    /// Ticks with room for a build to add the most a period holds.
    pub(super) fn for_build(period: Period) -> Self {
        Self {
            added: Vec::with_capacity(ticks_max(period)),
            ..Self::with_room(period)
        }
    }

    pub(super) fn clear(&mut self) {
        self.added.clear();
        self.stretches.clear();
        self.starts.clear();
        self.elapsed.clear();
        self.listed.clear();
    }

    /// How many ticks a build has added.
    pub(super) fn len(&self) -> usize {
        self.added.len()
    }

    /// Lets go of the ticks added after the first `count`, such as those of an input left out.
    pub(super) fn truncate(&mut self, count: usize) {
        self.added.truncate(count);
    }

    /// Adds a tick, in any order until `order` puts them in theirs. Refuses one past the bound.
    pub(super) fn push(&mut self, tick: PeriodTick) -> Result<(), Refusal> {
        if self.added.len() >= ticks_max(self.period) {
            return Err(Refusal);
        }
        self.added.push(tick);
        Ok(())
    }

    /// Puts the ticks added in stretches, in the order of their names.
    pub(super) fn order(&mut self) {
        self.added.sort_unstable();
        self.added.dedup_by_key(|tick| tick.name);
        self.stretches.clear();
        self.elapsed.clear();
        self.listed.clear();
        for (place, tick) in self.added.iter().enumerate() {
            let place = u32_from_usize(place);
            match self.stretches.last_mut() {
                Some(last) if last.goes_on_with(tick.name) => {
                    last.count = last.count.strict_add(1);
                }
                _ => self.stretches.push(Stretch {
                    first: tick.name,
                    count: 1,
                    start: place,
                }),
            }
            let code = tick.elapsed_ns.map_or(UNTIMED, elapsed_code);
            if let (LISTED, Some(elapsed_ns)) = (code, tick.elapsed_ns) {
                self.listed.push((place, elapsed_ns));
            }
            self.elapsed.push(code);
        }
        self.added.clear();
        self.starts_find();
    }

    /// How many ticks the stretches hold.
    fn count(&self) -> usize {
        self.stretches
            .last()
            .map_or(0, |last| usize_from_u32(last.start.strict_add(last.count)))
    }

    /// Finds where the ticks of each span start, which a chart asks of every App's every span.
    fn starts_find(&mut self) {
        let level = finest(self.period);
        self.starts.clear();
        for span in 0..=self.period.spans(level) {
            let offset = u64_from_usize(span).strict_mul(level.span_seconds());
            let stretches = &self.stretches;
            let after =
                stretches.partition_point(|stretch| u64::from(stretch.first.offset) < offset);
            let mut start = Start {
                tick: 0,
                stretch: after,
            };
            if let Some(last) = stretches[..after].last() {
                let before = offset.strict_sub(u64::from(last.first.offset));
                let before = before.min(u64::from(last.count));
                start.tick = usize_from_u32(last.start).strict_add(usize_from_u64(before));
                // The span starts within the stretch before, which goes on into it.
                if before < u64::from(last.count) {
                    start.stretch = after.strict_sub(1);
                }
            }
            self.starts.push(start);
        }
    }

    /// Where the ticks of span `span` of `level` start, and those of the next.
    fn within(&self, level: Level, span: usize) -> Range<Start> {
        let finest = finest(self.period);
        let ratio = usize_from_u64(level.span_seconds().strict_div(finest.span_seconds()));
        let start = |span: usize| self.starts[span.strict_mul(ratio)];
        start(span)..start(span.strict_add(1))
    }

    /// The stretch that holds the tick `name`, and the tick's place in it.
    fn stretch_of(&self, name: Name) -> Option<(Stretch, u32)> {
        let after = self
            .stretches
            .partition_point(|stretch| stretch.first <= name);
        let stretch = *self.stretches[..after].last()?;
        let place = u32::try_from(name.tick.checked_sub(stretch.first.tick)?).ok()?;
        let held = place < stretch.count && stretch.name(place) == name;
        held.then_some((stretch, place))
    }

    /// The tick at place `place` of `stretch`, with no elapsed time where those are not read.
    fn tick(&self, stretch: Stretch, place: u32) -> PeriodTick {
        PeriodTick {
            name: stretch.name(place),
            elapsed_ns: self.elapsed_at(usize_from_u32(stretch.start.strict_add(place))),
        }
    }

    fn elapsed_at(&self, index: usize) -> Option<u64> {
        match *self.elapsed.get(index)? {
            UNTIMED => None,
            LISTED => {
                let place = u32_from_usize(index);
                let listed = &self.listed;
                let at = listed.binary_search_by_key(&place, |&(place, _)| place);
                Some(listed[at.ok()?].1)
            }
            code => Some(elapsed_of(code)),
        }
    }

    /// The place of the tick `name` among those of its span `span` of `level`, none where the
    /// span holds no such tick.
    pub(super) fn place(&self, level: Level, span: usize, name: Name) -> Option<usize> {
        let (stretch, place) = self.stretch_of(name)?;
        let index = usize_from_u32(stretch.start.strict_add(place));
        let within = self.within(level, span);
        (within.start.tick..within.end.tick)
            .contains(&index)
            .then(|| index.strict_sub(within.start.tick))
    }

    /// The tick at `place` among those of span `span` of `level`.
    pub(super) fn at(&self, level: Level, span: usize, place: usize) -> Option<PeriodTick> {
        let within = self.within(level, span);
        let index = within.start.tick.checked_add(place)?;
        if index >= within.end.tick {
            return None;
        }
        // The stretches from the span's first on, up to the one that goes on past its end.
        let after = self.stretches.len().min(within.end.stretch.strict_add(1));
        let stretches = &self.stretches[within.start.stretch..after];
        let index = u32_from_usize(index);
        let after = stretches.partition_point(|stretch| stretch.start <= index);
        let stretch = *stretches[..after].last()?;
        Some(self.tick(stretch, index.strict_sub(stretch.start)))
    }

    /// The tick `name`, none where the period holds no such tick.
    pub(super) fn find(&self, name: Name) -> Option<PeriodTick> {
        let (stretch, place) = self.stretch_of(name)?;
        Some(self.tick(stretch, place))
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = PeriodTick> {
        let names = self
            .stretches
            .iter()
            .flat_map(|stretch| (0..stretch.count).map(|place| stretch.name(place)));
        names.enumerate().map(|(index, name)| PeriodTick {
            name,
            elapsed_ns: self.elapsed_at(index),
        })
    }

    /// Writes the stretches a field at a time, so like values lie together, and returns how many.
    /// A stretch most often starts a second after the last ends, in the next part, with the next
    /// number.
    pub(super) fn write(&self, values: &mut Writer<'_>) -> Result<usize, Refusal> {
        let mut last = 0_u32;
        for stretch in &self.stretches {
            values.unsigned(u64::from(stretch.first.offset.strict_sub(last)))?;
            last = stretch.last().offset;
        }
        for stretch in &self.stretches {
            values.unsigned(u64::from(stretch.count))?;
        }
        for stretch in &self.stretches {
            values.unsigned(u64::from(stretch.first.run))?;
        }
        let mut last = 0_u32;
        for stretch in &self.stretches {
            let change = i64::from(stretch.first.part).strict_sub(i64::from(last));
            values.unsigned(zigzag(change))?;
            last = stretch.first.part;
        }
        let mut next = 0_u64;
        for stretch in &self.stretches {
            let change = stretch.first.tick.wrapping_sub(next);
            values.unsigned(zigzag(change.cast_signed()))?;
            next = stretch.last().tick.wrapping_add(1);
        }
        Ok(self.stretches.len())
    }

    /// Reads the `count` stretches of `bytes`, of a period of `runs` runs. Refuses ticks past the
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
        let ticks_max = ticks_max(self.period);
        if count > ticks_max {
            return Err(Refusal);
        }
        let mut cursor = Cursor::new(bytes);
        let stretches = &mut self.stretches;
        for _ in 0..count {
            let gap = cursor.unsigned_u32()?;
            stretches.push(Stretch {
                first: Name {
                    offset: gap,
                    run: 0,
                    part: 0,
                    tick: 0,
                },
                count: 0,
                start: 0,
            });
        }
        // The gaps become offsets once the counts say where each stretch ends.
        let (mut last, mut start) = (0_u32, 0_u32);
        for stretch in stretches.iter_mut() {
            stretch.count = cursor.unsigned_u32()?;
            stretch.start = start;
            let offset = last.checked_add(stretch.first.offset).ok_or(Refusal)?;
            let more = stretch.count.checked_sub(1).ok_or(Refusal)?;
            last = offset.checked_add(more).ok_or(Refusal)?;
            start = start.checked_add(stretch.count).ok_or(Refusal)?;
            if u64::from(last) >= self.period.seconds() || usize_from_u32(start) > ticks_max {
                return Err(Refusal);
            }
            stretch.first.offset = offset;
        }
        for stretch in stretches.iter_mut() {
            stretch.first.run = u32_from_usize(cursor.index(runs)?);
        }
        let mut last = 0_i64;
        for stretch in stretches.iter_mut() {
            let change = zigzag_decode(cursor.unsigned()?);
            last = last.checked_add(change).ok_or(Refusal)?;
            stretch.first.part = u32::try_from(last).map_err(|_| Refusal)?;
        }
        let mut next = 0_u64;
        for stretch in stretches.iter_mut() {
            let change = zigzag_decode(cursor.unsigned()?).cast_unsigned();
            stretch.first.tick = next.wrapping_add(change);
            let more = u64::from(stretch.count).strict_sub(1);
            let last = stretch.first.tick.checked_add(more).ok_or(Refusal)?;
            next = last.wrapping_add(1);
        }
        let ordered = stretches
            .windows(2)
            .all(|pair| pair[0].last() < pair[1].first);
        if cursor.is_empty() && ordered {
            Ok(())
        } else {
            Err(Refusal)
        }
    }

    /// Writes each tick's elapsed time as its code, then the times no code says, and returns how
    /// many ticks there are.
    pub(super) fn elapsed_write(&self, values: &mut Writer<'_>) -> Result<usize, Refusal> {
        assert_eq!(self.elapsed.len(), self.count());
        values.bytes(&self.elapsed)?;
        for &(_, elapsed_ns) in &self.listed {
            values.unsigned(elapsed_ns)?;
        }
        Ok(self.elapsed.len())
    }

    /// Whether the elapsed times are read.
    pub(super) fn timed(&self) -> bool {
        self.elapsed.len() == self.count()
    }

    /// Reads the elapsed times of the `count` ticks from `bytes`. Refuses those of another number
    /// of ticks than the stretches hold.
    pub(super) fn elapsed_read(&mut self, bytes: &[u8], count: usize) -> Result<(), Refusal> {
        self.elapsed.clear();
        self.listed.clear();
        let read = self.elapsed_read_codes(bytes, count);
        if read.is_err() {
            self.elapsed.clear();
            self.listed.clear();
        }
        read
    }

    fn elapsed_read_codes(&mut self, bytes: &[u8], count: usize) -> Result<(), Refusal> {
        if count != self.count() {
            return Err(Refusal);
        }
        let mut cursor = Cursor::new(bytes);
        self.elapsed.extend_from_slice(cursor.take(count)?);
        for (place, &code) in (0_u32..).zip(&self.elapsed) {
            if code == LISTED {
                self.listed.push((place, cursor.unsigned()?));
            }
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(Refusal)
        }
    }
}

/// The period's level of the most spans, which are the shortest.
fn finest(period: Period) -> Level {
    period.levels()[1]
}
