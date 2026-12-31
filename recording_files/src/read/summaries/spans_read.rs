//! The spans a read at a level of summaries gives, oldest first. They keep the one block the files'
//! summaries were added up in, since a copy of a day's would take as much memory again.
use std::sync::Arc;

use super::span_lines::SpanLines;
use super::{LineSpan, Spans};
use crate::read::Evidence;
use crate::read::open_cache::allocated;

#[derive(Clone)]
pub(in crate::read) struct SpansRead {
    spans: Vec<SpanRead>,
    lines: Arc<SpanLines>,
}

#[derive(Clone)]
struct SpanRead {
    /// Its first wall second.
    start: u64,
    /// Contributing ticks, independent of which lines were measured on each tick.
    ticks: u64,
    /// Where `lines` holds its lines, none where no file gave any.
    place: Option<usize>,
}

impl SpansRead {
    pub(super) fn of(spans: &Spans) -> Self {
        let lines = Arc::clone(&spans.summaries);
        let read = spans.ticks.iter().map(|(&start, &ticks)| SpanRead {
            start,
            ticks,
            place: lines.place(start),
        });
        Self {
            spans: read.collect(),
            lines,
        }
    }

    pub(in crate::read) fn count(&self) -> usize {
        self.spans.len()
    }

    pub(in crate::read) fn count_before(&self, second: u64) -> usize {
        self.spans.partition_point(|span| span.start < second)
    }

    /// The first wall second of span `index`.
    pub(in crate::read) fn start(&self, index: usize) -> u64 {
        self.spans[index].start
    }

    pub(in crate::read) fn ticks(&self, index: usize) -> u64 {
        self.spans[index].ticks
    }

    /// The summary of line number `position` over span `index`, none where no file gave any.
    pub(in crate::read) fn line(&self, index: usize, position: usize) -> Option<LineSpan> {
        let place = self.spans[index].place?;
        Some(self.lines.line(place, position))
    }

    /// The observations behind that summary. A tick that no file counts the line in, such as one
    /// with only a baseline, is one it misses, so the span stays visible with no measured value.
    pub(in crate::read) fn evidence(&self, index: usize, position: usize) -> Evidence {
        let count = self.line(index, position).map(|line| line.count);
        let count = count.unwrap_or_default();
        let uncounted = self.ticks(index).strict_sub(count.ticks);
        Evidence {
            missing: count.evidence.missing.strict_add(uncounted),
            ..count.evidence
        }
    }

    pub(in crate::read) fn kept_bytes(&self) -> usize {
        allocated(&self.spans).strict_add(self.lines.kept_bytes())
    }
}

#[cfg(test)]
#[path = "spans_read_tests.rs"]
mod tests;
