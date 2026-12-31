//! What a page reads while the pointer drags the range over the strip of the recording. Every
//! place it passes is gone before the eye takes in its detail, so a read of one takes the charts
//! alone, at the spans that rank the Apps. It leaves out the shorter spans the graphs draw at
//! rest, and what the page says of a single second, whose minute has to be decoded for it. The
//! page reads in full once the pointer rests or lets go.
use std::ops::Range;

use recording_files::level::Level;

use super::work::Selection;
use super::{
    AppsRead, Depth, FilesChart, FilesError, Laid, LastRead, NANOSECONDS_PER_SECOND, Page,
    newest_reading_wall_ns,
};
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::{PacedRange, RangePace};

/// A shorter range draws every second at rest, which only the files of its minutes hold.
const GLANCE_LEVEL_MIN: Level = Level::TenSeconds;
/// A shorter range would draw fewer than thirty points, and reads fast enough in full.
const GLANCE_SECONDS_MIN: u64 = 5 * 60;

impl Page {
    /// Has `next` read a glance, which goes on from what this page says of a second.
    pub(super) fn glance_begin(&self, next: &mut Self) {
        next.depth = Depth::Glance;
        next.seconds.clone_from(self.seconds_points());
        // The newest second moves on as the pointer drags, and the one they were read of stays.
        next.readouts_second = self.readouts_second.or_else(|| {
            newest_reading_wall_ns(&next.seconds).map(|newest| newest / NANOSECONDS_PER_SECOND)
        });
        next.summary.clone_from(&self.summary);
        next.board.second.clone_from(&self.board.second);
        // A glance lists nothing, so the page would read the same place until the pointer rests.
        next.board.processes.await_none();
        next.board_apart.clone_from(&self.board_apart);
        next.seconds_kept_from = self.seconds_kept_from;
    }

    /// The level a glance reads in place of `level`, which a read in full takes.
    pub(super) fn glance_level(level: Level) -> Level {
        level.max(GLANCE_LEVEL_MIN)
    }
}

impl FilesChart {
    /// Whether a glance can follow the read before it for `selection`: one of a range long enough,
    /// after a read that ended well, and that read the second the user picked where they picked
    /// one, since a glance reads none.
    pub(super) fn glance_follows(&self, selection: &Selection) -> bool {
        let long = |laid: &Laid| match laid {
            Laid::Held(window) => window.span >= GLANCE_SECONDS_MIN,
            Laid::Newest(_) => false,
        };
        long(&selection.laid)
            && self.last_read == LastRead::Succeeded
            && self.summary.is_some()
            && (selection.picked.is_none() || selection.second == self.readouts_second)
    }

    /// The range `seconds` that `laid` came to and the points were just read for.
    pub(super) fn range_paced(&self, laid: Laid, seconds: Range<u64>) -> PacedRange {
        let pace = match laid {
            _ if self.depth != Depth::Full => RangePace::Dragged,
            Laid::Newest(_) => RangePace::Newest,
            Laid::Held(_) => RangePace::Still,
        };
        PacedRange::of(&self.points, seconds, pace)
    }

    /// Draws the charts and the tables of the range `seconds` a glance read, `laid` as the page
    /// lays them. Whether the page changed.
    pub(super) fn glance_draw(
        &mut self,
        laid: Laid,
        seconds: Range<u64>,
        mut apps: AppsRead,
    ) -> Result<bool, FilesError> {
        let from = self.seconds_kept_from;
        self.page.seconds_kept_from = from.filter(|from| seconds.start < *from);
        self.draw_panels(&mut apps.drawn, laid, seconds)?;
        self.board.range = apps.tables.range;
        self.board.whole = apps.tables.whole;
        self.board.programs.range = apps.tables.programs.range;
        self.last_read = LastRead::Succeeded;
        Ok(true)
    }
}

impl LiveDashboard {
    /// Whether a glance at the charts is enough for now. The newest seconds are always read in
    /// full, since a drag ends at them more often than it passes them.
    pub(super) fn glances(&self) -> bool {
        self.strip_moves() && matches!(self.page_laid(), Laid::Held(_))
    }
}
