//! What the rows of the minutes under a level's files answer, for the readings and owners no file
//! keeps sums of. Each file of a read keeps its answer as it keeps its sums, over the spans the
//! read draws, so the next read takes both from memory.
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Asked, DayListing, FileDecoder, Plan, Reader, SummarizedFile};
use crate::ReadError;
use crate::names::FileName;
use crate::read::apps::row_owners_bytes;
use crate::read::open_cache::{SharedBudget, charge};
use crate::read::{MINUTE_SECONDS, minute_seconds};

mod file_rows;
use file_rows::FileRows;

/// The threads a read adds up the rows of its minutes on at most. A minute of builds names over a
/// hundred thousand processes, which take each thread about 20 MB, and the app may hold 416 MiB
/// (docs/implementation-plan.md, Desktop memory). On an 18-core Mac, with every page opened first,
/// the app peaked at 403 to 422 MiB while six threads read a day of builds, and at 393 to 402
/// while five did, in 3.6 s.
const ROWS_THREADS_MAX: usize = 5;

/// A minute file whose rows count for file `file` of those a pass answers.
struct RowMinute {
    file: usize,
    name: FileName,
    wall_minute: u64,
}

impl SummarizedFile {
    /// The seconds of `plan` this file holds, in whole minutes, since a minute's rows are read
    /// together.
    fn rows_asked(&self, plan: &Plan) -> Range<u64> {
        let (asked, held) = (plan.seconds(), &self.spans.seconds);
        let start = asked
            .start
            .strict_sub(asked.start.strict_rem(MINUTE_SECONDS));
        let end = asked.end.next_multiple_of(MINUTE_SECONDS);
        start.max(held.start)..end.min(held.end)
    }

    /// Whether the rows this file's answer came from hold every second `plan` asks of it.
    pub(super) fn rows_reach(&self, plan: &Plan) -> bool {
        let (asked, read) = (self.rows_asked(plan), &self.spans.rows);
        read.start <= asked.start && asked.end <= read.end
    }

    /// The minute files whose rows this file adds up, as file `file` of a pass.
    fn row_minutes(&self, file: usize, seconds: &Range<u64>) -> Vec<RowMinute> {
        let sources = self.coverage.sources.iter().map(|&(source, _)| source);
        let own = matches!(self.name, FileName::Minute { .. }).then_some(self.name);
        own.into_iter()
            .chain(sources)
            .filter_map(|name| match name {
                FileName::Minute { wall_minute, .. } => Some(RowMinute {
                    file,
                    name,
                    wall_minute,
                }),
                _ => None,
            })
            .filter(|minute| seconds.contains(&minute_seconds(minute.wall_minute).start))
            .collect()
    }
}

impl Reader {
    /// Answers the questions of `asked` no file keeps sums for, over the part of `plan` each of
    /// `files` holds, from the rows of the minute files `listing` names, and charges `left` for
    /// what it adds. False where a minute file was gone when opened, so the day is to be listed
    /// again.
    pub(super) fn read_summaries_rows(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        asked: Asked<'_>,
        files: &mut [SummarizedFile],
        left: &mut usize,
    ) -> Result<bool, ReadError> {
        if asked.unsaved().next().is_none() {
            return Ok(true);
        }
        let mut minutes = Vec::new();
        let mut answers = Vec::new();
        for (place, file) in files.iter().enumerate() {
            // The caller charged what every file but a day's holds already, a kept answer or the
            // losses its sums count.
            if matches!(file.name, FileName::Day { .. }) {
                charge(left, row_owners_bytes(&file.spans.owners))?;
            }
            if file.rows_reach(plan) {
                continue;
            }
            let own = file.row_minutes(answers.len(), &file.rows_asked(plan));
            answers.push(FileRows::new(place, asked, own.len()));
            minutes.extend(own);
        }

        let pass = RowPass {
            listing,
            asked,
            files,
            answers: answers.into_iter().map(Mutex::new).collect(),
            kept: SharedBudget::new(*left),
            adding: SharedBudget::new(self.row_bytes_max),
            stopped: AtomicBool::new(false),
            opened: AtomicU64::new(0),
        };
        let threads = self.decode_threads.min(ROWS_THREADS_MAX);
        let read = self.files_decoded((minutes.len(), threads), |decoder, index| {
            pass.minute_read(decoder, &minutes[index])
        });
        self.files_read = (self.files_read).strict_add(pass.opened.load(Ordering::Relaxed));
        for (minute, read) in minutes.iter().zip(read?) {
            match read {
                Ok(()) => {}
                Err(error @ ReadError::Unreadable(io::ErrorKind::NotFound)) => {
                    self.untaken(error, minute.name, listing.last)?;
                    return Ok(false);
                }
                Err(error) => return Err(error),
            }
        }

        *left = pass.kept.left();
        let answers: Vec<FileRows> = (pass.answers.into_iter())
            .map(|answer| answer.into_inner().unwrap_or_else(PoisonError::into_inner))
            .collect();
        for answer in answers {
            assert_eq!(answer.minutes, 0);
            let file = &mut files[answer.place];
            file.spans.rows = file.rows_asked(plan);
            file.spans.incomplete |= answer.incomplete;
            file.spans.owners.reserve_exact(answer.kept.len());
            file.spans.owners.extend(answer.kept);
        }
        Ok(true)
    }
}

/// What the threads that read the minutes of one pass share.
struct RowPass<'a> {
    listing: &'a DayListing<'a>,
    asked: Asked<'a>,
    files: &'a [SummarizedFile],
    answers: Vec<Mutex<FileRows>>,
    /// Bounds the answers the read keeps.
    kept: SharedBudget,
    /// Bounds the answers whose minutes are not all in, which take several times the memory.
    adding: SharedBudget,
    /// Set by the first error, after which nothing the other threads read counts.
    stopped: AtomicBool,
    opened: AtomicU64,
}

impl RowPass<'_> {
    fn minute_read(&self, decoder: &mut FileDecoder, minute: &RowMinute) -> Result<(), ReadError> {
        if self.stopped.load(Ordering::Relaxed) {
            return Ok(());
        }
        let added = self.minute_read_add(decoder, minute);
        if added.is_err() {
            self.stopped.store(true, Ordering::Relaxed);
        }
        added
    }

    /// Adds the rows of `minute` to its file's answer, which the last of the file's minutes ends.
    fn minute_read_add(
        &self,
        decoder: &mut FileDecoder,
        minute: &RowMinute,
    ) -> Result<(), ReadError> {
        let file = &self.files[self.answer(minute).place];
        let read = self.listing.opened(&minute.name).and_then(|opened| {
            self.opened.fetch_add(1, Ordering::Relaxed);
            decoder.read_rows_spans(&opened, &minute.name, self.asked, file.spans.level)
        });
        let rows = match read {
            Ok(rows) => Some(rows),
            Err(ReadError::Refused) => None,
            Err(ReadError::Unreadable(io::ErrorKind::NotFound)) if self.listing.last => None,
            Err(error) => return Err(error),
        };

        let mut answer = self.answer(minute);
        if let Some(rows) = rows {
            answer.minute_add(self.asked, rows)?;
        } else {
            answer.minute_refused(file, minute.wall_minute);
        }
        let bytes = answer.adding_bytes();
        self.adding.charge(bytes.strict_sub(answer.bytes))?;
        answer.bytes = bytes;
        answer.minutes = answer.minutes.strict_sub(1);
        if answer.minutes == 0 {
            answer.finish(self.asked, &self.kept)?;
            self.adding.give_back(bytes);
        }
        Ok(())
    }

    /// The answer of the file `minute` counts for. A thread that panics holding it ends the read,
    /// so no answer it left half added is used.
    fn answer(&self, minute: &RowMinute) -> MutexGuard<'_, FileRows> {
        self.answers[minute.file]
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
