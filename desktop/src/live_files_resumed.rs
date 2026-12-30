//! How long a range the charts follow the Mac over, where the recording has only just begun, or
//! went on after a pause as long as that range, as once Flightdeck was closed or the Mac slept.
//! Until enough was recorded again, the range as the user picked it would be an empty chart with a
//! sliver at its end.
use std::ops::Range;
use std::sync::Arc;

use recording_files::read::Points;

use super::{FilesChart, FilesError, NEWEST_TRAIL_SECONDS, Page};
use crate::chart_axes::TimeWindow;
use crate::live_dashboard::LATE_SECONDS_MAX;
use crate::live_source_mode::SourceMode;
use crate::time_range::{Anchor, Range as TimeRange};

/// Where the recording went on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Resumed {
    /// The first second it holds since.
    pub(super) first: u64,
    /// How many seconds before that one it holds the last it had, none where it holds none.
    pub(super) paused_seconds: Option<u64>,
}

impl Page {
    /// Finds where the recording went on where the charts, which read `drawn` for a range, hold
    /// nothing of its beginning. Whether it found another second than the last read did.
    fn resumed_find(&mut self, drawn: &Range<u64>) -> Result<bool, FilesError> {
        let span = self.points.level().span_seconds();
        let seconds = (0..self.points.count()).map(|index| self.points.wall_second(index));
        let Some(first) = seconds
            .into_iter()
            .find(|second| second + span > drawn.start)
        else {
            return Ok(false);
        };
        let whole = first <= drawn.start + span;
        if whole || self.resumed.is_some_and(|resumed| resumed.first == first) {
            return Ok(false);
        }

        let mut before = self.newest_before(first)?;
        // The charts would hold a reading of the second before, so where the search gives it, the
        // recording holds none of its minute.
        if before == first.checked_sub(1) {
            before = self.newest_before(first / 60 * 60)?; // The division floors.
        }
        self.resumed = Some(Resumed {
            first,
            paused_seconds: before.map(|before| first - before),
        });
        Ok(true)
    }

    /// Whether the newest tick read is the only one since the recording began or went on. None was
    /// read while the recorder starts.
    pub(super) fn newest_alone(&self) -> bool {
        let began = self.starts_at.is_none() && self.graphed().count() > 0;
        !began
            || self
                .newest_wall_ns
                .is_some_and(|newest| self.alone_ns == Some(newest))
    }

    /// Keeps which tick the charts just read is alone. The charts rest while the newest second goes
    /// on, so their points tell it only of the tick they were read at.
    pub(super) fn newest_alone_keep(&mut self) {
        let points = self.graphed();
        let alone = points.count().checked_sub(1).is_some_and(|newest| {
            let paused = newest.checked_sub(1).is_none_or(|before| {
                let ended = points.wall_second(before) + points.level().span_seconds();
                points.wall_second(newest) > ended + LATE_SECONDS_MAX
            });
            points.ticks(newest) == 1 && paused
        });
        self.alone_ns = self.newest_wall_ns.filter(|_| alone);
    }

    /// Has points that hold no reading say of the Mac what its newest second before `last` does, so
    /// that a graph has the title it keeps once its first reading comes.
    pub(super) fn resumed_facts(&mut self, last: u64) -> Result<(), FilesError> {
        if self.points.count() > 0 {
            return Ok(());
        }
        let Some(newest) = self.newest_before(last)? else {
            return Ok(());
        };
        let mut older = Points::new(&[]);
        let reader = self.readers.seconds.get();
        reader
            .read_seconds(&self.recording, newest..newest + 1, &mut older)
            .map_err(FilesError::Read)?;
        Arc::make_mut(&mut self.points).facts_from(&older);
        Ok(())
    }

    fn newest_before(&mut self, second: u64) -> Result<Option<u64>, FilesError> {
        let reader = self.readers.seconds.get();
        let newest = reader.newest_second(&self.recording, second);
        newest.map_err(FilesError::Read)
    }
}

impl FilesChart {
    /// The second the charts that follow the Mac end at while the recorder starts at `now_second`,
    /// none where it does not or has just appended its first second. Until then it counts as the
    /// second the recording went on, so that the range has the length it will have.
    pub(super) fn recorder_starts_at(
        &mut self,
        now_second: u64,
    ) -> Result<Option<u64>, FilesError> {
        if !self.window.starting || self.source() != SourceMode::Live {
            return Ok(None);
        }
        let last = now_second.saturating_sub(NEWEST_TRAIL_SECONDS);
        let newest = self.page.newest_before(now_second + 1)?;
        if newest.is_some_and(|newest| newest + LATE_SECONDS_MAX >= last) {
            return Ok(None);
        }
        self.page.resumed.get_or_insert(Resumed {
            first: last,
            paused_seconds: newest.map(|newest| last - newest),
        });
        Ok(Some(last))
    }

    /// As much of `range`, laid at `anchor` and picked by the user at wall second `picked`, as the
    /// recording can about fill since it went on. A length picked since then stays the user's, and
    /// one that reaches back past the pause holds what was recorded before it.
    pub(super) fn range_filled(
        &self,
        range: TimeRange,
        picked: Option<u64>,
        anchor: &Anchor,
    ) -> TimeRange {
        let (Some(resumed), Some(seconds)) = (self.resumed, range.seconds_followed()) else {
            return range;
        };
        if !self.range_fills(range)
            || picked.is_some_and(|picked| resumed.first <= picked)
            || resumed
                .paused_seconds
                .is_some_and(|paused| paused < seconds)
            || anchor.selected < resumed.first
        {
            return range;
        }

        (anchor.context_last.checked_sub(resumed.first))
            .map_or(range, |since| range.filled(since + 1))
    }

    pub(super) fn resumed_in(&self, window: &TimeWindow) -> Option<u64> {
        let resumed = self.resumed?;
        let newest_before = resumed.first - resumed.paused_seconds?;
        let begins_in_pause = (newest_before + 1..resumed.first).contains(&window.first);
        (begins_in_pause && window.seconds().contains(&resumed.first)).then_some(resumed.first)
    }

    /// Whether `range` can take another length than its own. Over a recording the user opened,
    /// which does not go on, only the default one does, which nobody picked.
    fn range_fills(&self, range: TimeRange) -> bool {
        range == TimeRange::History || self.source() == SourceMode::Live
    }

    /// Whether `range`, which the charts have just read `drawn` for, is to be read again, since
    /// they found where the recording went on and it fills another length.
    pub(super) fn resumed_follow(
        &mut self,
        range: TimeRange,
        drawn: &Range<u64>,
    ) -> Result<bool, FilesError> {
        let Some(last) = drawn.end.checked_sub(1).filter(|_| self.range_fills(range)) else {
            return Ok(false);
        };
        Ok(self.page.resumed_find(drawn)? && self.range_seconds(range, last) != *drawn)
    }
}

#[cfg(test)]
#[path = "live_files_resumed_tests.rs"]
mod tests;
