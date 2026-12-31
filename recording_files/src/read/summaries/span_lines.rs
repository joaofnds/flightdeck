//! The summaries of a read's lines over its spans, all in one block. A list for each span would
//! take a block of a few kilobytes for each minute of a day, and the system keeps the pages of
//! blocks that small once they are freed.
use std::collections::BTreeMap;

use super::super::open_cache::charge;
use super::LineSpan;
use crate::ReadError;

#[derive(Clone)]
pub(super) struct SpanLines {
    /// How many lines each span has.
    lines: usize,
    /// Where each span stands among the spans, by its first wall second.
    places: BTreeMap<u64, usize>,
    /// The lines of each span, one span after another in the order the files gave them.
    summaries: Vec<LineSpan>,
}

impl SpanLines {
    pub(super) fn new(lines: usize) -> Self {
        Self {
            lines,
            places: BTreeMap::new(),
            summaries: Vec::new(),
        }
    }

    /// The lines of the span that starts at wall second `start`, none where no file gave any.
    pub(super) fn of(&self, start: u64) -> Option<&[LineSpan]> {
        self.places.get(&start).map(|&place| self.at(place))
    }

    /// The lines of that span to take more into, each empty where no file gave any before.
    pub(super) fn of_mut(&mut self, start: u64) -> &mut [LineSpan] {
        let next = self.places.len();
        let place = *self.places.entry(start).or_insert(next);
        let first = place.strict_mul(self.lines);
        let end = first.strict_add(self.lines);
        if place == next {
            self.summaries.resize(end, LineSpan::default());
        }
        &mut self.summaries[first..end]
    }

    /// Each span's first wall second and its lines, the oldest span first.
    pub(super) fn iter(&self) -> impl Iterator<Item = (u64, &[LineSpan])> {
        self.places
            .iter()
            .map(|(&start, &place)| (start, self.at(place)))
    }

    /// Charges what these hold. The room past them was never written, so it takes no memory.
    pub(super) fn charge(&self, left: &mut usize) -> Result<(), ReadError> {
        charge(
            left,
            self.places.len().strict_mul(size_of::<(u64, usize)>()),
        )?;
        charge(left, size_of_val(self.summaries.as_slice()))
    }

    fn at(&self, place: usize) -> &[LineSpan] {
        let first = place.strict_mul(self.lines);
        &self.summaries[first..first.strict_add(self.lines)]
    }
}

#[cfg(test)]
#[path = "span_lines_tests.rs"]
mod tests;
