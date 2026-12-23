//! Open parts can outlive a restart. Bound both the decoded rows and the chart data
//! kept across all of them, including the keys and readings in each App ranking.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::{FileName, Minute, OpenRead, Points, Reader, SECOND_NS};
use crate::ReadError;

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

/// Runs may overlap inside one summary span. Compare their contributing tick
/// counts before reducing them to a single chart point. Whole ticks are immutable.
#[derive(Default)]
pub(super) struct OpenRevision {
    number: u64,
    ticks: Vec<(Minute, usize)>,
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
    pub(super) fn opened_generation(&mut self, name: FileName, inode: u64) -> bool {
        let listed = self.open_inodes.insert(name, inode);
        if listed == Some(inode) {
            return true;
        }
        // A leading read can fail before the chart takes its cached points.
        // Never leave the previous inode's readings under the new generation.
        self.open_points.retain(|part| part.name != name);
        self.directories.revision = self.directories.revision.strict_add(1);
        self.revision.number = self.revision.number.strict_add(1);
        false
    }

    /// An atomic replacement can have the same length and tick count.
    pub(super) fn keep_open_generations(
        &mut self,
        inodes: std::collections::BTreeMap<FileName, u64>,
    ) {
        let same = |name: &FileName| {
            inodes
                .get(name)
                .is_some_and(|inode| self.open_inodes.get(name) == Some(inode))
        };
        self.opens.retain(|(name, _)| same(name));
        self.open_points.retain(|part| same(&part.name));
        if self
            .open_inodes
            .keys()
            .any(|name| inodes.contains_key(name) && !same(name))
        {
            self.revision.number = self.revision.number.strict_add(1);
        }
        if self.open_inodes != inodes {
            self.directories.revision = self.directories.revision.strict_add(1);
        }
        self.open_inodes = inodes;
    }

    /// Free cached open rows and rankings before trying another recording.
    /// Keep the revision and the caller's points in case the new page fails.
    pub fn discard_open_parts(&mut self) {
        self.opens.clear();
        self.open_points.clear();
    }

    /// Changes when the open parts contributing to the last `read_at_tracking` change.
    /// Compare only on the same reader and recording.
    #[must_use]
    pub fn open_revision(&self) -> u64 {
        self.revision.number
    }

    /// A summary can round its first span into the next minute. Count the
    /// preceding tick data for exact reads without adding a span to the chart.
    pub(super) fn leading_ticks(
        &mut self,
        open: &crate::directory::Directory,
        names: &[FileName],
        seconds: &std::ops::Range<u64>,
        ticks: &mut Vec<(Minute, usize)>,
    ) -> Result<(), ReadError> {
        for name in names {
            let mut read = self.open_decoder(*name);
            let minute = self.read_opens_file_decode(open, name, &mut read)?;
            if let Some((minute, _)) = minute {
                let tables = &read.file().tables;
                let offset = self.open_window.open_offset_ns(tables);
                let count = tables
                    .ticks
                    .iter()
                    .filter(|tick| {
                        seconds.contains(&(tick.wall_ns / SECOND_NS))
                            && super::stamp_of(offset, tick.continuous_ns)
                                >= self.open_window.kept_from
                    })
                    .count();
                if count > 0 {
                    ticks.push((minute, count));
                }
            }
            self.opens.push((*name, read));
        }
        Ok(())
    }

    pub(super) fn observe_opens(
        &mut self,
        exact: &std::ops::Range<u64>,
        mut ticks: Vec<(Minute, usize)>,
    ) {
        for part in &self.open_points {
            let count = part
                .points
                .places
                .iter()
                .filter(|place| exact.contains(&(place.wall_ns / SECOND_NS)))
                .count();
            if count > 0 {
                ticks.push((part.minute, count));
            }
        }
        ticks.sort_unstable();
        if self.revision.ticks != ticks {
            self.revision.number = self.revision.number.strict_add(1);
            self.revision.ticks = ticks;
        }
    }

    /// Visit both cached runs before a third run can evict one. Keep parts of
    /// each run together and in order so only its newest part can grow.
    pub(super) fn open_order(&self, name: &FileName) -> (bool, [u8; 16], u32) {
        let (run, part) = super::open_part(name);
        let cached = self
            .opens
            .iter()
            .any(|(file, _)| super::open_part(file).0 == run);
        (!cached, run, part)
    }

    pub(super) fn open_decoder(&mut self, name: FileName) -> OpenRead {
        assert!(self.opens.len() <= DECODERS);
        if let Some(index) = self.opens.iter().position(|(kept, _)| *kept == name) {
            return self.opens.remove(index).1;
        }
        if self.opens.len() < DECODERS {
            return OpenRead::new();
        }

        let (_, mut read) = self.opens.remove(0);
        read.restart();
        read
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
            self.states.as_ref().map_or(0, allocated),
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
