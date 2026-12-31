//! The summaries of a read's lines over its spans, all in one block. A list for each span would
//! take a block of a few kilobytes for each minute of a day, and the system keeps the pages of
//! blocks that small once they are freed.
//!
//! A chart of a day keeps a summary of each of its lines for every minute, and so does what the
//! reader keeps of each file, so a summary stands here in half its size.
use std::collections::BTreeMap;

use super::super::name_sources::{NameSources, PackedName};
use super::super::open_cache::{POINT_BYTES_MAX, charge};
use super::super::{Evidence, High};
use super::{Count, LineSpan, LineSummary};
use crate::ReadError;

#[derive(Clone)]
pub(super) struct SpanLines {
    /// How many lines each span has.
    lines: usize,
    /// Where each span stands among the spans, by its first wall second.
    places: BTreeMap<u64, usize>,
    /// The lines of each span, one span after another in the order the files gave them.
    summaries: Vec<PackedLine>,
    /// What the names in `summaries` count from.
    names: NameSources,
    /// The summaries too large for their places in `summaries`, by those places.
    wide: BTreeMap<usize, LineSpan>,
}

/// A summary whose counts are of 32 bits.
#[derive(Clone, Copy)]
struct PackedLine {
    sum: f64,
    high: f64,
    /// The reading that read `high`, none where no second read the line.
    high_name: PackedName,
    count: u32,
    /// `WIDE` where the summary stands in `wide`.
    ticks: u32,
    measured: u32,
    missing: u32,
    refused: u32,
    dropped: u32,
}

const _: () = assert!(size_of::<PackedLine>() * 2 == size_of::<LineSpan>());

const WIDE: u32 = u32::MAX;

const EMPTY: PackedLine = PackedLine {
    sum: 0.0,
    high: 0.0,
    high_name: PackedName::NONE,
    count: 0,
    ticks: 0,
    measured: 0,
    missing: 0,
    refused: 0,
    dropped: 0,
};

impl PackedLine {
    /// None where a count passes 32 bits.
    fn of(line: &LineSpan, names: &mut NameSources) -> Option<Self> {
        let evidence = &line.count.evidence;
        let ticks = u32::try_from(line.count.ticks).ok()?;
        if ticks == WIDE {
            return None;
        }
        Some(Self {
            sum: line.values.sum,
            high: line.values.high.map_or(0.0, |high| high.value),
            count: u32::try_from(line.values.count).ok()?,
            ticks,
            measured: u32::try_from(evidence.measured).ok()?,
            missing: u32::try_from(evidence.missing).ok()?,
            refused: u32::try_from(evidence.refused).ok()?,
            dropped: u32::try_from(evidence.dropped).ok()?,
            high_name: match &line.values.high {
                Some(high) => names.pack(&high.name),
                None => PackedName::NONE,
            },
        })
    }

    fn line(&self, names: &NameSources) -> LineSpan {
        let high = names.name_of(self.high_name).map(|name| High {
            value: self.high,
            name,
        });
        LineSpan {
            values: LineSummary {
                count: u64::from(self.count),
                sum: self.sum,
                high,
            },
            count: Count {
                ticks: u64::from(self.ticks),
                evidence: Evidence {
                    measured: u64::from(self.measured),
                    missing: u64::from(self.missing),
                    refused: u64::from(self.refused),
                    dropped: u64::from(self.dropped),
                },
            },
        }
    }
}

impl SpanLines {
    pub(super) fn new(lines: usize) -> Self {
        Self::with_room(lines, 0)
    }

    /// Room for `spans` spans of `lines` lines, up to what a read may keep, so that the block does
    /// not move to a larger one, which would hold a day's twice while it does.
    pub(super) fn with_room(lines: usize, spans: usize) -> Self {
        let room = POINT_BYTES_MAX.strict_div(size_of::<PackedLine>()); // floors
        Self {
            lines,
            places: BTreeMap::new(),
            summaries: Vec::with_capacity(spans.saturating_mul(lines).min(room)),
            names: NameSources::default(),
            wide: BTreeMap::new(),
        }
    }

    /// Has `change` take more into line `position` of the span that starts at wall second `start`,
    /// which is empty where no file gave any before.
    pub(super) fn change<T>(
        &mut self,
        start: u64,
        position: usize,
        change: impl FnOnce(&mut LineSpan) -> T,
    ) -> T {
        assert!(position < self.lines);
        let next = self.places.len();
        let place = *self.places.entry(start).or_insert(next);
        if place == next {
            let end = place.strict_add(1).strict_mul(self.lines);
            self.summaries.resize(end, EMPTY);
        }

        let at = place.strict_mul(self.lines).strict_add(position);
        let mut line = self.summary(at);
        let changed = change(&mut line);
        self.summaries[at] = if let Some(packed) = PackedLine::of(&line, &mut self.names) {
            self.wide.remove(&at);
            packed
        } else {
            self.wide.insert(at, line);
            PackedLine {
                ticks: WIDE,
                ..EMPTY
            }
        };
        changed
    }

    /// Where the lines of the span that starts at wall second `start` stand, none where no file
    /// gave any.
    pub(super) fn place(&self, start: u64) -> Option<usize> {
        self.places.get(&start).copied()
    }

    /// Line `position` of the span that stands at `place`.
    pub(super) fn line(&self, place: usize, position: usize) -> LineSpan {
        assert!(position < self.lines);
        self.summary(place.strict_mul(self.lines).strict_add(position))
    }

    /// Each span's first wall second and its lines, the oldest span first.
    pub(super) fn iter(&self) -> impl Iterator<Item = (u64, impl Iterator<Item = LineSpan>)> {
        self.places.iter().map(move |(&start, &place)| {
            let lines = 0..self.lines;
            (start, lines.map(move |position| self.line(place, position)))
        })
    }

    /// Charges what these hold. The room past them was never written, so it takes no memory.
    pub(super) fn charge(&self, left: &mut usize) -> Result<(), ReadError> {
        charge(left, self.kept_bytes())
    }

    pub(super) fn kept_bytes(&self) -> usize {
        let places = self.places.len().strict_mul(size_of::<(u64, usize)>());
        let wide = self.wide.len().strict_mul(size_of::<(usize, LineSpan)>());
        places
            .strict_add(wide)
            .strict_add(self.names.kept_bytes())
            .strict_add(size_of_val(self.summaries.as_slice()))
    }

    fn summary(&self, at: usize) -> LineSpan {
        let packed = &self.summaries[at];
        if packed.ticks == WIDE {
            return self.wide[&at];
        }
        packed.line(&self.names)
    }
}

#[cfg(test)]
#[path = "span_lines_tests.rs"]
mod tests;
