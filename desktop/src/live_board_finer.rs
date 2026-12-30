//! The shorter spans a board's graphs pick from, where each point of a long range shows a part of
//! its seconds. The table ranks every App over the page's own spans, and over shorter ones only
//! where the range begins and ends within one. The rows of every App over spans this short pass
//! what one read may keep, so this read takes the Apps the graphs draw alone.
use std::io;
use std::ops::Range;
use std::sync::Arc;

use recording_files::ReadError;
use recording_files::level::Level;
use recording_files::read::Points;

use super::{FilesChart, FilesError, Page, TOO_FINE_SECONDS, TooFine, board_level, reached};
use crate::live_projection::{OwnersDrawn, apps_question};

/// The finer spans of a page.
#[derive(Clone, Default)]
pub(super) struct Finer {
    /// None where the page's own points are as fine as the graphs need.
    pub(super) points: Option<Arc<Points>>,
    /// The range and the level of a read that took more memory than one may.
    pub(super) refused: Option<TooFine>,
}

impl Page {
    /// The points the graphs draw.
    pub(super) fn graphed(&self) -> &Points {
        self.finer.points.as_deref().unwrap_or(&self.points)
    }
}

impl FilesChart {
    /// Reads the spans the graphs over wall seconds `seconds` pick from, up to `now_second`, and
    /// gives the graphs of `drawn` over them: none where the page's own points serve, as where the
    /// finer ones take more memory than a read may. Averages read them too where the page had to
    /// take longer spans than its widest graph draws. The graphs then say how long their stretches
    /// are, so none claims a finer pick than it made.
    pub(super) fn board_finer_read(
        &mut self,
        seconds: &Range<u64>,
        now_second: u64,
        drawn: &[OwnersDrawn],
    ) -> Result<Option<Vec<OwnersDrawn>>, FilesError> {
        self.page.finer.points = None;
        let length = seconds.end - seconds.start;
        let own = self.points.level();
        for level in self.board_finer_levels(length, now_second, own) {
            match self.board_finer_read_at(level, (seconds, now_second), drawn) {
                Ok(drawn) => return Ok(Some(drawn)),
                Err(ReadError::Unreadable(io::ErrorKind::OutOfMemory)) => {
                    self.page.finer.refused = Some(TooFine {
                        seconds: length,
                        level,
                        retried_from: now_second + TOO_FINE_SECONDS,
                    });
                }
                Err(error) => return Err(FilesError::Read(error)),
            }
        }
        Ok(None)
    }

    /// The levels finer than `own`, the page's, that serve a range of `length` seconds, the best
    /// first.
    fn board_finer_levels(&self, length: u64, now_second: u64, own: Level) -> Vec<Level> {
        let finest = board_level(length, self.read_width, self.condense);
        // The charts name each reading of a second they draw, and those of a span they do not.
        let finest = finest.max(Level::TenSeconds);
        let refused = self.page.finer.refused;
        let refused =
            refused.filter(|read| read.seconds <= length && now_second < read.retried_from);
        let fits = |level: &Level| refused.is_none_or(|read| *level > read.level);
        let finer = |level: &Level| (finest..own).contains(level);
        let levels = Level::ALL.into_iter();
        levels.filter(finer).filter(fits).collect()
    }

    fn board_finer_read_at(
        &mut self,
        level: Level,
        (seconds, now_second): (&Range<u64>, u64),
        drawn: &[OwnersDrawn],
    ) -> Result<Vec<OwnersDrawn>, ReadError> {
        let shown = self.board_owners_shown(level);
        let asked = self.owners.asked.questions(&self.graphs, shown);
        let apps = apps_question(drawn);
        let questions = asked.into_iter().chain(apps.clone());
        let lines = self.range_lines(level);
        let mut points = questions.fold(Points::new(&lines), Points::asking);

        let page = &mut self.page;
        page.readers.levels.get(level).read_at(
            &page.recording,
            reached(seconds, now_second),
            level,
            &mut points,
        )?;
        let drawn = self.app_colors.board_apps_finer(
            &self.graphs,
            &points,
            (self.read_charts(), &self.owners.asked),
            apps.as_ref(),
        )?;
        // The graphs hold what they draw of the owners, and the page ranks them over its own spans.
        points.let_owners_go();
        self.page.finer.points = Some(Arc::new(points));
        Ok(drawn)
    }
}

#[cfg(test)]
#[path = "live_board_finer_tests.rs"]
mod tests;
