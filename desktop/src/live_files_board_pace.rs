//! How a range came to the seconds a graph shows, which tells the graph whether to go on from what
//! it drew last or to begin anew.
use std::ops::Range;

use recording_files::read::Points;

/// A range that stays shows about what the last one did while it lies no further from it than the
/// longer of them divided by this, as where the user holds a second of a range that follows the
/// newest a tick after it was read, or nudges one with a key.
const NUDGE_DIVISOR: u64 = 10;

/// What takes a range to its seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RangePace {
    /// It follows the newest second.
    #[default]
    Newest,
    /// The pointer drags it along the recording.
    Dragged,
    /// It stays where the user picked it or let it go.
    Still,
}

/// The wall seconds of a range and what took it there.
#[derive(Clone, Debug, Default)]
pub struct PacedRange {
    pub seconds: Range<u64>,
    /// The first of them with a reading, or the first of all where none has one.
    pub first_read: u64,
    pub pace: RangePace,
}

impl PacedRange {
    /// The wall seconds `seconds` that `points` were read for, which `pace` took the range to.
    pub(crate) fn of(points: &Points, seconds: Range<u64>, pace: RangePace) -> Self {
        let before = points.count_before(seconds.start);
        let read = (before < points.count()).then(|| points.wall_second(before));
        Self {
            first_read: read.unwrap_or(seconds.start),
            seconds,
            pace,
        }
    }

    /// Whether `next` is this range moved on, so what a graph drew of it stays in view. One that
    /// follows the newest second or is dragged is as long and still over some of it, or over most
    /// of it. Any other was picked, unless it lies about where this one does. So was one that
    /// follows the newest second over another length, unless its readings begin about where those
    /// of this one do, as where the range of a whole recording grows with it.
    pub(super) fn moves_on_to(&self, next: &Self) -> bool {
        let lengths = [self, next].map(|range| range.seconds.end - range.seconds.start);
        let longest = lengths[0].max(lengths[1]);
        // Floors, so a range of a few seconds stays only where the last one was.
        let nudge = longest / NUDGE_DIVISOR;
        if self.pace != RangePace::Dragged {
            if next.pace == RangePace::Still {
                let start = self.seconds.start.abs_diff(next.seconds.start);
                let end = self.seconds.end.abs_diff(next.seconds.end);
                return start.max(end) <= nudge;
            }
            if next.pace == RangePace::Newest && lengths[0] != lengths[1] {
                return self.first_read.abs_diff(next.first_read) <= nudge;
            }
        }

        let start = self.seconds.start.max(next.seconds.start);
        let shared = self.seconds.end.min(next.seconds.end).saturating_sub(start);
        shared * 2 > longest || (shared > 0 && lengths[0] == lengths[1])
    }

    /// Whether the range came to rest at `next` after it moved, so nothing the user follows with
    /// the eye goes on from here.
    pub(super) fn rests_at(&self, next: &Self) -> bool {
        match (self.pace, next.pace) {
            (RangePace::Dragged, RangePace::Newest | RangePace::Still) => true,
            (RangePace::Still, RangePace::Still) => self.seconds != next.seconds,
            _ => false,
        }
    }
}
