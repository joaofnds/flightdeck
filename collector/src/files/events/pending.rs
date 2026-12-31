//! Recycle capture blocks even while the journal is syncing an earlier tick.
//! Swap buffers for the first queued block. Spill later ones to an unlinked
//! file. A block that finds no room on the disk or in the file is lost, and its
//! place in the queue says so. The queue lock never covers file I/O, decoding
//! or publication.
use super::{Blocks, PAGES_MAX, Records, disk_full};
use crate::tracker::stream::{BLOCK_BYTES, JOURNAL_BLOCKS};
use recording_files::directory::Directory;
use recording_files::names::Name;
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

const BYTES: usize = 64 * 1024 * 1024;
const _: () = {
    assert!(BLOCK_BYTES * JOURNAL_BLOCKS <= BYTES);
    assert!(JOURNAL_BLOCKS <= PAGES_MAX);
};

pub(super) struct Pending {
    store: Arc<Store>,
    handle: Option<JoinHandle<io::Result<()>>>,
    buffer: Box<[u8]>,
    offset: usize,
}

struct Recycler {
    store: Arc<Store>,
    offset: usize,
    through: u64,
}

struct Store {
    file: File,
    queue: Mutex<Queue>,
}

struct Queue {
    entries: VecDeque<Entry>,
    head: Box<[u8]>,
    used: usize,
    waiting: Option<thread::Thread>,
    stopped: bool,
}

struct Entry {
    first: u64,
    count: usize,
    bytes: usize,
    place: Place,
}

/// Where a queued block waits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Memory,
    File,
    /// It found no room.
    Lost,
}

fn buffer() -> Box<[u8]> {
    vec![0; BLOCK_BYTES].into_boxed_slice()
}

pub(super) fn temporary(directory: &Directory) -> io::Result<File> {
    let name = Name::text("event-buffer");
    // A crash between exclusive creation and unlink can leave only an empty file.
    match directory.temporary(&name) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if directory.open_regular(&name)?.metadata()?.len() != 0 {
                return Err(error);
            }
            directory.remove(&name)?;
            directory.temporary(&name)
        }
        result => result,
    }
}

impl Store {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Queue {
    fn wake(&mut self) {
        if let Some(writer) = self.waiting.take() {
            writer.unpark();
        }
    }
}

impl Pending {
    pub(super) fn start(directory: &Directory, blocks: Blocks) -> io::Result<Self> {
        let (mut pending, recycler) = Self::pair(temporary(directory)?);
        pending.handle = Some(
            thread::Builder::new()
                .name("event recycler".to_owned())
                .stack_size(256 * 1024)
                .spawn(move || recycler.run(blocks))?,
        );
        Ok(pending)
    }

    fn pair(file: File) -> (Self, Recycler) {
        let store = Arc::new(Store {
            file,
            queue: Mutex::new(Queue {
                entries: VecDeque::with_capacity(PAGES_MAX),
                head: buffer(),
                used: 0,
                waiting: None,
                stopped: false,
            }),
        });
        // Initialize the platform lock before observation starts.
        drop(store.lock());
        let recycler = Recycler {
            store: Arc::clone(&store),
            offset: 0,
            through: 0,
        };
        (
            Self {
                store,
                handle: None,
                buffer: buffer(),
                offset: 0,
            },
            recycler,
        )
    }

    /// Lends `take` the block of the `count` events from `first`, and gives whether there was
    /// one to lend, since it can have found no room to wait.
    pub(super) fn next(
        &mut self,
        first: u64,
        count: usize,
        take: impl FnOnce(Records<'_>) -> io::Result<()>,
    ) -> io::Result<bool> {
        let entry = self.next_entry()?;
        if entry.first != first || entry.count != count {
            return Err(io::ErrorKind::InvalidData.into());
        }

        match entry.place {
            Place::Memory => {}
            Place::File => self.read(entry.bytes)?,
            Place::Lost => return Ok(false),
        }
        let (lengths, bytes) = self.buffer[..entry.bytes].split_at(count);
        take(Records { lengths, bytes })?;
        Ok(true)
    }

    /// Whether what waits fills half the file, which leaves the other half to the next burst.
    pub(super) fn crowded(&self) -> bool {
        self.store.lock().used >= BYTES / 2
    }

    fn next_entry(&mut self) -> io::Result<Entry> {
        for _ in 0..u64::MAX {
            let mut queue = self.store.lock();
            if let Some(entry) = queue.entries.pop_front() {
                if entry.place == Place::Memory {
                    std::mem::swap(&mut self.buffer, &mut queue.head);
                }
                return Ok(entry);
            }
            if queue.stopped {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            // The cut preceded this sweep. Ask the recycler to check for a
            // missing block even if the producer never sends another wake.
            queue.waiting = Some(thread::current());
            drop(queue);
            self.handle
                .as_ref()
                .ok_or(io::ErrorKind::UnexpectedEof)?
                .thread()
                .unpark();
            thread::park();
        }
        unreachable!("event writer exceeded its wake bound")
    }

    fn read(&mut self, bytes: usize) -> io::Result<()> {
        let length = bytes.min(BYTES - self.offset);
        let (left, right) = self.buffer[..bytes].split_at_mut(length);
        self.store
            .file
            .read_exact_at(left, crate::u64_from_usize(self.offset))?;
        if !right.is_empty() {
            self.store.file.read_exact_at(right, 0)?;
        }
        self.offset = (self.offset + bytes) % BYTES;
        // Keep both pieces reserved through the last read, even across wrap.
        let mut queue = self.store.lock();
        assert!(queue.used >= bytes);
        queue.used -= bytes;
        Ok(())
    }

    pub(super) fn finish(&mut self) -> io::Result<()> {
        if let Some(handle) = self.handle.take() {
            self.store.lock().stopped = true;
            handle.thread().unpark();
            handle
                .join()
                .map_err(|_| io::Error::other("event recycler panicked"))??;
        }
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            crate::diagnostics::error(format_args!("collector: stopping event recycler: {error}"));
        }
    }
}

impl Recycler {
    fn run(mut self, mut blocks: Blocks) -> io::Result<()> {
        blocks.wake_on_publish();
        for _ in 0..u64::MAX {
            let queue = self.store.lock();
            if queue.stopped {
                return Ok(());
            }
            // Only a request seen before polling proves that an empty channel
            // means a missing block. A later request leaves an unpark token.
            let requested = queue.waiting.is_some();
            drop(queue);
            match blocks.take(|first, buffer, count, bytes| self.push(first, buffer, count, bytes))
            {
                Ok(Some((last, result))) => {
                    result?;
                    self.through = last;
                }
                Ok(None) if requested => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(None) => thread::park(),
                // Dropping capture after its last cut leaves the queued entries valid.
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        unreachable!("event recycler exceeded its wake bound")
    }

    fn push(
        &mut self,
        first: u64,
        packed: &mut Box<[u8]>,
        count: usize,
        bytes: usize,
    ) -> io::Result<()> {
        if first != self.through.strict_add(1) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut queue = self.store.lock();
        let mut place = Place::Memory;
        if queue.entries.is_empty() {
            std::mem::swap(packed, &mut queue.head);
        } else {
            if queue.entries.len() == PAGES_MAX {
                return Err(io::Error::other("too many event blocks wait"));
            }
            // Only this thread appends. The reader can only free space.
            let room = BYTES - queue.used;
            drop(queue);
            place = if bytes <= room {
                self.place(&packed[..bytes])?
            } else {
                Place::Lost
            };
            queue = self.store.lock();
            if place == Place::File {
                queue.used += bytes;
            }
            assert!(queue.used <= BYTES);
        }
        assert!(queue.entries.len() < PAGES_MAX);
        queue.entries.push_back(Entry {
            first,
            count,
            bytes,
            place,
        });
        queue.wake();
        Ok(())
    }

    /// Writes `packed` and gives where it waits. What part of it a full disk took lies past the
    /// offset, where the next block is written over it.
    fn place(&mut self, packed: &[u8]) -> io::Result<Place> {
        match self.write(packed) {
            Ok(()) => Ok(Place::File),
            Err(error) if disk_full(&error) => Ok(Place::Lost),
            Err(error) => Err(error),
        }
    }

    fn write(&mut self, packed: &[u8]) -> io::Result<()> {
        let bytes = packed.len();
        let (left, right) = packed.split_at(bytes.min(BYTES - self.offset));
        self.store
            .file
            .write_all_at(left, crate::u64_from_usize(self.offset))?;
        if !right.is_empty() {
            self.store.file.write_all_at(right, 0)?;
        }
        self.offset = (self.offset + bytes) % BYTES;
        Ok(())
    }
}

impl Drop for Recycler {
    fn drop(&mut self) {
        let mut queue = self.store.lock();
        queue.stopped = true;
        queue.wake();
    }
}

#[cfg(test)]
mod tests;
