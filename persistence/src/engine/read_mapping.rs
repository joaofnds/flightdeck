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
    pub(in crate::engine) address: *mut std::ffi::c_void,
    length: usize,
}
// SAFETY: the mapping is read-only, private and owned by this value alone, so it may move to
// whichever thread drops it, as a path scan's source does when the engine's source cache, which
// keeps it for as long as the source stays registered, lets it go on another thread.
unsafe impl Send for ReadMapping {}
// SAFETY: no thread writes through a read-only mapping, so Polars' threads may read it at once for
// as long as the cache keeps it. Left out, as the card that checks a file's CRC through it names:
// a write by another process to the file shows through the pages the mapping has not touched,
// and a file truncated under it raises SIGBUS on a read past its end (TASK-216).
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
        unsafe { std::slice::from_raw_parts(self.address.cast(), self.length) }
    }
    pub(in crate::engine) fn retire(mut self) -> Result<()> {
        let result = unsafe { munmap(self.address, self.length) };
        if result != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        self.length = 0;
        Ok(())
    }
}
impl Drop for ReadMapping {
    fn drop(&mut self) {
        if self.length > 0 {
            // Retire also on a decoder error before the explicit retirement point.
            let result = unsafe { munmap(self.address, self.length) };
            if result != 0 {
                collector::diagnostics::error(format_args!(
                    "table unmap: {}",
                    std::io::Error::last_os_error()
                ));
            }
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
