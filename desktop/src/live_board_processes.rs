//! The list of every process a board's table can show, which the charts' own read does not take. A
//! Mac runs hundreds of processes at once and thousands in a quarter of an hour, so a read of
//! seconds that took them all would pass what one may keep, and leave the charts longer spans.
use std::ops::Range;

use recording_files::ReadError;
use recording_files::read::{Points, ReadingName};

use super::board_owners::{Ranked, TOO_LARGE, read_ranked};
use super::{ChosenBy, FilesChart, FilesError, shown_name};
use crate::live_let_go::PROCESSES_LET_GO;
use crate::live_projection::{BoardTable, TableList};

/// What a read nobody waits for ends with.
pub(super) const LET_GO: FilesError =
    FilesError::Read(ReadError::Unreadable(std::io::ErrorKind::Interrupted));

/// Every process over the range and at the second the user holds, none where the table lists
/// others or no read has brought them. The pointer moves on before a read of every process ends,
/// so the list stays as it is under it.
#[derive(Clone, Default, PartialEq)]
pub(super) struct BoardProcesses {
    /// The range a read of its own is to list, while the page lists the one before.
    awaited: Option<Ranked>,
    range: Option<(Ranked, Listed)>,
    second: Option<(Held, Listed)>,
}

/// What a read of every process brought.
#[derive(Clone, PartialEq)]
enum Listed {
    Table(BoardTable),
    Unlisted(ProcessesUnlisted),
}

/// Why the page lists no process, while the charts beside the list stay as they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProcessesUnlisted {
    /// More ran than one read may keep.
    TooMany,
    /// The recording let go of the processes there, which it keeps for a day.
    LetGo,
}

impl ProcessesUnlisted {
    pub(crate) fn words(self) -> &'static str {
        match self {
            Self::TooMany => "Too many processes ran here to list. Try a shorter range.",
            Self::LetGo => PROCESSES_LET_GO,
        }
    }
}

impl Listed {
    fn of(read: Result<BoardTable, FilesError>) -> Result<Self, FilesError> {
        match read {
            Ok(table) => Ok(Self::Table(table)),
            Err(FilesError::Read(refused)) if refused == TOO_LARGE => {
                Ok(Self::Unlisted(ProcessesUnlisted::TooMany))
            }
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
    /// Whether the range is still to list.
    pub(super) fn awaits(&self) -> bool {
        self.awaited.is_some()
    }

    /// Has the next read bring the charts before it lists the range that was still to list.
    pub(super) fn await_none(&mut self) {
        self.awaited = None;
    }

    /// Whether the range is still to list, and there are no rows of another to show until it is.
    pub(super) fn awaits_first(&self) -> bool {
        self.awaits() && self.range.is_none()
    }

    /// The table of the range, or that of the second held where the page is `held`.
    pub(super) fn table(&self, held: bool) -> Option<&BoardTable> {
        match self.listed(held)? {
            Listed::Table(table) => Some(table),
            Listed::Unlisted(_) => None,
        }
    }

    /// Why no process is listed there, none where some are or no read has brought them.
    pub(super) fn unlisted(&self, held: bool) -> Option<ProcessesUnlisted> {
        match self.listed(held)? {
            Listed::Table(_) => None,
            Listed::Unlisted(why) => Some(*why),
        }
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
    /// serve. Listing a day takes seconds, so the processes of a range the user moved to wait for a
    /// read of their own, and the charts come first.
    pub(super) fn read_processes(
        &mut self,
        (shown, end): (&Range<u64>, u64),
    ) -> Result<BoardProcesses, FilesError> {
        if self.table_listed.list != TableList::Processes {
            return Ok(BoardProcesses::default());
        }

        let next = Ranked::of(shown);
        let last = self.board.processes.range.take();
        let awaited = self.board.processes.awaited.take();
        if last.as_ref().is_some_and(|(ranked, _)| *ranked == next) {
            return self.read_processes_beside(None, last);
        }
        let begun = awaited.as_ref().or(last.as_ref().map(|(ranked, _)| ranked));
        let follows = begun.is_some_and(|begun| next.goes_on_from(begun));
        if !follows && self.window.list_owner.is_some() {
            return self.read_processes_beside(Some(next), last);
        }

        match self.read_processes_range((shown, end)) {
            Ok(listed) => self.read_processes_beside(None, Some((next, listed))),
            Err(LET_GO) => self.read_processes_beside(Some(next), last),
            Err(error) => Err(error),
        }
    }

    /// The list `range` with that of the second held, where the processes of `awaited` are still to
    /// list.
    fn read_processes_beside(
        &mut self,
        awaited: Option<Ranked>,
        range: Option<(Ranked, Listed)>,
    ) -> Result<BoardProcesses, FilesError> {
        Ok(BoardProcesses {
            awaited,
            range,
            second: self.read_processes_second()?,
        })
    }

    fn read_processes_range(
        &mut self,
        (shown, end): (&Range<u64>, u64),
    ) -> Result<Listed, FilesError> {
        let questions: Vec<_> = TableList::Processes.question().into_iter().collect();
        let page = &mut self.page;
        if let Some(owner) = &self.window.list_owner {
            page.readers.list.owned_by(owner.clone());
        }
        let files = (page.recording.as_path(), page.readers.list.get());
        let (points, seconds) = match read_ranked(files, shown, 0, &questions) {
            Ok(read) => read,
            Err(error) => return Listed::of(Err(error)),
        };
        // The span that is still filling ends past the newest second, and the first hours may have
        // let their processes go.
        let end = seconds.end.min(end).max(seconds.start);
        let first = points.let_go_until(&seconds).unwrap_or(seconds.start);
        if first >= end && end > seconds.start {
            return Ok(Listed::Unlisted(ProcessesUnlisted::LetGo));
        }
        let seconds = first..end;
        let span = (seconds != *shown).then_some(&seconds);
        let table = self.app_colors.process_table(&points, span);
        Listed::of(table.map_err(FilesError::Read))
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

        let listed = self.read_processes_held(&held)?;
        Ok(Some((held, listed)))
    }

    fn read_processes_held(&mut self, held: &Held) -> Result<Listed, FilesError> {
        let second = held.second;
        let questions = TableList::Processes.question_at(second).into_iter();
        let mut points = questions.fold(Points::new(&[]), Points::asking);
        let page = &mut self.page;
        let reader = page.readers.owners.get();
        let seconds = second..second + 1;
        let read = match held.name {
            Some(name) => {
                reader.read_run_seconds(&page.recording, seconds.clone(), name.run, &mut points)
            }
            None => reader.read_seconds(&page.recording, seconds.clone(), &mut points),
        };
        if let Err(error) = read {
            return Listed::of(Err(FilesError::Read(error)));
        }
        if points.count() == 0 && points.let_go_until(&seconds).is_some() {
            return Ok(Listed::Unlisted(ProcessesUnlisted::LetGo));
        }
        let name = shown_name(&points, Some(second), held.name);
        let table = self.app_colors.process_table_at(&points, (second, name));
        Listed::of(table.map_err(FilesError::Read))
    }
}

#[cfg(test)]
#[path = "live_board_processes_tests.rs"]
mod tests;
