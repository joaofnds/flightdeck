//! The processes under the rows opened in a board's table. Only the minutes of a range name its
//! processes, so a read of a day that takes them lasts several times one of the graphs alone.
use std::collections::BTreeMap;

use recording_files::level::Level;
use recording_files::read::{By, Question};

use super::board_owners::Ranked;
use super::{Depth, FilesChart, Laid};
use crate::live_projection::{BoardApp, BoardTable, Opened};

/// What the reads of a page leave of those processes to one that follows, so that the graphs of a
/// range come first.
#[derive(Clone, Default)]
pub(super) struct BoardOpened {
    /// The range the last read in full was of, none where the next one has to bring the graphs of
    /// its range before any of them.
    range: Option<(Laid, Ranked)>,
    /// The processes under each row, which stay in the table until those of another range come.
    read: BTreeMap<Opened, Vec<BoardApp>>,
    /// The rows whose processes that read left out.
    awaited: Vec<Opened>,
}

impl BoardOpened {
    /// Whether the processes under a row are still to read.
    pub(super) fn awaits(&self) -> bool {
        !self.awaited.is_empty()
    }

    /// Whether the next read of the same range brings them.
    pub(super) fn awaits_next(&self) -> bool {
        self.awaits() && self.range.is_some()
    }

    /// Has the next read bring the graphs before the processes that were still to read.
    pub(super) fn await_none(&mut self) {
        self.range = None;
    }

    /// Whether the last read was of this range too, or of one that ended a moment before it.
    fn stands(&self, laid: Laid, next: &Ranked) -> bool {
        let range = self.range.as_ref();
        range.is_some_and(|(before, ranked)| *before == laid || next.goes_on_from(ranked))
    }
}

impl FilesChart {
    /// Decides which opened rows the read of the charts, `laid` as the page lays them up to
    /// `now_second`, leaves to one that follows: those of a range the user moved to, and one
    /// opened since. A range of seconds decodes the same files for its graphs, so it takes them
    /// all. A read that follows ends as soon as the page asks for something else.
    pub(super) fn board_opened_begin(&mut self, laid: Laid, now_second: u64) {
        let rows = self.table_listed.opened_shown();
        let rows = rows.filter(|row| row.by() == By::Process).cloned();
        let mut rows: Vec<Opened> = rows.collect();
        let seconds = self.laid_seconds(laid, now_second);
        let next = Ranked::of(&seconds);
        let glance = self.depth == Depth::Glance;
        let stands = self.opened.stands(laid, &next);
        let follows = self.window.list_owner.clone();
        let awaited = match follows {
            // Nothing follows the read of a page no window shows.
            None => Vec::new(),
            Some(_)
                if self.range_level(seconds.end - seconds.start, now_second) == Level::Second =>
            {
                Vec::new()
            }
            // A page read ahead leaves them to the press.
            Some(follows) if glance || !stands || follows.strong_count() == 0 => rows,
            Some(follows) if self.opened.awaits() => {
                self.page.readers.levels.owned_by(&follows);
                Vec::new()
            }
            Some(_) => {
                rows.retain(|row| !self.opened.read.contains_key(row));
                rows
            }
        };

        let opened = &mut self.page.opened;
        opened.range = (!glance).then_some((laid, next));
        opened.awaited = awaited;
    }

    /// What a read of the charts at `level` asks, without the processes it leaves out.
    pub(super) fn board_questions_begun(&self, level: Level) -> Vec<Question> {
        let mut questions = self.board_questions(level);
        let awaited: Vec<Question> = self.opened.awaited.iter().map(Opened::question).collect();
        questions.retain(|question| !awaited.contains(question));
        questions
    }

    /// Has `table`, that of the range just read, list the processes of the range before under the
    /// rows whose own are still to read, and keeps those it has.
    pub(super) fn board_opened_keep(&mut self, table: Option<&mut BoardTable>) {
        let Some(table) = table else {
            return;
        };
        let opened = &mut self.page.opened;
        for (row, processes) in &opened.read {
            if opened.awaited.contains(row) {
                table.opened.insert(row.clone(), processes.clone());
            }
        }
        let read = table
            .opened
            .iter()
            .filter(|(row, _)| row.by() == By::Process);
        opened.read = read
            .map(|(row, processes)| (row.clone(), processes.clone()))
            .collect();
    }
}
