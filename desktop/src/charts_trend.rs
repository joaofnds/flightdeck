//! The completed means the Data table can name on a line. A fragment either side of a
//! gap can still draw, but cannot answer for the entire interval.
use super::{
    CurveReading, Inspection, Panel, Pixels, ReadingClock, panel_clock,
    prepare_lines_partial_spans, span_mean,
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

        let mut readings = Vec::new();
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
            if covered.start != next
                || (segment.is_some() && segment != run)
                || line.loss(offset).is_some()
            {
                return None;
            }
            let top = line.values.get(offset).copied().flatten()?;
            readings.push(CurveReading {
                second,
                top,
                bottom: 0.0,
            });
            next = covered.end;
            segment = run;
        }
        if next != first + self.seconds || readings.len() < 2 {
            return None;
        }
        Some(Mean {
            first,
            seconds: self.seconds,
            value: span_mean(&readings, self.clock).top,
        })
    }
}
