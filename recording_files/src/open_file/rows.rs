//! A decoded file's row lists. Recovery maps each list at the format's bound up front in
//! anonymous memory, so a pair of full minutes costs only the pages its rows write and goes back
//! to the system as the decoded file drops, rather than staying in the heap.
use std::ffi::{c_int, c_void};
use std::fmt;
use std::io;
use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;

#[cfg(test)]
mod tests;

// <sys/mman.h> of the macOS 27.2 SDK.
const PROT_READ: c_int = 0x01;
const PROT_WRITE: c_int = 0x02;
const MAP_PRIVATE: c_int = 0x0002;
const MAP_ANON: c_int = 0x1000;
/// `MAP_FAILED`: `(void *)-1`.
const MAP_FAILED: *mut c_void = std::ptr::without_provenance_mut(usize::MAX);

unsafe extern "C" {
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: c_int,
        flags: c_int,
        descriptor: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> c_int;
}

#[cfg(test)]
thread_local! {
    /// Fail the Nth map on this test's thread in `mmap` itself, by asking it for no bytes.
    pub(crate) static FAIL_MAP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The mappings this test's thread has unmapped.
    pub(crate) static UNMAPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LIVE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Startup creates and drops every recovery mapping on the calling thread.
#[cfg(test)]
pub(crate) fn peak_mappings_in(work: impl FnOnce()) -> usize {
    assert_eq!(LIVE.get(), 0);
    PEAK.set(0);
    work();
    assert_eq!(LIVE.get(), 0);
    PEAK.get()
}

/// A list of rows, held in the heap as a `Vec`, or in a mapping of fixed capacity.
pub struct Rows<T: Copy> {
    storage: Storage<T>,
}

enum Storage<T: Copy> {
    Heap(Vec<T>),
    Mapped(Mapping<T>),
}

/// Anonymous private memory with room for `capacity` rows, the first `length` of them written.
struct Mapping<T> {
    start: NonNull<T>,
    length: usize,
    capacity: usize,
}

// SAFETY: a mapping owns its memory alone, as a `Vec` does, so it moves and shares as its rows do.
unsafe impl<T: Send> Send for Mapping<T> {}
// SAFETY: as for `Send`, and only `&mut self` writes.
unsafe impl<T: Sync> Sync for Mapping<T> {}

impl<T: Copy> Rows<T> {
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(0)
    }

    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            storage: Storage::Heap(Vec::with_capacity(capacity)),
        }
    }

    /// Maps room for `capacity` rows that never grows. The system gives a page only once a row
    /// on it is written.
    pub(crate) fn mapped(capacity: usize) -> io::Result<Self> {
        Ok(Self {
            storage: Storage::Mapped(Mapping::new(capacity)?),
        })
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        match &self.storage {
            Storage::Heap(rows) => rows.capacity(),
            Storage::Mapped(mapping) => mapping.capacity,
        }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        match &self.storage {
            Storage::Heap(rows) => rows,
            Storage::Mapped(mapping) => mapping.as_slice(),
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [T] {
        match &mut self.storage {
            Storage::Heap(rows) => rows,
            Storage::Mapped(mapping) => mapping.as_mut_slice(),
        }
    }

    /// Adds `row` at the end. A mapped list has room for the format's bound, which every read
    /// checks a count against before it adds a row.
    pub fn push(&mut self, row: T) {
        match &mut self.storage {
            Storage::Heap(rows) => rows.push(row),
            Storage::Mapped(mapping) => mapping.resize(mapping.length.strict_add(1), row),
        }
    }

    pub fn resize(&mut self, length: usize, row: T) {
        match &mut self.storage {
            Storage::Heap(rows) => rows.resize(length, row),
            Storage::Mapped(mapping) => mapping.resize(length, row),
        }
    }

    pub fn truncate(&mut self, length: usize) {
        match &mut self.storage {
            Storage::Heap(rows) => rows.truncate(length),
            Storage::Mapped(mapping) => mapping.length = mapping.length.min(length),
        }
    }

    pub fn clear(&mut self) {
        self.truncate(0);
    }
}

impl<T> Mapping<T> {
    fn new(capacity: usize) -> io::Result<Self> {
        const { assert!(size_of::<T>() > 0) };
        // A zero length is invalid to `mmap`, and a size past `isize::MAX` no slice may span.
        let size = capacity
            .checked_mul(size_of::<T>())
            .filter(|&size| size > 0 && isize::try_from(size).is_ok())
            .ok_or(io::ErrorKind::InvalidInput)?;
        #[cfg(test)]
        let size = match FAIL_MAP.get().checked_sub(1) {
            Some(0) => {
                FAIL_MAP.set(0);
                0
            }
            Some(remaining) => {
                FAIL_MAP.set(remaining);
                size
            }
            None => size,
        };
        // SAFETY: a new anonymous mapping at an address the system picks touches no memory Rust
        // owns.
        let address = unsafe {
            mmap(
                std::ptr::null_mut(),
                size,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANON,
                -1,
                0,
            )
        };
        if address == MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        #[cfg(test)]
        {
            LIVE.set(LIVE.get().strict_add(1));
            PEAK.set(PEAK.get().max(LIVE.get()));
        }
        let start = address.cast::<T>();
        if let Some(start) = NonNull::new(start).filter(|start| start.is_aligned()) {
            return Ok(Self {
                start,
                length: 0,
                capacity,
            });
        }
        // SAFETY: the range is the one `mmap` just returned, which nothing else holds.
        unsafe { unmap(address, size) };
        Err(io::ErrorKind::InvalidData.into())
    }

    fn size(&self) -> usize {
        self.capacity.strict_mul(size_of::<T>())
    }

    fn as_slice(&self) -> &[T] {
        assert!(self.length <= self.capacity);
        // SAFETY: the first `length` rows are written, aligned and inside the mapping.
        unsafe { std::slice::from_raw_parts(self.start.as_ptr(), self.length) }
    }

    fn as_mut_slice(&mut self) -> &mut [T] {
        assert!(self.length <= self.capacity);
        // SAFETY: as in `as_slice`, and `&mut self` makes the borrow unique.
        unsafe { std::slice::from_raw_parts_mut(self.start.as_ptr(), self.length) }
    }

    /// Writes `row` into each place from `length` to `length_new`, or cuts back to it.
    fn resize(&mut self, length_new: usize, row: T)
    where
        T: Copy,
    {
        assert!(length_new <= self.capacity);
        for index in self.length..length_new {
            // SAFETY: `index < capacity`, so the place is inside the mapping and aligned.
            unsafe { self.start.as_ptr().add(index).write(row) };
        }
        self.length = length_new;
    }
}

impl<T> Drop for Mapping<T> {
    fn drop(&mut self) {
        // SAFETY: the range is the one `mmap` returned, unmapped once, and no slice outlives
        // `self`.
        unsafe { unmap(self.start.as_ptr().cast(), self.size()) };
    }
}

/// Gives back a range `mmap` returned.
///
/// # Safety
///
/// The range is the whole of one mapping, which nothing uses again.
unsafe fn unmap(address: *mut c_void, size: usize) {
    // SAFETY: the caller supplies the original range and has ended every borrow.
    let unmapped = unsafe { munmap(address, size) };
    if unmapped != 0 {
        crate::cleanup_error("releasing recovery rows", &io::Error::last_os_error());
    }
    #[cfg(test)]
    if unmapped == 0 {
        LIVE.set(LIVE.get().strict_sub(1));
        UNMAPPED.set(UNMAPPED.get().strict_add(1));
    }
}

impl<T: Copy> Default for Rows<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy> Deref for Rows<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T: Copy> DerefMut for Rows<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

impl<'rows, T: Copy> IntoIterator for &'rows Rows<T> {
    type Item = &'rows T;
    type IntoIter = std::slice::Iter<'rows, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

impl<'rows, T: Copy> IntoIterator for &'rows mut Rows<T> {
    type Item = &'rows mut T;
    type IntoIter = std::slice::IterMut<'rows, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_mut_slice().iter_mut()
    }
}

impl<T: Copy + PartialEq> PartialEq for Rows<T> {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Copy + PartialEq> PartialEq<[T]> for Rows<T> {
    fn eq(&self, other: &[T]) -> bool {
        self.as_slice() == other
    }
}

impl<T: Copy + PartialEq> PartialEq<Vec<T>> for Rows<T> {
    fn eq(&self, other: &Vec<T>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Copy + Eq> Eq for Rows<T> {}

impl<T: Copy + fmt::Debug> fmt::Debug for Rows<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(formatter)
    }
}
