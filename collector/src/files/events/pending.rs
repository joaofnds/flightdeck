//! A sweep decides which process owned a PID and the appender decides the part.
//! Keep the first block in memory. Spill later ones only while waiting for those
//! decisions. A returned block still pins its names until publication.
use super::{BLOCK_EVENTS, Blocks, Records};
use crate::tracker::staging::BYTES_MAX;
use recording_files::directory::Directory;
use recording_files::names::Name;
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

const BLOCK_BYTES: usize = BLOCK_EVENTS * (BYTES_MAX + 1);
const BYTES: usize = 64 * 1024 * 1024;
const _: () = assert!(BLOCK_BYTES * 74 < BYTES);

pub(super) struct Pending {
    file: File,
    head: Box<[u8]>,
    buffer: Box<[u8]>,
    queue: VecDeque<Entry>,
    offset: usize,
    used: usize,
    through: u64,
}

struct Entry {
    count: usize,
    bytes: usize,
    memory: bool,
}

impl Pending {
    pub(super) fn new(directory: &Directory) -> io::Result<Self> {
        let name = Name::text("event-buffer");
        // A crash between exclusive creation and unlink can leave only an empty file.
        let file = match directory.temporary(&name) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if directory.open_regular(&name)?.metadata()?.len() != 0 {
                    return Err(error);
                }
                directory.remove(&name)?;
                directory.temporary(&name)?
            }
            result => result?,
        };
        Ok(Self {
            file,
            head: vec![0; BLOCK_BYTES].into_boxed_slice(),
            buffer: vec![0; BLOCK_BYTES].into_boxed_slice(),
            queue: VecDeque::with_capacity(super::PAGES_MAX),
            offset: 0,
            used: 0,
            through: 0,
        })
    }

    pub(super) fn collect(&mut self, blocks: &mut Blocks) -> io::Result<bool> {
        let Some((last, result)) = blocks.take(|first, records| {
            if first != self.through.strict_add(1) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.push(&records)
        })?
        else {
            return Ok(false);
        };
        result?;
        self.through = last;
        Ok(true)
    }

    fn push(&mut self, records: &Records<'_>) -> io::Result<()> {
        let count = records.lengths.len();
        let bytes = count + records.bytes.len();
        if self.queue.len() == super::PAGES_MAX || bytes > BYTES - self.used {
            return Err(io::Error::other("the trial event buffer is full"));
        }
        let memory = self.queue.is_empty();
        let buffer = if memory {
            &mut self.head
        } else {
            &mut self.buffer
        };
        buffer[..count].copy_from_slice(records.lengths);
        buffer[count..bytes].copy_from_slice(records.bytes);
        if !memory {
            let start = (self.offset + self.used) % BYTES;
            let (left, right) = buffer[..bytes].split_at(bytes.min(BYTES - start));
            self.file.write_all_at(left, crate::u64_from_usize(start))?;
            if !right.is_empty() {
                self.file.write_all_at(right, 0)?;
            }
            self.used += bytes;
        }
        self.queue.push_back(Entry {
            count,
            bytes,
            memory,
        });
        Ok(())
    }

    pub(super) fn next(
        &mut self,
        blocks: &mut Blocks,
        first: u64,
        take: impl FnOnce(Records<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Some(entry) = self.queue.pop_front() {
            let buffer = if entry.memory {
                &self.head
            } else {
                self.read(entry.bytes)?;
                &self.buffer
            };
            let (lengths, bytes) = buffer[..entry.bytes].split_at(entry.count);
            return take(Records { lengths, bytes });
        }

        // A cut publishes even a short final block before sending the sweep.
        let Some((last, result)) = blocks.take(|number, records| {
            if first != number {
                return Err(io::ErrorKind::InvalidData.into());
            }
            take(records)
        })?
        else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        self.through = last;
        result
    }

    fn read(&mut self, bytes: usize) -> io::Result<()> {
        let length = bytes.min(BYTES - self.offset);
        let (left, right) = self.buffer[..bytes].split_at_mut(length);
        self.file
            .read_exact_at(left, crate::u64_from_usize(self.offset))?;
        if !right.is_empty() {
            self.file.read_exact_at(right, 0)?;
        }
        self.used -= bytes;
        self.offset = (self.offset + bytes) % BYTES;
        Ok(())
    }
}
