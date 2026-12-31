//! Open parts can outlive a restart. Bound both the decoded rows and the chart data
//! kept across all of them, including the keys and readings in each App ranking.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::apps::FileOwners;
use super::question::Ranking;
use super::{FileName, Minute, Points, Reader};
use crate::ReadError;
use crate::convert::usize_from_u32;
use crate::open_file::{FileStarter, OpenRead, OpenTables};

/// Keep the two newest reads in use so a restart with two open runs still reads
/// incrementally. A third file can reuse the least recently used decoder.
pub(super) const DECODERS: usize = 2;
pub(super) const POINT_BYTES_MAX: usize = 32 * 1_024 * 1_024;

const LIMIT: ReadError = ReadError::Unreadable(std::io::ErrorKind::OutOfMemory);

pub(super) fn charge(left: &mut usize, bytes: usize) -> Result<(), ReadError> {
    *left = left.checked_sub(bytes).ok_or(LIMIT)?;
    Ok(())
}

/// Bytes that a read's threads take from one bound together.
pub(super) struct SharedBudget {
    left: AtomicUsize,
    /// Whether it refused a charge, which ends the read.
    refused: AtomicBool,
}

impl SharedBudget {
    pub(super) fn new(bytes: usize) -> Self {
        Self {
            left: AtomicUsize::new(bytes),
            refused: AtomicBool::new(false),
        }
    }

    pub(super) fn charge(&self, bytes: usize) -> Result<(), ReadError> {
        (self.left)
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(bytes)
            })
            .map(|_| ())
            .map_err(|_| {
                self.refused.store(true, Ordering::Relaxed);
                LIMIT
            })
    }

    /// Refuses once a charge was refused, so no thread starts work the read has no room for.
    pub(super) fn check(&self) -> Result<(), ReadError> {
        if self.refused.load(Ordering::Relaxed) {
            return Err(LIMIT);
        }

        Ok(())
    }

    pub(super) fn give_back(&self, bytes: usize) {
        self.left.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(super) fn left(&self) -> usize {
        self.left.load(Ordering::Relaxed)
    }
}

/// One open file as far as it was decoded, and the inode it was decoded from, since a file that
/// replaced it can have the same name, length and tick count.
pub(super) struct OpenDecoded {
    pub(super) name: FileName,
    pub(super) inode: Option<u64>,
    pub(super) read: OpenRead,
    pub(super) grouped: Grouped,
}

/// The owners reads grouped the first ticks of one open file into. Every reader of a page ranks the
/// same owners, and so does the page turned to, and a second of a busy Mac has a thousand rows, so
/// each row is grouped once for all of them.
#[derive(Default)]
pub(super) struct Grouped {
    /// The most recently used last, each with the bytes it takes, since adding them up goes through
    /// every name and each read trims once for each of its rankings.
    owners: Vec<(Arc<FileOwners>, usize)>,
    /// The processes the file named when a read last grouped its rows, and how many times it had
    /// said what started one.
    processes: usize,
    starters: usize,
}

impl Grouped {
    /// Forgets them, for a file that takes the place of the one they are of.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Goes on with the file whose `tables` a read decoded further. A file can say what started a
    /// process after it holds rows of it, or name another starter, which counts for every row of
    /// it, so the owners that count by starter are then grouped again.
    pub(super) fn go_on(&mut self, tables: &OpenTables) {
        if tables.starters.len() < self.starters {
            self.clear();
        }
        let grouped = |starter: &FileStarter| usize_from_u32(starter.process) < self.processes;
        if tables.starters[self.starters..].iter().any(grouped) {
            self.owners.retain(|(owners, _)| !owners.asks_starters());
        }
        self.processes = tables.processes.len();
        self.starters = tables.starters.len();
    }

    /// Takes out those a read for `ranking` reads on from in a file of `ticks` ticks, none where no
    /// read grouped them alike.
    pub(super) fn take(&mut self, ranking: Ranking<'_>, ticks: usize) -> Option<Arc<FileOwners>> {
        let mut owners = self.owners.iter();
        let kept = owners.position(|(owners, _)| owners.reads_on(ranking))?;
        let (owners, _) = self.owners.remove(kept);
        (owners.tick_count() <= ticks).then_some(owners)
    }

    pub(super) fn keep(&mut self, owners: Arc<FileOwners>) {
        let bytes = owners.kept_bytes();
        self.owners.push((owners, bytes));
    }

    /// Lets go of the ones used longest ago until the others take no more than `bytes`.
    pub(super) fn trim(&mut self, bytes: usize) {
        let mut left = bytes;
        let newest = self.owners.iter().rev();
        let kept = newest.take_while(|(_, bytes)| charge(&mut left, *bytes).is_ok());
        let past = self.owners.len().strict_sub(kept.count());
        self.owners.drain(..past);
    }
}

/// The open files decoded last, most recently used last, which the readers of one page share.
/// Each of them would otherwise keep every row of the open minute and decode each second again.
/// A read takes them for as long as it lasts, so another at the same time decodes its own.
#[derive(Clone, Default)]
pub struct OpenFilesDecoded(Arc<Mutex<Vec<OpenDecoded>>>);

impl OpenFilesDecoded {
    pub(super) fn take(&self) -> Vec<OpenDecoded> {
        std::mem::take(&mut *self.held())
    }

    pub(super) fn give_back(&self, opens: Vec<OpenDecoded>) {
        assert!(opens.len() <= DECODERS);
        *self.held() = opens;
    }

    fn held(&self) -> MutexGuard<'_, Vec<OpenDecoded>> {
        let Ok(opens) = self.0.lock() else {
            unreachable!("nothing panics while it holds the open files");
        };
        opens
    }
}

/// Polling also needs to recognize replacement when the file watch is unavailable.
/// The live chart and a held tick each reach at most two days.
#[derive(Default)]
pub(super) struct Directories {
    revision: u64,
    recent: Vec<(u64, u64, i64, i64)>,
}

impl Directories {
    pub(super) fn observe(
        &mut self,
        day: u64,
        directory: &crate::directory::Directory,
    ) -> Result<(), ReadError> {
        use std::os::unix::fs::MetadataExt;
        let meta = directory
            .file()
            .metadata()
            .map_err(|error| ReadError::of(&error))?;
        let current = (day, meta.ino(), meta.mtime(), meta.mtime_nsec());
        if let Some(at) = self.recent.iter().position(|entry| entry.0 == day) {
            if self.recent.remove(at) != current {
                self.revision = self.revision.strict_add(1);
            }
        } else if self.recent.len() == 4 {
            self.recent.remove(0);
        }
        self.recent.push(current);
        Ok(())
    }
}

impl Reader {
    /// Changes when a recently read day changes or an open part is replaced.
    /// Appending to the current part leaves held ticks unchanged.
    #[must_use]
    pub fn files_revision(&self) -> u64 {
        self.directories.revision
    }

    /// An atomic replacement can happen after listing. It invalidates a hold
    /// and an incident even when the new ticks have the old names.
    pub(super) fn opened_generation(&mut self, name: FileName, inode: u64) {
        let listed = self.open_inodes.insert(name, inode);
        if listed == Some(inode) {
            return;
        }
        // A read can fail before the chart takes its cached points.
        // Never leave the previous inode's readings under the new generation.
        self.open_points.retain(|part| part.name != name);
        self.directories.revision = self.directories.revision.strict_add(1);
    }

    pub(super) fn keep_open_generations(&mut self, inodes: BTreeMap<FileName, u64>) {
        let same = |name: &FileName| {
            inodes
                .get(name)
                .is_some_and(|inode| self.open_inodes.get(name) == Some(inode))
        };
        self.open_points.retain(|part| same(&part.name));
        if self.open_inodes != inodes {
            self.directories.revision = self.directories.revision.strict_add(1);
        }
        self.open_inodes = inodes;
    }

    /// Free cached open rows and rankings before trying another recording.
    /// Keep the revision and the caller's points in case the new page fails.
    pub fn discard_open_parts(&mut self) {
        drop(self.opens.take());
        self.open_points.clear();
    }
}

/// Visit both cached runs before a third run can evict one. Keep parts of each run together and
/// in order so only its newest part can grow.
pub(super) fn open_order(opens: &[OpenDecoded], name: &FileName) -> (bool, [u8; 16], u32) {
    let (run, part) = super::open_part(name);
    let cached = opens
        .iter()
        .any(|open| super::open_part(&open.name).0 == run);
    (!cached, run, part)
}

/// What `opens` holds of the open file `name`, or else room to read it into.
pub(super) fn open_decoder(opens: &mut Vec<OpenDecoded>, name: FileName) -> OpenDecoded {
    assert!(opens.len() <= DECODERS);
    if let Some(index) = opens.iter().position(|open| open.name == name) {
        return opens.remove(index);
    }
    let read = if opens.len() < DECODERS {
        OpenRead::new()
    } else {
        let mut read = opens.remove(0).read;
        read.restart();
        read
    };

    OpenDecoded {
        name,
        inode: None,
        read,
        grouped: Grouped::default(),
    }
}

pub(super) fn allocated<T>(list: &Vec<T>) -> usize {
    size_of::<T>().strict_mul(list.capacity())
}

impl Points {
    /// Charge the complete result before retaining a part. Exceeding the budget
    /// refuses the whole read, never a successful prefix with missing Apps.
    pub(super) fn charge_open(&self, left: &mut usize) -> Result<(), ReadError> {
        charge(left, size_of::<Self>().strict_add(self.buffer_bytes()))
    }

    pub(super) fn buffer_bytes(&self) -> usize {
        let selection = selection_bytes(self.asked(), self.facts.as_ref());
        [
            allocated(&self.lines),
            allocated(&self.places),
            allocated(&self.disk_scans),
            self.temperature_bytes(),
            allocated(&self.spans),
            allocated(&self.span_ticks),
            allocated(&self.values),
            allocated(&self.evidence),
            allocated(&self.highs),
            allocated(&self.gaps),
            allocated(&self.owners),
            self.owners
                .iter()
                .map(|owners| owners.kept_bytes())
                .sum::<usize>(),
            selection,
        ]
        .into_iter()
        .fold(0, usize::strict_add)
    }
}

/// Selections and machine facts are owned by both open and sealed results.
pub(super) fn selection_bytes(
    asked: super::question::Asked<'_>,
    facts: Option<&(Minute, super::FileFacts)>,
) -> usize {
    let facts = facts.map_or(0, |(_, facts)| {
        let text = [&facts.model, &facts.chip, &facts.architecture]
            .into_iter()
            .flatten()
            .map(String::capacity)
            .sum::<usize>();
        text.strict_add(
            facts
                .levels
                .iter()
                .flatten()
                .map(|level| level.name.capacity())
                .sum::<usize>(),
        )
    });
    let questions = asked
        .questions
        .iter()
        .map(|question| {
            // Each question shared has strong and weak reference counts.
            size_of_val(question)
                .strict_add(size_of_val(&**question))
                .strict_add(size_of::<[usize; 2]>())
                .strict_add(size_of_val(question.measures()))
                .strict_add(question.app().map_or(0, |(_, key)| key.capacity()))
                .strict_add(question.name().map_or(0, str::len))
                .strict_add(question.executable().map_or(0, <[u8]>::len))
        })
        .fold(0, usize::strict_add);
    facts.strict_add(questions)
}

#[cfg(test)]
#[path = "open_cache_tests.rs"]
mod tests;
