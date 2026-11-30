//! A read-only private mapping of a saved file, which the streaming input decodes from and a path
//! scan hands Polars as its source.
use std::fs::File;
use std::os::fd::AsRawFd;

use crate::{Error, Result};

const PROT_READ: i32 = 1;
const MAP_PRIVATE: i32 = 2;

/// A read-only private mapping of a file's first bytes, which the engine also hands Polars as a
/// scan's source.
pub(in crate::engine) struct ReadMapping {
    address: *mut std::ffi::c_void,
    length: usize,
}
// SAFETY: the mapping is read-only, private and owned by this value alone, so it may move to
// whichever thread drops it, as a path scan's source does when the engine's source cache, which
// keeps it for as long as the source stays registered, lets it go on another thread.
unsafe impl Send for ReadMapping {}
// SAFETY: no thread writes through a read-only mapping, so Polars' threads may read it at once for
// as long as the cache keeps it. Two cases fall outside this: a page the kernel drops is read back
// from disk, which may return other bytes, and a read past the end of a file truncated under the
// mapping raises SIGBUS, which TASK-216 tracks. A write to the file after the mapping is made
// changed none of its pages, read or not, when measured on macOS 27, though POSIX leaves it
// unspecified.
unsafe impl Sync for ReadMapping {}
impl AsRef<[u8]> for ReadMapping {
    fn as_ref(&self) -> &[u8] {
        self.bytes()
    }
}
impl ReadMapping {
    pub(in crate::engine) fn new(file: &File, bytes: u64) -> Result<Self> {
        #[cfg(test)]
        let bytes = MAP_TEST_EXTENT.with(std::cell::Cell::take).unwrap_or(bytes);
        let length = usize::try_from(bytes).map_err(|_| Error::Bound("table mapping"))?;
        // SAFETY: a null hint lets the kernel choose the address, so the call touches no memory
        // Rust owns, and the descriptor stays open for the call.
        let address = unsafe {
            mmap(
                std::ptr::null_mut(),
                length,
                PROT_READ,
                MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if address.addr() == usize::MAX {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Self { address, length })
    }
    pub(in crate::engine) fn bytes(&self) -> &[u8] {
        // SAFETY: `address` starts a readable mapping of `length` bytes that stays mapped until
        // `unmap`, which takes `&mut self`, so it outlives every slice borrowed from `self`. A
        // retired mapping has a length of zero, so its slice reads nothing.
        unsafe { std::slice::from_raw_parts(self.address.cast(), self.length) }
    }
    pub(in crate::engine) fn retire(mut self) -> Result<()> {
        self.unmap()?;
        Ok(())
    }
    /// Unmaps the mapping once, leaving a length of zero so that a later drop unmaps nothing.
    fn unmap(&mut self) -> std::io::Result<()> {
        assert!(self.length > 0);
        // SAFETY: `address` and `length` are those `mmap` returned, and the length of zero this
        // leaves keeps the range from being unmapped twice.
        let result = unsafe { munmap(self.address, self.length) };
        self.length = 0;
        if result == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}
impl Drop for ReadMapping {
    fn drop(&mut self) {
        // Retire also on a decoder error before the explicit retirement point.
        if self.length > 0
            && let Err(error) = self.unmap()
        {
            collector::diagnostics::error(format_args!("table unmap: {error}"));
        }
    }
}

unsafe extern "C" {
    fn mmap(
        address: *mut std::ffi::c_void,
        length: usize,
        protection: i32,
        flags: i32,
        descriptor: i32,
        offset: i64,
    ) -> *mut std::ffi::c_void;
    fn munmap(address: *mut std::ffi::c_void, length: usize) -> i32;
}

#[cfg(test)]
thread_local! {
    // The extent the next mapping takes in place of the file's, for a test of a refused mapping.
    pub(in crate::engine) static MAP_TEST_EXTENT: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
}
