//! Recycle capture blocks even while the journal is syncing an earlier tick.
//! Swap buffers for the first queued block. Spill later ones to an unlinked
//! file. The queue lock never covers file I/O, decoding or publication.
use super::{BLOCK_EVENTS, Blocks, PAGES_MAX, Records};
use crate::tracker::staging::BYTES_MAX;
use recording_files::directory::Directory;
use recording_files::names::Name;
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

const BLOCK_BYTES: usize = BLOCK_EVENTS * (BYTES_MAX + 1);
const BYTES: usize = 64 * 1024 * 1024;
const _: () = assert!(BLOCK_BYTES * 74 < BYTES);

pub(super) struct Pending {
    store: Arc<Store>,
    handle: Option<JoinHandle<io::Result<()>>>,
    buffer: Box<[u8]>,
    offset: usize,
}

struct Recycler {
    store: Arc<Store>,
    buffer: Box<[u8]>,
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
    memory: bool,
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
            buffer: buffer(),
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

    pub(super) fn next(
        &mut self,
        first: u64,
        take: impl FnOnce(Records<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let entry = self.next_entry()?;
        if entry.first != first {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !entry.memory {
            self.read(entry.bytes)?;
        }
        let (lengths, bytes) = self.buffer[..entry.bytes].split_at(entry.count);
        take(Records { lengths, bytes })
    }

    fn next_entry(&mut self) -> io::Result<Entry> {
        for _ in 0..u64::MAX {
            let mut queue = self.store.lock();
            if let Some(entry) = queue.entries.pop_front() {
                if entry.memory {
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
            match blocks.take(|first, records| self.push(first, &records)) {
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

    fn push(&mut self, first: u64, records: &Records<'_>) -> io::Result<()> {
        if first != self.through.strict_add(1) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let count = records.lengths.len();
        let bytes = count + records.bytes.len();
        self.buffer[..count].copy_from_slice(records.lengths);
        self.buffer[count..bytes].copy_from_slice(records.bytes);
        let mut queue = self.store.lock();
        let memory = queue.entries.is_empty();
        if memory {
            std::mem::swap(&mut self.buffer, &mut queue.head);
        } else {
            if queue.entries.len() == PAGES_MAX || bytes > BYTES - queue.used {
                return Err(io::Error::other("the trial event buffer is full"));
            }
            // Only this thread appends. The reader can only free space.
            drop(queue);
            self.write(bytes)?;
            queue = self.store.lock();
            queue.used += bytes;
            assert!(queue.used <= BYTES);
        }
        assert!(queue.entries.len() < PAGES_MAX);
        queue.entries.push_back(Entry {
            first,
            count,
            bytes,
            memory,
        });
        queue.wake();
        Ok(())
    }

    fn write(&mut self, bytes: usize) -> io::Result<()> {
        let (left, right) = self.buffer[..bytes].split_at(bytes.min(BYTES - self.offset));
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
