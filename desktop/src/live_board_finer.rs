//! The shorter spans a board's graphs pick from, where each point of a long range shows a part of
//! its seconds. The table ranks every App over the page's own spans, and over shorter ones only
//! where the range begins and ends within one. The rows of every App over spans this short pass
//! what one read may keep, so this read takes the Apps the graphs draw alone.
use std::io;
use std::ops::Range;
use std::sync::Arc;

use recording_files::ReadError;
use recording_files::level::Level;
use recording_files::read::{Points, Question};

use super::{FilesChart, FilesError, Page, TOO_FINE_SECONDS, TooFine, board_level, reached};
use crate::live_projection::{AppsQuestions, OwnersDrawn, apps_questions};

/// The finer spans of a page.
#[derive(Clone, Default)]
pub(super) struct Finer {
    /// None where the page's own points are as fine as the graphs need.
    pub(super) points: Option<Arc<Points>>,
    /// The range and the way of the last read that took more memory than one may.
    pub(super) refused: Option<(TooFine, Reads)>,
}

impl Finer {
    /// What the next page begins from, which holds no points yet.
    pub(super) fn following(&self) -> Self {
        Self {
            points: None,
            ..self.clone()
        }
    }
}

/// How the reads of the finer spans share what the graphs ask, the fewest reads first, since each
/// of more has a read's memory for less, and opens every file of the range again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Reads {
    /// One asks for everything.
    One,
    /// One asks for all that only the minutes' rows answer, since decoding those of a day takes
    /// half a second, and each other question has one of its own.
    RowsTogether,
    /// Each question has one of its own.
    Each,
}

impl Reads {
    const ALL: [Self; 3] = [Self::One, Self::RowsTogether, Self::Each];

    /// Whether the read that asks for the Mac's lines asks `question` too.
    fn joins(self, question: &Question) -> bool {
        match self {
            Self::One => true,
            Self::RowsTogether => question.asks_rows(),
            Self::Each => false,
        }
    }
}

impl Page {
    /// The points the graphs draw.
    pub(super) fn graphed(&self) -> &Points {
        self.finer.points.as_deref().unwrap_or(&self.points)
    }

    /// The levels the page draws, that of its table and that of its graphs.
    pub(super) fn levels_drawn(&self) -> [Level; 2] {
        [self.points.level(), self.graphed().level()]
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
        for (level, reads) in self.board_finer_ways(length, now_second, own) {
            match self.board_finer_read_at((level, reads), (seconds, now_second), drawn) {
                Ok(drawn) => return Ok(Some(drawn)),
                Err(ReadError::Unreadable(io::ErrorKind::OutOfMemory)) => {
                    let refused = TooFine {
                        seconds: length,
                        level,
                        retried_from: now_second + TOO_FINE_SECONDS,
                    };
                    self.page.finer.refused = Some((refused, reads));
                }
                Err(error) => return Err(FilesError::Read(error)),
            }
        }
        Ok(None)
    }

    /// The levels finer than `own`, the page's, that serve a range of `length` seconds, the best
    /// first, each with how its reads share what the graphs ask, without those that took too much
    /// memory a while ago.
    fn board_finer_ways(&self, length: u64, now_second: u64, own: Level) -> Vec<(Level, Reads)> {
        // The charts name each reading of a second they draw, and those of a span they do not.
        let finest = self.board_finest(length).max(Level::TenSeconds);
        let refused = self.page.finer.refused;
        let refused = refused
            .filter(|(read, _)| read.seconds <= length && now_second < read.retried_from)
            .map(|(read, reads)| (read.level, reads));
        let levels = Level::ALL.into_iter();
        let levels = levels.filter(|level| (finest..own).contains(level));
        let ways = levels.flat_map(|level| Reads::ALL.map(|reads| (level, reads)));
        ways.filter(|way| refused.is_none_or(|refused| *way > refused))
            .collect()
    }

    /// The shortest spans the graphs pick from over a range of `length` seconds.
    pub(super) fn board_finest(&self, length: u64) -> Level {
        board_level(length, self.read_width, self.condense)
    }

    fn board_finer_read_at(
        &mut self,
        (level, reads): (Level, Reads),
        (seconds, now_second): (&Range<u64>, u64),
        drawn: &[OwnersDrawn],
    ) -> Result<Vec<OwnersDrawn>, ReadError> {
        let shown = self.board_owners_shown(level);
        let asked = self.owners.asked.questions(&self.graphs, shown);
        let apps = apps_questions(drawn);
        let questions = asked.into_iter().chain(apps.values().cloned());
        let (together, alone): (Vec<_>, Vec<_>) =
            questions.partition(|question| reads.joins(question));
        let lines = Points::new(&self.range_lines(level));
        let first = together.into_iter().fold(lines, Points::asking);

        let seconds = reached(seconds, now_second);
        let (points, mut drawn) = self.board_finer_read_of(first, (level, &seconds), &apps)?;
        for question in alone {
            let alone = Points::new(&[]).asking(question);
            let (_, read) = self.board_finer_read_of(alone, (level, &seconds), &apps)?;
            for (drawn, read) in drawn.iter_mut().zip(read) {
                if read.taken() {
                    *drawn = read;
                }
            }
        }
        self.page.finer.points = Some(Arc::new(points));
        Ok(drawn)
    }

    /// Reads what `points` ask of wall seconds `seconds` at `level`, and gives them with the
    /// graphs, those drawn whose question they ask.
    fn board_finer_read_of(
        &mut self,
        mut points: Points,
        (level, seconds): (Level, &Range<u64>),
        apps: &AppsQuestions,
    ) -> Result<(Points, Vec<OwnersDrawn>), ReadError> {
        let page = &mut self.page;
        let reader = page.readers.levels.get(level);
        reader.read_at(&page.recording, seconds.clone(), level, &mut points)?;
        let shown = (self.read_charts(), &self.owners.asked);
        let drawn = self
            .app_colors
            .board_apps_finer(&self.graphs, &points, shown, apps)?;
        // The graphs hold what they draw of the owners, and the page ranks them over its own spans.
        points.let_owners_go();
        Ok((points, drawn))
    }
}

#[cfg(test)]
#[path = "live_board_finer_tests.rs"]
mod tests;
