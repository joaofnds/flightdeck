//! The list of every process a board's table can show, which the charts' own read does not take. A
//! Mac runs hundreds of processes at once and thousands in a quarter of an hour, so a read of
//! seconds that took them all would pass what one may keep, and leave the charts longer spans.
use std::ops::Range;

use recording_files::read::{Points, ReadingName};

use super::board_owners::{Ranked, TOO_LARGE};
use super::{ChosenBy, FilesChart, FilesError, shown_name};
use crate::live_projection::{BoardTable, TableList};

/// Every process over the range and at the second the user holds, none where the table lists
/// others or no read has brought them. The pointer moves on before a read of every process ends,
/// so the list stays as it is under it.
#[derive(Clone, Default, PartialEq)]
pub(super) struct BoardProcesses {
    range: Option<(Ranked, Listed)>,
    second: Option<(Held, Listed)>,
}

/// What a read of every process brought. One that would keep more than it may brings none, and the
/// charts beside the list stay as they are.
#[derive(Clone, PartialEq)]
enum Listed {
    Table(BoardTable),
    TooMany,
}

impl Listed {
    fn of(read: Result<BoardTable, FilesError>) -> Result<Self, FilesError> {
        match read {
            Ok(table) => Ok(Self::Table(table)),
            Err(FilesError::Read(refused)) if refused == TOO_LARGE => Ok(Self::TooMany),
            Err(error) => Err(error),
        }
    }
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
        match self.listed(held)? {
            Listed::Table(table) => Some(table),
            Listed::TooMany => None,
        }
    }

    /// Whether more ran there than one read may keep.
    pub(super) fn too_many(&self, held: bool) -> bool {
        self.listed(held) == Some(&Listed::TooMany)
    }

    fn listed(&self, held: bool) -> Option<&Listed> {
        let second = self.second.as_ref().filter(|_| held);
        let range = self.range.as_ref().map(|(_, listed)| listed);
        second.map(|(_, listed)| listed).or(range)
    }
}

impl FilesChart {
    /// Every process over the wall seconds `shown` the charts were just read for, of a recording
    /// that reads no further than `end`, and at the second held, those last read where they still
    /// serve.
    pub(super) fn read_processes(
        &mut self,
        (shown, end): (&Range<u64>, u64),
    ) -> Result<BoardProcesses, FilesError> {
        if self.table_listed.list != TableList::Processes {
            return Ok(BoardProcesses::default());
        }

        let next = Ranked::of(shown);
        let last = self.board.processes.range.take();
        let range = match last.filter(|(ranked, _)| *ranked == next) {
            Some(last) => last,
            None => (next, Listed::of(self.read_processes_range((shown, end)))?),
        };
        Ok(BoardProcesses {
            range: Some(range),
            second: self.read_processes_second()?,
        })
    }

    fn read_processes_range(
        &mut self,
        (shown, end): (&Range<u64>, u64),
    ) -> Result<BoardTable, FilesError> {
        let questions: Vec<_> = TableList::Processes.question().into_iter().collect();
        let (points, seconds) = self.read_ranked(shown, 0, &questions)?;
        // The span that is still filling ends past the newest second.
        let seconds = seconds.start..seconds.end.min(end).max(seconds.start);
        let span = (seconds != *shown).then_some(&seconds);
        let colors = &self.app_colors;
        colors
            .process_table(&points, span)
            .map_err(FilesError::Read)
    }

    /// Every process at the second held, none where none is.
    fn read_processes_second(&mut self) -> Result<Option<(Held, Listed)>, FilesError> {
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

        let listed = Listed::of(self.read_processes_held(&held))?;
        Ok(Some((held, listed)))
    }

    fn read_processes_held(&mut self, held: &Held) -> Result<BoardTable, FilesError> {
        let second = held.second;
        let questions = TableList::Processes.question_at(second).into_iter();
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
        let colors = &self.app_colors;
        colors
            .process_table_at(&points, (second, name))
            .map_err(FilesError::Read)
    }
}

#[cfg(test)]
#[path = "live_board_processes_tests.rs"]
mod tests;
