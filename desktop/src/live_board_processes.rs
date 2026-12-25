//! The list of every process a board's table can show, which the charts' own read does not take. A
//! Mac runs hundreds of processes at once and thousands in a quarter of an hour, so a read of
//! seconds that took them all would pass what one may keep, and leave the charts longer spans.
use std::ops::Range;

use recording_files::read::{Points, ReadingName};

use super::board_owners::Ranked;
use super::{ChosenBy, FilesChart, FilesError, shown_name};
use crate::live_projection::{BoardTable, TableList};

/// Every process over the range and at the second the user holds, none where the table lists
/// others or no read has brought them. The pointer moves on before a read of every process ends,
/// so the list stays as it is under it.
#[derive(Clone, Default, PartialEq)]
pub(super) struct BoardProcesses {
    range: Option<(Ranked, BoardTable)>,
    second: Option<(Held, BoardTable)>,
}

/// The second the user holds, with the reading of it the hold names.
#[derive(Clone, PartialEq)]
struct Held {
    second: u64,
    name: Option<ReadingName>,
}

impl BoardProcesses {
    /// The table of the range, or that of the second held where the page is `held`.
    pub(super) fn table(&self, held: bool) -> Option<&BoardTable> {
        let second = self.second.as_ref().filter(|_| held);
        let range = self.range.as_ref().map(|(_, table)| table);
        second.map(|(_, table)| table).or(range)
    }
}

impl FilesChart {
    /// Every process over the wall seconds `shown` the charts were just read for, and at the
    /// second held, those last read where they still serve.
    pub(super) fn read_processes(
        &mut self,
        shown: &Range<u64>,
    ) -> Result<BoardProcesses, FilesError> {
        if self.table_listed.list != TableList::Processes {
            return Ok(BoardProcesses::default());
        }

        let next = Ranked::of(shown);
        let last = self.board.processes.range.take();
        let range = match last.filter(|(ranked, _)| *ranked == next) {
            Some(last) => last,
            None => (next, self.read_processes_range(shown)?),
        };
        Ok(BoardProcesses {
            range: Some(range),
            second: self.read_processes_second()?,
        })
    }

    fn read_processes_range(&mut self, shown: &Range<u64>) -> Result<BoardTable, FilesError> {
        let questions: Vec<_> = TableList::Processes.question().into_iter().collect();
        let (points, seconds) = self.read_ranked(shown, &questions)?;
        // The span that is still filling ends past the newest second.
        let seconds = seconds.start..seconds.end.min(shown.end);
        let colors = &self.app_colors;
        colors
            .process_table(&points, &seconds)
            .map_err(FilesError::Read)
    }

    /// Every process at the second held, none where none is.
    fn read_processes_second(&mut self) -> Result<Option<(Held, BoardTable)>, FilesError> {
        let last = self.board.processes.second.take();
        if self.read_by == ChosenBy::Pointer {
            return Ok(last);
        }
        let Some(second) = self.read_second else {
            return Ok(None);
        };
        let held = Held {
            second,
            name: self.read_name,
        };
        if let Some(last) = last
            && last.0 == held
        {
            return Ok(Some(last));
        }

        let questions = TableList::Processes.question().into_iter();
        let mut points = questions.fold(Points::new(&[]), Points::asking);
        let page = &mut self.page;
        let reader = page.owners_reader.get();
        let seconds = second..second + 1;
        let read = match held.name {
            Some(name) => reader.read_run_seconds(&page.recording, seconds, name.run, &mut points),
            None => reader.read_seconds(&page.recording, seconds, &mut points),
        };
        read.map_err(FilesError::Read)?;
        let name = shown_name(&points, Some(second), held.name);
        let table = self
            .app_colors
            .process_table_at(&points, (second, name))
            .map_err(FilesError::Read)?;
        Ok(Some((held, table)))
    }
}
