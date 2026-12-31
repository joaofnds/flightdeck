//! Whom the graphs of a board draw apart, for those that split what the table of Apps doesn't rank.
//! They are ranked over spans longer than the graphs' own, since a range has far fewer of them.
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use recording_files::ReadError;
use recording_files::level::Level;
use recording_files::read::{Points, Question, Reader};

use super::work::Selection;
use super::{FilesChart, FilesError, Laid, LiveDashboard, Page, coarser, reach_margin};
use crate::charts::board_span_seconds;
use crate::live_projection::{
    AppKeyed, BoardAsked, PacedRange, RangePace, Shown, board_asks, board_rankings,
};
use crate::live_source_mode::SourceMode;

/// The least spans a range's owners are ranked over, where it has as many seconds.
const RANKED_SPANS_MIN: u64 = 10;
/// What a read that would keep more than it may is refused with.
pub(super) const TOO_LARGE: ReadError = ReadError::Unreadable(io::ErrorKind::OutOfMemory);
/// The longest the owners of a range stay as they are while it follows the newest second.
const RANKED_SECONDS_MAX: u64 = 60;

#[derive(Clone, Default)]
pub(super) struct BoardOwners {
    pub(super) asked: BoardAsked,
    /// What ranked them, or is to where they are awaited, none before a read of the range.
    ranked: Option<Ranked>,
    /// What had taken the range there.
    pace: RangePace,
    /// Whether the board shows its other graphs while these wait for a read of their own.
    pub(super) awaited: bool,
}

/// The spans of a range that rank its owners, those that start within `seconds`. The one the
/// range's start cuts is left out, and the newest counts though it has not ended.
#[derive(Clone, PartialEq)]
pub(super) struct Ranked {
    level: Level,
    seconds: Range<u64>,
}

impl Ranked {
    pub(super) fn of(seconds: &Range<u64>) -> Self {
        let length = seconds.end - seconds.start;
        let fits = |level: &Level| level.span_seconds() * RANKED_SPANS_MIN <= length;
        let level = Level::ALL.into_iter().rfind(fits);
        Self::at(level.unwrap_or(Level::Second), seconds)
    }

    fn at(level: Level, seconds: &Range<u64>) -> Self {
        let width = level.span_seconds();
        // No span starts between the range's end and this one, so another end only ranks again.
        let end = seconds.end.next_multiple_of(width.min(RANKED_SECONDS_MAX));
        Self {
            level,
            seconds: seconds.start.next_multiple_of(width).min(end)..end,
        }
    }

    /// These over the next longer spans of the wall seconds `seconds`, none where the last are the
    /// longest or no longer one starts within, since they would rank nobody.
    fn longer(&self, seconds: &Range<u64>) -> Option<Self> {
        let longer = Self::at(coarser(self.level)?, seconds);
        (!longer.seconds.is_empty()).then_some(longer)
    }

    /// Whether these rank the range `before` ranked, that much later at most that a read of them
    /// finds almost every file as the last read left it.
    pub(super) fn goes_on_from(&self, before: &Self) -> bool {
        self.as_long_as(before)
            && self.seconds.end.abs_diff(before.seconds.end) <= RANKED_SECONDS_MAX
    }

    /// Whether both rank ranges of about one length, whose ends cut different parts of a span, or
    /// one of which a new recording made a minute longer.
    fn as_long_as(&self, other: &Self) -> bool {
        let length = |ranked: &Self| ranked.seconds.end - ranked.seconds.start;
        let span_seconds = self.level.max(other.level).span_seconds();
        length(self).abs_diff(length(other)) < 2 * span_seconds + RANKED_SECONDS_MAX
    }
}

impl LiveDashboard {
    /// Whether the graph `id` waits for a read that draws it, as one just scrolled into view does,
    /// for the one that tells whom it draws, or for the recording's second tick.
    pub(crate) fn board_awaits(&self, id: &str) -> bool {
        if self.files_begin() {
            return true;
        }
        self.files_chart_shown().is_some_and(|chart| {
            let mut splits = chart.graphs.splits();
            let split = splits.find(|(graph, _)| graph.id == id);
            let asks = split.filter(|(_, split)| split.question().is_some());
            let ranked = |split| chart.owners.asked.ranks(split);
            !chart.read_charts().shows(id)
                || asks.is_some_and(|split| chart.owners.awaited || !ranked(split))
        })
    }

    /// Whether the graphs that wait have waited long enough to say so.
    pub(crate) fn board_waits_long(&self) -> bool {
        let chart = self.files_chart_shown();
        chart.is_some_and(|chart| chart.work.long())
    }
}

impl Page {
    /// Has the graphs by App draw `app` alone, or those that lead each where it is none. Those that
    /// ask for themselves are ranked again, since they asked for whom they drew before.
    pub(super) fn board_single_out(&mut self, app: Option<&AppKeyed>) {
        if self.app_colors.board_singled() == app {
            return;
        }
        self.app_colors.board_single_out(app.cloned());
        self.owners = BoardOwners::default();
    }
}

impl FilesChart {
    /// The graphs whose owners a read of the charts at `level` takes. Seconds are kept for one
    /// set of questions, so once one of these graphs is in view a read of seconds takes all that
    /// stand on the page, and scrolling among them reads no second again. Of a long range it takes
    /// those in view.
    pub(super) fn board_owners_shown(&self, level: Level) -> Shown<'_> {
        let Some(drawn) = &self.read_shown else {
            return Shown::Drawn(&self.placed);
        };
        let shown = Shown::Drawn(drawn);
        if level == Level::Second && board_asks(&self.graphs, shown) {
            return Shown::DrawnAndPlaced(drawn, &self.placed);
        }
        shown
    }

    /// What a read of the charts at `level` asks for the graphs that ask for themselves, and for
    /// the table beside its Apps.
    pub(super) fn board_questions(&self, level: Level) -> Vec<Question> {
        let shown = self.board_owners_shown(level);
        let mut questions = self.table_listed.questions();
        let graphs = self.owners.asked.questions(&self.graphs, shown);
        for question in graphs {
            if !questions.contains(&question) {
                questions.push(question);
            }
        }
        questions
    }

    /// Forgets the owners ranked over a range of another length than the one to be read, `laid` as
    /// the page lays it up to `now_second`, since they say little of it.
    pub(super) fn board_owners_begin(&mut self, laid: Laid, now_second: u64) {
        let next = Ranked::of(&self.laid_seconds(laid, now_second));
        let ranked = self.owners.ranked.as_ref();
        if !ranked.is_some_and(|ranked| ranked.as_long_as(&next)) {
            self.owners = BoardOwners::default();
        }
    }

    /// Lets go of the owners' rows of the charts shown where `selection` asks at `now_second` for
    /// others, or for the same ones over mostly other seconds, since the read would otherwise hold
    /// them beside the rows that replace them. The charts keep what they drew, and a second picked
    /// before the read ends waits for it.
    pub(super) fn board_owners_let_go(&mut self, selection: &Selection, now_second: u64) {
        let shown = self.panels_seconds.clone();
        // An opened recording ends where it was read to, however long ago that was.
        let newest = match self.source() {
            SourceMode::Live => now_second,
            SourceMode::Recorded => shown.end.saturating_sub(1),
        };
        let next = self.laid_seconds(selection.laid, newest);
        let shared = next
            .end
            .min(shown.end)
            .saturating_sub(next.start.max(shown.start));
        let longest = (next.end - next.start).max(shown.end - shown.start);
        // Every dashboard draws from one catalogue of graphs and places its own.
        let same_charts = selection.graphs == self.graphs && selection.placed == self.placed;
        if same_charts && shared * 2 > longest {
            return;
        }

        if let Some(points) = Arc::get_mut(&mut self.page.points) {
            points.let_owners_go();
        }
        let finer = self.page.finer.points.as_mut();
        if let Some(points) = finer.and_then(Arc::get_mut) {
            points.let_owners_go();
        }
    }

    /// The seconds the charts laid against `laid` show where `newest` is the newest second.
    pub(super) fn laid_seconds(&self, laid: Laid, newest: u64) -> Range<u64> {
        match laid {
            Laid::Held(window) => window.first..window.first + window.span,
            Laid::Newest(range) => self.range_seconds(range, newest),
        }
    }

    /// Follows the owners of the graphs over the wall seconds `seconds` the charts were just read
    /// for. Whether the graphs now ask something else, so the charts are to be read again. In a
    /// window the board shows its other graphs before it ranks anyone, since ranking everyone over
    /// a long range takes a while.
    pub(super) fn board_owners_follow(&mut self, range: &PacedRange) -> Result<bool, FilesError> {
        let next = Ranked::of(&range.seconds);
        let level = self.points.level();
        let shown = self.board_owners_shown(level);
        let answered = self.owners.asked.answers(&self.graphs, shown);
        let came_to_rest =
            self.owners.pace == RangePace::Dragged && range.pace != RangePace::Dragged;
        if answered && !came_to_rest && self.owners.ranked.as_ref() == Some(&next) {
            self.owners.awaited = false;
            return Ok(false);
        }
        let ranks = !self.board_rankings_read(level).is_empty();
        if !answered && ranks && !self.owners.awaited && self.window.signal.is_some() {
            self.owners.ranked = Some(next);
            self.owners.awaited = true;
            return Ok(false);
        }

        let before = self.board_questions(level);
        let asked = self.board_owners_rank(range)?;
        self.owners = BoardOwners {
            asked,
            ranked: Some(next),
            pace: range.pace,
            awaited: false,
        };
        Ok(self.board_questions(level) != before)
    }

    /// What a read of the charts at `level` ranks for the graphs that ask for themselves.
    fn board_rankings_read(&self, level: Level) -> Vec<Question> {
        let shown = self.board_owners_shown(level);
        board_rankings(&self.graphs, shown, self.app_colors.board_singled())
    }

    /// Whom the graphs draw apart over `range`, ranked over longer spans where those that suit
    /// the range hold more owners than one read may.
    fn board_owners_rank(&mut self, range: &PacedRange) -> Result<BoardAsked, FilesError> {
        let seconds = &range.seconds;
        let questions = self.board_rankings_read(self.points.level());
        let (points, ranked) = if questions.is_empty() {
            (Points::new(&[]), seconds.clone())
        } else {
            let margin = reach_margin(seconds.end - seconds.start);
            let page = &mut self.page;
            let reader = page.readers.owners.get();
            read_ranked((&page.recording, reader), seconds, margin, &questions)?
        };
        let shown = self.board_owners_shown(self.points.level());
        let singled = self.app_colors.board_singled();
        let ranked = PacedRange {
            seconds: ranked,
            ..range.clone()
        };
        let ranked = (&points, &ranked, self.board_layer_seconds(seconds));
        let asked = &self.owners.asked;
        asked
            .ranked((&self.graphs, shown), ranked, singled)
            .map_err(FilesError::Read)
    }

    /// The least seconds a layer of a graph over `seconds` draws the mean of.
    pub(super) fn board_layer_seconds(&self, seconds: &Range<u64>) -> u64 {
        let length = (seconds.end - seconds.start).max(1);
        let span = board_span_seconds(length, self.read_width);
        let stride = self.board_finest(length).span_seconds();
        self.condense.layer_seconds(span, stride)
    }
}

/// Whom `questions` rank over `seconds`, and the wall seconds of the spans that rank them,
/// which are longer than those that suit the range where these hold more owners than one read
/// may. The points reach back over the spans of at least `margin` seconds before those.
pub(super) fn read_ranked(
    (recording, reader): (&Path, &mut Reader),
    seconds: &Range<u64>,
    margin: u64,
    questions: &[Question],
) -> Result<(Points, Range<u64>), FilesError> {
    let mut ranked = Ranked::of(seconds);
    for _ in Level::ALL {
        let questions = questions.iter().cloned();
        let mut points = questions.fold(Points::new(&[]), Points::asking);
        let margin = margin.next_multiple_of(ranked.level.span_seconds());
        let first = ranked.seconds.start.saturating_sub(margin);
        let read = reader.read_at(
            recording,
            first..ranked.seconds.end,
            ranked.level,
            &mut points,
        );
        let refused = match read {
            Ok(()) => return Ok((points, ranked.seconds)),
            Err(error) => error,
        };
        let longer = ranked.longer(seconds).filter(|_| refused == TOO_LARGE);
        ranked = longer.ok_or(FilesError::Read(refused))?;
    }
    unreachable!("no level is coarser than the last");
}

#[cfg(test)]
#[path = "live_board_owners_tests.rs"]
mod tests;
