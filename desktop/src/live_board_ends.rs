//! The two ends of a board's range. Where the page reads spans longer than a second, the range
//! begins and ends within one of them, and what the Apps and the whole Mac did there would stay out
//! of the means the page says.
use std::ops::Range;

use recording_files::ReadError;
use recording_files::level::Level;
use recording_files::read::{Points, Stretch};

use super::{Depth, NANOSECONDS_PER_SECOND, Page};
use crate::live_projection::files_projection::files_whole_spans;

/// A span that a range begins or ends in, read in shorter ones.
#[derive(Clone)]
pub(super) struct RangeEnd {
    span: Range<u64>,
    points: Points,
    /// When the newest reading then recorded was taken.
    newest_wall_ns: Option<u64>,
}

impl RangeEnd {
    /// Whether a read for a range that ends at wall second `end` would count what these points
    /// hold, where the newest reading was taken at `newest_wall_ns`: always once every second it
    /// counts was over as they were read, and before that while nothing followed.
    fn stands(&self, end: u64, newest_wall_ns: Option<u64>) -> bool {
        let counted_end = self.span.end.min(end);
        let over = |newest: u64| newest / NANOSECONDS_PER_SECOND + 1 >= counted_end;
        self.newest_wall_ns == newest_wall_ns || self.newest_wall_ns.is_some_and(over)
    }
}

impl Page {
    /// Reads the spans that wall seconds `shown` begin and end within, once each, since a range
    /// that follows the newest second begins within one for as long as the span lasts. A glance
    /// goes without them.
    pub(super) fn range_ends_read(&mut self, shown: &Range<u64>) -> Result<(), ReadError> {
        let last = std::mem::take(&mut self.ends);
        if self.depth == Depth::Glance || self.points.level() == Level::Second {
            return Ok(());
        }

        let wanted = self.points.asking_alike();
        let whole = files_whole_spans(&self.points, shown);
        let span_seconds = self.points.level().span_seconds();
        let leading = (shown.start < whole.start)
            .then(|| (shown.start, whole.start - span_seconds..whole.start));
        let trailing = (whole.end < shown.end && !ends_newest(self.newest_wall_ns, shown))
            .then(|| (shown.end, whole.end..whole.end + span_seconds));
        for (cut, span) in leading.into_iter().chain(trailing) {
            for span in end_spans(cut, span) {
                let kept = last.iter().find(|end| {
                    end.span == span
                        && end.stands(shown.end, self.newest_wall_ns)
                        && end.points.reads_as(&wanted)
                });
                let end = match kept {
                    Some(end) => end.clone(),
                    None => self.range_end_read(span, wanted.clone())?,
                };
                self.ends.push(end);
            }
        }
        Ok(())
    }

    /// Reads `span` in minutes where it is longer than one, and otherwise in seconds, or in spans
    /// of ten where the recording let go of them.
    fn range_end_read(
        &mut self,
        span: Range<u64>,
        mut points: Points,
    ) -> Result<RangeEnd, ReadError> {
        let long = span.end - span.start > Level::Minute.span_seconds();
        let level = if long { Level::Minute } else { Level::Second };
        let reader = self.readers.ends.get();
        reader.read_at(&self.recording, span.clone(), level, &mut points)?;
        if level == Level::Second && points.let_go_until(&span).is_some() {
            let ten = Level::TenSeconds;
            reader.read_at(&self.recording, span.clone(), ten, &mut points)?;
        }
        Ok(RangeEnd {
            span,
            points,
            newest_wall_ns: self.newest_wall_ns,
        })
    }
}

/// The spans to read of `span`, which a range cuts at wall second `cut`: itself, and where that is
/// read in minutes, the minute the range cuts too.
fn end_spans(cut: u64, span: Range<u64>) -> impl Iterator<Item = Range<u64>> {
    let minute = Level::Minute.span_seconds();
    let first = cut / minute * minute; // Floors to the minute that holds the cut.
    let cut_minute = first < cut && span.end - span.start > minute;
    [Some(span), cut_minute.then(|| first..first + minute)]
        .into_iter()
        .flatten()
}

/// The stretches of wall seconds `shown` that no whole span of `points` covers, those of `ends` as
/// `range_ends_read` read them. `newest_wall_ns` is when the newest reading was taken.
pub(super) fn range_ends<'a>(
    (points, newest_wall_ns): (&'a Points, Option<u64>),
    shown: &Range<u64>,
    ends: &'a [RangeEnd],
) -> Vec<Stretch<'a>> {
    let whole = files_whole_spans(points, shown);
    let read = ends.iter().map(|end| {
        let seconds = end.span.start.max(shown.start)..end.span.end.min(shown.end);
        Stretch {
            points: &end.points,
            seconds: files_whole_spans(&end.points, &seconds),
        }
    });
    let filling = whole.end < shown.end && ends_newest(newest_wall_ns, shown);
    let filling = filling.then_some(Stretch {
        points,
        seconds: whole.end..shown.end,
    });
    read.chain(filling).collect()
}

/// Whether the recording holds no second past `shown`, so the span the range ends in holds nothing
/// but seconds of the range and needs no read of its own.
fn ends_newest(newest_wall_ns: Option<u64>, shown: &Range<u64>) -> bool {
    newest_wall_ns.is_some_and(|newest| newest / NANOSECONDS_PER_SECOND < shown.end)
}

#[cfg(test)]
#[path = "live_board_ends_tests.rs"]
mod tests;
