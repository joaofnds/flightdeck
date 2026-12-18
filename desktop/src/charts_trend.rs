//! The completed means the tooltip and Data table can name on a line. A fragment either side of a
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

        self.mean_in(line, first, 0..self.panel.positions.as_ref()?.len())
    }

    fn mean_in(&self, line: &Line, first: u64, indices: std::ops::Range<usize>) -> Option<Mean> {
        let positions = self.panel.positions.as_ref()?;
        let mut mean = SpanMean::default();
        let mut count = 0;
        let mut active_end = None;
        let mut next = first;
        let mut segment = None;
        for offset in indices {
            let Some(second) =
                self.clock
                    .second_at(positions, self.panel.places.as_deref(), offset)
            else {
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

/// One complete interval of individual ticks under the pointer. The search and the checks
/// for partial stacks cover just this interval, even on an hour of history.
pub(crate) struct Interval<'panel> {
    trends: Trends<'panel>,
    indices: std::ops::Range<usize>,
    pub(crate) first: u64,
    pub(crate) seconds: u64,
}

pub(crate) struct Statistics {
    pub(crate) mean: f32,
    pub(crate) peak: f32,
    pub(crate) second: u64,
    pub(crate) active_only: bool,
}

impl<'panel> Interval<'panel> {
    pub(crate) fn at(
        panel: &'panel Panel,
        hidden: &[String],
        width: Pixels,
        newest: u64,
        second: u64,
    ) -> Option<Self> {
        let places = panel.places.as_ref()?;
        if panel.reading_seconds != 1 || width <= Pixels::ZERO || panel.kind == "timeline" {
            return None;
        }
        let clock = panel_clock(panel)?;
        let seconds = clock.span_seconds(width);
        let first = second / seconds * seconds;
        let end = first + seconds;
        if seconds == 1
            || first < clock.window.first
            || end > newest.saturating_add(1)
            || end > clock.window.first + clock.window.span
            || clock.stride(first) != 1
        {
            return None;
        }
        let lower = places.partition_point(|place| place.wall_second < first);
        let past = places.partition_point(|place| place.wall_second < end);
        if past <= lower
            || places[lower].wall_second != first
            || places[past - 1].wall_second != end - 1
            || panel.positions.as_ref()?.len() != places.len()
        {
            return None;
        }
        let inspection = Inspection {
            lower,
            selected: lower,
            upper: past - 1,
        };
        let trends = Trends::new(panel, inspection, hidden, width, newest)?;
        if !trends.partial.is_empty() {
            return None;
        }
        Some(Self {
            trends,
            indices: lower..past,
            first,
            seconds,
        })
    }

    /// The mean follows the drawing. A peak needs the individual readings as well.
    pub(crate) fn statistics(&self, line: &Line) -> Option<Statistics> {
        let mean = self
            .trends
            .mean_in(line, self.first, self.indices.clone())?;
        let places = self.trends.panel.places.as_ref()?;
        let mut maximum = None;
        let mut active_only = false;
        for index in self.indices.clone() {
            if line
                .combined
                .as_ref()
                .is_some_and(|mask| mask.get(index) == Some(&true))
            {
                return None;
            }
            if line.idle_at(index) {
                active_only = true;
                continue;
            }
            let value = line.values[index]?;
            if maximum.is_none_or(|(peak, _)| value > peak) {
                maximum = Some((value, places[index].wall_second));
            }
        }
        let (peak, second) = maximum?;
        Some(Statistics {
            mean: mean.value,
            peak,
            second,
            active_only,
        })
    }
}
