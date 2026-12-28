//! The acquisition thread's part: it appends each second to the open file of its minute, and
//! opens a new file, with the next part, when the minute changes, when the wall clock goes back
//! to an earlier second, and when a file's bound is reached (docs/recording-format.md, The open
//! file and Two ticks in one wall second).
use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use model::programs::Program;

use super::reserve::ReservedWrite;
use super::{OPEN_ENTRIES_MAX, Recording, Run, Shared};
use crate::bounds::FACTS_BYTES_MAX;
use crate::directory::{Directory, Listing, Synced, file_sync};
use crate::facts::facts_decode;
use crate::names::open_name;
use crate::open_file::{Appended, OpenFileWriter, OpenHeader, Programs};
use crate::retention::NANOSECONDS_PER_SECOND;
use crate::second::Second;

#[cfg(test)]
mod checkpoint_tests;
#[cfg(test)]
mod space_tests;

/// What every open file's header carries besides who the run is.
#[derive(Clone, Copy, Debug)]
pub struct AppenderStart<'facts> {
    /// The retention clock less the continuous clock as the run starts.
    pub retention_offset_ns: i64,
    pub facts: &'facts [u8],
}

/// The file the appender appends to.
struct Current {
    file: File,
    wall_minute: u64,
    part: u32,
    wall_second_last: u64,
    overflow: bool,
}

/// What an append did with its second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Written,
    /// The disk is full, so the second is a gap, and the recording is paused until an append
    /// a minute later finds room.
    Paused,
    /// The sealer could not verify or create the reserve for another reason.
    ReserveUnavailable,
    /// There is no slot left for another recoverable part and a temporary seal.
    Backlog,
    /// A write failed for another reason, so the second is a gap, and the next second is
    /// appended where the last whole one ended. Where the file could not be taken back to its
    /// last whole second, `cleanup` says why, and the next second opens a new file.
    Gap {
        error: io::ErrorKind,
        cleanup: Option<io::ErrorKind>,
    },
}

/// The run and boot were known at acquisition. A tick has a file part only after
/// the append succeeds, including any rollover needed to fit the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppendPosition {
    pub boot: u128,
    pub run: [u8; 16],
    pub part: Option<u32>,
    pub tick: u64,
}

/// Appends a run's seconds to its open files, through a writer taken at start.
pub struct Appender {
    open: Directory,
    listing: Listing,
    run: [u8; 16],
    boot: u128,
    retention_offset_ns: i64,
    facts: Vec<u8>,
    writer: OpenFileWriter,
    current: Option<Current>,
    next_part: u32,
    shared: Arc<Shared>,
    /// The wall minute of the first refused tick and the reason for the pause.
    paused_at: Option<(u64, Outcome)>,
    /// The tick number of the run's last second written.
    tick_last: Option<u64>,
}

impl Appender {
    /// An appender for `run`, the run its sealer seals, over `recording`'s `open/`.
    ///
    /// # Panics
    ///
    /// Where `start`'s facts are not facts the facts encoder wrote, since a seal refuses a
    /// minute whose facts fail their checks, so none of the run's minutes would seal.
    pub fn new(recording: &Recording, run: Run, start: &AppenderStart<'_>) -> io::Result<Self> {
        let Run {
            identity: run,
            boot,
            shared,
        } = run;
        assert!(start.facts.len() <= FACTS_BYTES_MAX);
        assert!(facts_decode(start.facts).is_ok());
        let mut facts = Vec::with_capacity(FACTS_BYTES_MAX);
        facts.extend_from_slice(start.facts);
        Ok(Self {
            open: recording.open_directory().duplicate()?,
            listing: Listing::new(),
            run,
            boot,
            retention_offset_ns: start.retention_offset_ns,
            facts,
            writer: OpenFileWriter::new(),
            current: None,
            next_part: 0,
            shared,
            paused_at: None,
            tick_last: None,
        })
    }

    /// Called immediately after an append. A gap can leave an earlier part open.
    #[must_use]
    pub fn position(&self, tick: u64) -> AppendPosition {
        AppendPosition {
            boot: self.boot,
            run: self.run,
            part: self
                .current
                .as_ref()
                .filter(|_| self.tick_last == Some(tick))
                .map(|current| current.part),
            tick,
        }
    }

    /// Pin exactly the part that received this overflow. The event worker
    /// syncs the handles off the sampling thread before it publishes pages.
    /// End this part here so its overflow precedes every later sample.
    pub fn event_sample(&mut self, tick: u64) -> io::Result<File> {
        if self.tick_last != Some(tick) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let current = self.current.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        let file = current.file.try_clone()?;
        self.shared.queue_events(current.part);
        current.overflow = true;
        Ok(file)
    }

    /// Whether the recording is waiting for storage or for a backlog to clear.
    #[must_use]
    pub fn paused(&self) -> bool {
        self.paused_at.is_some()
    }

    /// Appends `second`, whose processes name their programs by the run's dictionary entries,
    /// which `programs` gives. A failed write leaves the file at its last whole second, and
    /// costs that second alone.
    pub fn append<'names>(
        &mut self,
        second: &Second,
        programs: impl Fn(u32) -> Program<'names>,
    ) -> Outcome {
        self.append_from(second, &programs)
    }

    /// Append from a dictionary that lends one name at a time.
    pub fn append_from(&mut self, second: &Second, programs: &impl Programs) -> Outcome {
        // A run numbers its ticks in order, and a reader refuses a file whose tick numbers do
        // not increase, so a second out of order would cost every second after it.
        if let Some(last) = self.tick_last {
            assert!(second.tick.tick > last);
        }
        let wall_second = second.tick.wall_ns / NANOSECONDS_PER_SECOND;
        let wall_minute = wall_second / 60;
        if let Some((paused_at, reason)) = self.paused_at {
            // A paused recording tries again once a minute.
            if wall_minute == paused_at {
                return reason;
            }
        }
        if let Some(reason) = self.shared.reserve.pause() {
            return self.pause(wall_minute, reason);
        }
        let new_file = match &self.current {
            None => true,
            Some(current) => {
                current.overflow
                    || current.wall_minute != wall_minute
                    || wall_second < current.wall_second_last
            }
        };
        if new_file && let Err(outcome) = self.open_next(wall_minute) {
            return outcome;
        }
        let appended = self.append_written(second, programs);
        let appended = match appended {
            Ok(Appended::NewPartNeeded) => {
                if let Err(outcome) = self.open_next(wall_minute) {
                    return outcome;
                }
                self.append_written(second, programs)
            }
            other => other,
        };
        match appended {
            Ok(Appended::Written) => {
                if let Some(current) = &mut self.current {
                    current.wall_second_last = wall_second;
                }
                self.tick_last = Some(second.tick.tick);
                self.paused_at = None;
                Outcome::Written
            }
            Ok(Appended::NewPartNeeded) => unreachable!("a new file takes any second"),
            Err(error) => {
                // The writer is as it was before the second, and the file goes back to it.
                let whole_length = self.writer.whole_length();
                let rewound = match &mut self.current {
                    Some(current) => rewind(&mut current.file, whole_length),
                    None => unreachable!("a file is open after an append"),
                };
                let cleanup = rewound.err().map(|cleanup| cleanup.kind());
                if cleanup.is_some() {
                    // A file that may hold a torn record takes no further second, and recovery
                    // stops at the tear, so the next second opens a new part.
                    self.close();
                }
                self.failed(error.kind(), cleanup, wall_minute)
            }
        }
    }

    /// Ends the run: closes the current file and tells the sealer the run has ended, after
    /// which its passes seal no more and its stop's pass seals the file closed last.
    pub fn end(&mut self) {
        self.close();
        self.shared.ended.store(true, Ordering::Release);
    }

    /// Closes the current file, so the sealer may seal it.
    pub fn close(&mut self) {
        if let Some(current) = self.current.take() {
            drop(current.file);
            self.shared
                .closed_below
                .store(current.part.strict_add(1), Ordering::Release);
            self.shared
                .current_minute
                .store(u64::MAX, Ordering::Release);
        }
    }

    fn append_written(
        &mut self,
        second: &Second,
        programs: &impl Programs,
    ) -> io::Result<Appended> {
        let Some(current) = &mut self.current else {
            unreachable!("a file is open before an append");
        };
        let mut output = ReservedWrite {
            file: &mut current.file,
            length: self.writer.whole_length(),
            reserve: &self.shared.reserve,
        };
        self.writer.append_from(second, programs, &mut output)
    }

    /// Leave room in the reader's listing for this part and the one temporary
    /// file a seal or build can create. Count every name, including prior runs.
    fn open_next(&mut self, wall_minute: u64) -> Result<(), Outcome> {
        self.close();
        let listed = self
            .listing
            .list(&self.open, OPEN_ENTRIES_MAX - 2, |_| {})
            .map_err(|error| self.failed(error.kind(), None, wall_minute))?;
        if listed.past_bound {
            return Err(self.pause(wall_minute, Outcome::Backlog));
        }
        self.shared
            .reserve
            .prepare(&self.open, self.run)
            .map_err(|error| self.failed(error.kind(), None, wall_minute))?;
        self.open_new(wall_minute)
            .map_err(|(error, cleanup)| self.failed(error.kind(), cleanup, wall_minute))
    }

    /// Opens the file of the next part for `wall_minute`, giving the error and, where a file
    /// that could not be begun was not deleted, why, which a start's recovery then deletes.
    fn open_new(&mut self, wall_minute: u64) -> Result<(), (io::Error, Option<io::ErrorKind>)> {
        assert!(self.current.is_none());
        let part = self.next_part;
        self.next_part = part.strict_add(1);
        let name = open_name(wall_minute, self.run, part);
        // The minute is shared before its file is made, so a listing that finds the file finds
        // it held, and no seal pass builds the hour the run has just stepped back into.
        self.shared
            .current_minute
            .store(wall_minute, Ordering::Release);
        let mut file = match self.open.create_file(&name) {
            Ok(file) => file,
            Err(error) => {
                self.shared
                    .current_minute
                    .store(u64::MAX, Ordering::Release);
                return Err((error, None));
            }
        };
        let header = OpenHeader {
            run: self.run,
            part,
            wall_minute,
            boot: self.boot,
            retention_offset_ns: self.retention_offset_ns,
            facts: &self.facts,
        };
        if let Err(error) = self.writer.begin(&header, &mut file) {
            drop(file);
            let cleanup = self.open.remove(&name).err().map(|cleanup| cleanup.kind());
            self.shared
                .current_minute
                .store(u64::MAX, Ordering::Release);
            return Err((error, cleanup));
        }
        self.current = Some(Current {
            file,
            wall_minute,
            part,
            wall_second_last: 0,
            overflow: false,
        });
        Ok(())
    }

    /// Pauses the recording where `error` is a full disk or a full quota, and otherwise makes
    /// the second a gap.
    fn failed(
        &mut self,
        error: io::ErrorKind,
        cleanup: Option<io::ErrorKind>,
        wall_minute: u64,
    ) -> Outcome {
        match error {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                self.pause(wall_minute, Outcome::Paused)
            }
            error => Outcome::Gap { error, cleanup },
        }
    }

    fn pause(&mut self, wall_minute: u64, reason: Outcome) -> Outcome {
        // Even when the next tick cannot fit, the last whole prefix can still seal.
        self.close();
        self.paused_at = Some((wall_minute, reason));
        reason
    }
}

/// The open files of one batch of appends. Hold descriptors across rotation so a checkpoint
/// never reopens a name that the seal thread may have moved or removed. A removed open file
/// already has its synced minute in place.
pub struct Checkpoint {
    open: Directory,
    files: Vec<File>,
    last_part: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointSync {
    File,
    Directory,
}

impl Checkpoint {
    /// At one append per second, even a new part every tick fits a minute and its boundary.
    pub fn new(appender: &Appender) -> io::Result<Self> {
        Ok(Self {
            open: appender.open.duplicate()?,
            files: Vec::with_capacity(61),
            last_part: None,
        })
    }

    /// Include the file of the last successful append, once per part in this batch.
    pub fn include(&mut self, appender: &Appender) -> io::Result<()> {
        let current = appender
            .current
            .as_ref()
            .ok_or(io::ErrorKind::InvalidInput)?;
        if self.last_part != Some(current.part) {
            if self.files.len() == self.files.capacity() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.files.push(current.file.try_clone()?);
            self.last_part = Some(current.part);
        }
        Ok(())
    }

    #[must_use]
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Release the descriptors only after both the files and their names have reached disk.
    /// Report each completed sync before the next operation can block or fail.
    pub fn sync(
        &mut self,
        completed: impl FnMut(CheckpointSync) -> io::Result<()>,
    ) -> io::Result<Synced> {
        self.sync_with(file_sync, completed)
    }

    fn sync_with(
        &mut self,
        mut sync: impl FnMut(&File) -> io::Result<Synced>,
        mut completed: impl FnMut(CheckpointSync) -> io::Result<()>,
    ) -> io::Result<Synced> {
        assert!(!self.files.is_empty());
        let mut result = Synced::Full;
        for file in &self.files {
            if sync(file)? == Synced::Plain {
                result = Synced::Plain;
            }
            completed(CheckpointSync::File)?;
        }
        if sync(self.open.file())? == Synced::Plain {
            result = Synced::Plain;
        }
        completed(CheckpointSync::Directory)?;
        self.files.clear();
        self.last_part = None;
        Ok(result)
    }
}

/// Takes `file` back to `length`, its last whole second, and places the next write there, so a
/// record after a torn one follows the last whole record with no hole between.
pub(super) fn rewind(file: &mut File, length: u64) -> io::Result<()> {
    file.set_len(length)?;
    file.seek(SeekFrom::Start(length))?;
    Ok(())
}
