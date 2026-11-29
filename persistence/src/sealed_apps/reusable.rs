//! Rows a window holds while it seals, whose pages the kernel may take back between seals.

use std::ffi::{c_int, c_void};
use std::io;
use std::ops::{Deref, Range};

// <sys/mman.h>, checked against the macOS 27.2 SDK.
const MADV_FREE_REUSABLE: c_int = 7;
const MADV_FREE_REUSE: c_int = 8;

unsafe extern "C" {
    fn getpagesize() -> c_int;
    fn madvise(address: *mut c_void, length: usize, advice: c_int) -> c_int;
}

/// Rows a window holds while it seals and has no use for between seals. Putting them away
/// empties them and marks their whole pages reusable, which takes the pages out of the memory
/// footprint at once, where freeing the rows would leave their block in `malloc`'s large cache
/// with its pages charged. The pages are taken back before anything writes to the rows or frees
/// them, since a page written while it is marked reusable counts in no footprint, and `malloc`
/// would hand a freed one to a writer that never takes it back.
pub(super) struct Reusable<T> {
    rows: Vec<T>,
    pages: Pages,
}

/// What the kernel may do with the whole pages of the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pages {
    /// Charged to the memory footprint, so the rows may be written.
    Charged,
    /// Marked reusable, so the kernel may take them, and the rows stay empty and unwritten.
    Reusable,
    /// Charged for good, since the kernel once refused to take pages back.
    Kept,
}

impl<T> Default for Reusable<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            pages: Pages::Charged,
        }
    }
}

impl<T> Reusable<T> {
    /// Empties the rows and lets the kernel take back their whole pages. A refusal is reported
    /// and leaves the pages charged, as they were.
    pub(super) fn put_away(&mut self) {
        // Emptying the rows writes nothing to their pages.
        const { assert!(!std::mem::needs_drop::<T>()) };
        self.rows.clear();

        match self.pages {
            Pages::Charged => match advise(&mut self.rows, MADV_FREE_REUSABLE) {
                Ok(()) => self.pages = Pages::Reusable,
                Err(error) => collector::diagnostics::error(format_args!(
                    "persister kept a window's rows charged between seals: {error}"
                )),
            },
            Pages::Reusable | Pages::Kept => {}
        }
    }

    /// Takes back the pages put away, so the rows can be written. Where the kernel refuses, the
    /// rows' block is given up rather than written or freed, and the rows start again empty and
    /// stay charged from then on, so a refusal costs one block and never a window's tables.
    pub(super) fn take_back(&mut self) {
        match self.pages {
            Pages::Reusable => match advise(&mut self.rows, MADV_FREE_REUSE) {
                Ok(()) => self.pages = Pages::Charged,
                Err(error) => {
                    collector::diagnostics::error(format_args!(
                        "persister gave up the block of a window's rows and keeps the rows \
                         charged between seals, since it could not take back their pages: {error}"
                    ));
                    std::mem::forget(std::mem::take(&mut self.rows));
                    self.pages = Pages::Kept;
                }
            },
            Pages::Charged | Pages::Kept => {}
        }
    }

    /// The rows to write, whose pages were taken back.
    pub(super) fn rows_mut(&mut self) -> &mut Vec<T> {
        assert!(matches!(self.pages, Pages::Charged | Pages::Kept));
        &mut self.rows
    }
}

impl<T> Deref for Reusable<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.rows
    }
}

impl<T> Drop for Reusable<T> {
    fn drop(&mut self) {
        self.take_back();
    }
}

/// Gives the kernel `advice` for the whole pages inside the room of `rows`, which no other block
/// shares.
///
/// # Errors
///
/// Returns the error of `madvise` where the kernel refuses, and an error of kind `InvalidData`
/// where the page size the kernel reports is no power of two.
fn advise<T>(rows: &mut Vec<T>, advice: c_int) -> io::Result<()> {
    let page_bytes = usize::try_from(unsafe { getpagesize() }).map_err(io::Error::other)?;
    if !page_bytes.is_power_of_two() {
        return Err(io::ErrorKind::InvalidData.into());
    }

    let room = rows.as_mut_ptr().cast::<u8>();
    let pages = whole_pages(room.addr(), rows.capacity() * size_of::<T>(), page_bytes);
    if pages.is_empty() {
        return Ok(());
    }

    let first = room.wrapping_add(pages.start - room.addr());
    let status = unsafe { madvise(first.cast(), pages.len(), advice) };

    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The addresses of the whole pages of `page_bytes` inside the `bytes` from `first`, empty where
/// there is none. A page the room only partly covers is left out, since another block may hold
/// the rest of it.
fn whole_pages(first: usize, bytes: usize, page_bytes: usize) -> Range<usize> {
    assert!(page_bytes.is_power_of_two());
    let pages_first = first.next_multiple_of(page_bytes);
    // Floors, and comes before `pages_first` where the room holds no whole page.
    let pages_end = (first + bytes) / page_bytes * page_bytes;

    pages_first..pages_end.max(pages_first)
}

#[cfg(test)]
pub(super) mod tests;
