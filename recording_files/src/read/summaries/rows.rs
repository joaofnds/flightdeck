//! What the rows of the minutes under a level's files answer, for the readings and owners no file
//! keeps sums of. Each file of a read keeps its answer as it keeps its sums, over the spans the
//! read draws, so the next read takes both from memory.
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{Asked, DayListing, FileDecoder, FileOwners, Plan, Reader, SummarizedFile};
use crate::ReadError;
use crate::names::FileName;
use crate::read::apps::row_owners_bytes;
use crate::read::open_cache::{SharedBudget, charge};
use crate::read::question::Question;
use crate::read::{MINUTE_SECONDS, minute_seconds};

mod file_rows;
use file_rows::FileRows;

/// The threads a read adds up the rows of its minutes on at most. A minute of builds names over a
/// hundred thousand processes, which take each thread about 20 MB, and the app may hold 416 MiB
/// (docs/implementation-plan.md, Desktop memory). On an 18-core Mac, with every page opened first,
/// the app peaked at 403 to 422 MiB while six threads read a day of builds, and at 393 to 402
/// while five did, in 3.6 s.
const ROWS_THREADS_MAX: usize = 5;
/// The threads of a read about one process alone, whose minutes name few owners. Following a
/// process over the same day took 1.3 to 2.1 s on five threads and 0.8 to 1.5 s on eight, where the
/// app peaked at 389 to 393 MiB. Twelve were little faster, and once peaked at 423.
const ONE_PROCESS_THREADS_MAX: usize = 8;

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

    /// What the rows of this file answer of `question`, none where it was not asked or where they
    /// lost more than the sums of `file`, a later read of the same file, did.
    fn rows_answer(&self, question: &Question, file: &Self) -> Option<Vec<Arc<FileOwners>>> {
        if !(self.spans.questions.iter()).any(|asked| **asked == *question) {
            return None;
        }
        let lost = self.owners_of(question).filter_map(|owners| owners.lost());
        if !lost.eq((file.owners_of(question)).filter_map(|owners| owners.lost())) {
            return None;
        }
        let owners = self.owners_of(question);
        Some(
            owners
                .filter(|owners| owners.lost().is_none())
                .cloned()
                .collect(),
        )
    }

    fn owners_of(&self, question: &Question) -> impl Iterator<Item = &Arc<FileOwners>> {
        (self.spans.owners.iter()).filter(move |owners| owners.answers(question))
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

    /// The wall minutes of `plan` this file was made from whose rows `listing` no longer holds.
    pub(super) fn rows_let_go(&self, plan: &Plan, listing: &DayListing<'_>) -> Vec<u64> {
        let minutes = self.row_minutes(0, &self.rows_asked(plan)).into_iter();
        minutes
            .filter(|minute| !listing.inodes.contains_key(&minute.name))
            .map(|minute| minute.wall_minute)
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
        let (minutes, answers) =
            self.read_summaries_rows_unread((listing, plan), asked, files, left)?;
        if minutes.is_empty() {
            return Ok(true);
        }
        let one_process =
            (answers.iter().flat_map(FileRows::questions)).all(|question| question.pid().is_some());
        let threads_max = if one_process {
            ONE_PROCESS_THREADS_MAX
        } else {
            ROWS_THREADS_MAX
        };
        let threads = self.decode_threads.min(threads_max);

        let pass = RowPass {
            listing,
            files,
            answers: answers.into_iter().map(Mutex::new).collect(),
            kept: SharedBudget::new(*left),
            adding: SharedBudget::new(self.row_bytes_max),
            stopped: AtomicBool::new(false),
            opened: AtomicU64::new(0),
        };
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
            file.spans.incomplete |= answer.incomplete;
            file.spans.owners.reserve_exact(answer.kept.len());
            file.spans.owners.extend(answer.kept);
        }
        Ok(true)
    }

    /// Gives each of `files` what the last read kept of it, charged to `left`, and returns the
    /// minutes whose rows are still to read and the answers they add up to.
    fn read_summaries_rows_unread(
        &self,
        (listing, plan): (&DayListing<'_>, &Plan),
        asked: Asked<'_>,
        files: &mut [SummarizedFile],
        left: &mut usize,
    ) -> Result<(Vec<RowMinute>, Vec<FileRows>), ReadError> {
        let mut minutes = Vec::new();
        let mut answers = Vec::new();
        for (place, file) in files.iter_mut().enumerate() {
            // The caller charged what every file but a day's holds already, a kept answer or the
            // losses its sums count.
            if matches!(file.name, FileName::Day { .. }) {
                charge(left, row_owners_bytes(&file.spans.owners))?;
            }
            if file.rows_reach(plan) {
                continue;
            }
            let questions = self.read_summaries_rows_kept((listing, plan), asked, file, left)?;
            file.spans.rows = file.rows_asked(plan);
            if questions.is_empty() {
                continue;
            }
            let own = file.row_minutes(answers.len(), &file.spans.rows);
            // The Mac can have slept through all that the plan asks of an hour it recorded.
            if own.is_empty() {
                continue;
            }
            answers.push(FileRows::new(place, &questions, own.len()));
            minutes.extend(own);
        }
        Ok((minutes, answers))
    }

    /// Gives `file` the answers the last read kept of the same file to the questions of `asked`
    /// only rows answer, charges `left` for them, and returns the questions still to answer.
    /// Following one process over a day would otherwise list the day's processes again, and so
    /// would letting go of it.
    fn read_summaries_rows_kept(
        &self,
        (listing, plan): (&DayListing<'_>, &Plan),
        asked: Asked<'_>,
        file: &mut SummarizedFile,
        left: &mut usize,
    ) -> Result<Vec<Arc<Question>>, ReadError> {
        let kept = (self.summarized.iter()).find(|kept| {
            kept.spans.level == file.spans.level
                && kept.spans.incomplete == file.spans.incomplete
                && kept.stands(listing, plan, file.name)
                && kept.coverage.sources == file.coverage.sources
                && kept.rows_reach(plan)
        });
        let mut questions = Vec::new();
        for question in asked.unsaved() {
            let Some(answer) = kept.and_then(|kept| kept.rows_answer(question, file)) else {
                questions.push(Arc::clone(question));
                continue;
            };
            charge(left, row_owners_bytes(&answer))?;
            charge(left, size_of::<Arc<FileOwners>>().strict_mul(answer.len()))?;
            file.spans.owners.extend(answer);
        }
        Ok(questions)
    }
}

/// What the threads that read the minutes of one pass share.
struct RowPass<'a> {
    listing: &'a DayListing<'a>,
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
        let (place, questions) = {
            let answer = self.answer(minute);
            (
                answer.place,
                answer.questions().cloned().collect::<Vec<_>>(),
            )
        };
        let file = &self.files[place];
        let asked = Asked {
            lines: &[],
            questions: &questions,
        };
        // An hour outlives the minutes it was made from, and no listing brings those back.
        let listed = self.listing.inodes.contains_key(&minute.name);
        let read = listed.then(|| {
            let opened = self.listing.opened(&minute.name)?;
            self.opened.fetch_add(1, Ordering::Relaxed);
            decoder.read_rows_spans(&opened, &minute.name, asked, file.spans.level)
        });
        let rows = match read.unwrap_or(Err(ReadError::Refused)) {
            Ok(rows) => Some(rows),
            Err(ReadError::Refused) => None,
            Err(ReadError::Unreadable(io::ErrorKind::NotFound)) if self.listing.last => None,
            Err(error) => return Err(error),
        };

        let mut answer = self.answer(minute);
        if let Some(rows) = rows {
            answer.minute_add(rows)?;
        } else {
            answer.minute_refused(file, minute.wall_minute);
        }
        let bytes = answer.adding_bytes();
        self.adding.charge(bytes.strict_sub(answer.bytes))?;
        answer.bytes = bytes;
        answer.minutes = answer.minutes.strict_sub(1);
        if answer.minutes == 0 {
            answer.finish(&self.kept)?;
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
