//! The completed means the Data table can name on a line. A fragment either side of a
//! gap can still draw, but cannot answer for the entire interval.
use super::{
    Inspection, Panel, Pixels, ReadingClock, SpanMean, panel_clock, prepare_lines_partial_spans,
};
use crate::data::Line;

pub(crate) struct Trends<'panel> {
    panel: &'panel Panel,
    clock: ReadingClock,
    seconds: u64,
    partial: Vec<u64>,
    newest: u64,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Mean {
    pub(crate) first: u64,
    pub(crate) seconds: u64,
    pub(crate) value: f32,
}

impl<'panel> Trends<'panel> {
    pub(crate) fn new(
        panel: &'panel Panel,
        inspection: Inspection,
        hidden: &[String],
        width: Pixels,
        newest: u64,
    ) -> Option<Self> {
        if panel.kind == "timeline" || width <= Pixels::ZERO {
            return None;
        }
        let clock = panel_clock(panel)?;
        let seconds = clock.span_seconds(width);
        if seconds == 1 {
            return None;
        }
        let partial = prepare_lines_partial_spans(panel, inspection, hidden, clock, width);
        Some(Self {
            panel,
            clock,
            seconds,
            partial,
            newest,
        })
    }

    /// The span around a peak, or the last completed span when no peak was supplied.
    pub(crate) fn mean(&self, line: &Line, peak: Option<u64>) -> Option<Mean> {
        let window = self.clock.window;
        let end = (window.first + window.span).min(self.newest.saturating_add(1));
        let index = match peak {
            Some(second) => second / self.seconds,
            None => (end / self.seconds).checked_sub(1)?,
        };
        let first = index * self.seconds;
        if first < window.first
            || first + self.seconds > end
            || self.partial.binary_search(&index).is_ok()
        {
            return None;
        }

        let mut mean = SpanMean::default();
        let mut count = 0;
        let mut active_end = None;
        let mut next = first;
        let mut segment = None;
        for (offset, position) in self.panel.positions.as_ref()?.iter().enumerate() {
            let Some(second) = self.clock.second_of(*position) else {
                continue;
            };
            let covered = self.clock.covered(second);
            if covered.end <= first || covered.start >= first + self.seconds {
                continue;
            }
            let run = self.panel.segments.as_ref().map(|runs| runs[offset]);
            if (covered.start != next && !(covered.end == next && next > first))
                || (segment.is_some() && segment != run)
            {
                return None;
            }

            if !line.idle_at(offset) {
                if active_end.is_some_and(|end| covered.start > end + super::IDLE_SECONDS_MAX) {
                    return None;
                }
                active_end = Some(covered.end);
                if line.loss(offset).is_some() {
                    return None;
                }

                let top = line.values.get(offset).copied().flatten()?;
                mean.add(second, top, 0.0, covered.end - covered.start);
            }
            count += 1;
            next = covered.end;
            segment = run;
        }
        if next != first + self.seconds || count < 2 || mean.weight == 0.0 {
            return None;
        }
        Some(Mean {
            first,
            seconds: self.seconds,
            value: mean.reading().top,
        })
    }
}
