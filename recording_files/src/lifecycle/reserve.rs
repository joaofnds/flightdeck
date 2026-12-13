//! A private, unlinked file adds space for large seals. Open it before the
//! first part, after checking there is room for a temporary and a new part.
//! Closing the recorder returns its blocks even if the process crashes.
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use super::{Directory, Outcome};
use crate::bounds::FILE_BYTES_MAX;
use crate::convert::u64_from_usize;
use crate::names::minute_temp_name;

pub(super) const BASE_BYTES: u64 = 1024 * 1024;
static ZEROS: [u8; 64 * 1024] = [0; 64 * 1024];

const READY: u8 = 0;
const FULL: u8 = 1;
const UNAVAILABLE: u8 = 2;

#[derive(Debug, Default)]
pub(super) struct Reserve {
    state: AtomicU8,
    file: OnceLock<Mutex<File>>,
    bytes: AtomicU64,
}

impl Reserve {
    pub(super) fn report(&self, error: Option<io::ErrorKind>) {
        let state = match error {
            None => READY,
            Some(io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded) => FULL,
            Some(_) => UNAVAILABLE,
        };
        self.state.store(state, Ordering::Release);
    }

    pub(super) fn pause(&self) -> Option<Outcome> {
        match self.state.load(Ordering::Acquire) {
            READY => None,
            FULL => Some(Outcome::Paused),
            UNAVAILABLE => Some(Outcome::ReserveUnavailable),
            _ => unreachable!("only the sealer sets the reserve state"),
        }
    }

    pub(super) fn prepare(&self, open: &Directory, run: [u8; 16]) -> io::Result<()> {
        if self.file.get().is_none() {
            // A crash between creation and unlink leaves an ordinary temporary
            // for startup to remove. A run never issues part u32::MAX.
            let name = minute_temp_name(0, run, u32::MAX, 0);
            let file = open.create_file(&name)?;
            open.remove(&name)?;
            self.file
                .set(Mutex::new(file))
                .map_err(|_| io::ErrorKind::AlreadyExists)?;
        }
        Ok(())
    }

    fn grow(&self, length: u64) -> io::Result<()> {
        // Budget twice the compressed input for columns and summaries, up to
        // the format limit. A larger expansion still leaves its source intact.
        let target = length.saturating_mul(2).min(u64_from_usize(FILE_BYTES_MAX));
        let extra = target.saturating_sub(BASE_BYTES);
        let held = self.bytes.load(Ordering::Acquire);
        if extra <= held {
            return Ok(());
        }
        let Some(file) = self.file.get() else {
            unreachable!("a reserve precedes the first append");
        };
        let guard = file.lock().map_err(|_| io::ErrorKind::Other)?;
        let needed = extra.div_ceil(BASE_BYTES).strict_mul(BASE_BYTES);
        let start = self.bytes.load(Ordering::Acquire);
        if let Err(error) = fill(&guard, start, needed) {
            guard.set_len(start)?;
            return Err(error);
        }
        self.bytes.store(needed, Ordering::Release);
        Ok(())
    }

    pub(super) fn release(&self) -> io::Result<()> {
        if let Some(file) = self.file.get() {
            let guard = file.lock().map_err(|_| io::ErrorKind::Other)?;
            guard.set_len(0)?;
            self.bytes.store(0, Ordering::Release);
        }
        Ok(())
    }
}

pub(super) fn fill(file: &File, start: u64, end: u64) -> io::Result<()> {
    let chunk = u64_from_usize(ZEROS.len());
    assert!(end.is_multiple_of(chunk));
    assert!(start.is_multiple_of(chunk));
    for index in start.strict_div(chunk)..end.strict_div(chunk) {
        file.write_all_at(&ZEROS, index.strict_mul(chunk))?;
    }
    if file.metadata()?.blocks().saturating_mul(512) < end {
        return Err(io::ErrorKind::StorageFull.into());
    }
    Ok(())
}

/// Refuse the record before writing any piece whose seal space did not fit.
/// The ordinary append failure path rewinds the earlier pieces of that tick.
pub(super) struct ReservedWrite<'part> {
    pub file: &'part mut File,
    pub length: u64,
    pub reserve: &'part Reserve,
}

impl Write for ReservedWrite<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.reserve
            .grow(self.length.strict_add(u64_from_usize(bytes.len())))?;
        let written = self.file.write(bytes)?;
        self.length = self.length.strict_add(u64_from_usize(written));
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
