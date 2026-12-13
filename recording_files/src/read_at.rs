//! Reads at an offset, from a file with `pread` or from bytes in memory, so a decoder reads a
//! file through buffers it owns and never through a mapping, which a file truncated under it
//! would turn into SIGBUS (docs/recording-format.md, Every read checks its bytes and bounds).
use std::fs::File;
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};

use crate::convert::{u64_from_usize, usize_from_u64};

pub trait ReadAt {
    /// Only files on the recording volume can certify a directory entry.
    fn inode(&self) -> io::Result<Option<u64>> {
        Ok(None)
    }

    /// The bytes there are to read.
    fn length(&self) -> io::Result<u64>;

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize>;

    /// Fills `buffer` from `offset`, or fails where the source ends first. The reads are bounded
    /// by the buffer's length, since each read returns at least one byte or ends the loop.
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()> {
        let mut filled = 0;
        for _read in 0..=buffer.len() {
            if filled == buffer.len() {
                return Ok(());
            }
            let position = offset
                .checked_add(u64_from_usize(filled))
                .ok_or(io::ErrorKind::InvalidInput)?;
            match ReadAt::read_at(self, &mut buffer[filled..], position) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => filled = filled.strict_add(count),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

impl ReadAt for File {
    fn inode(&self) -> io::Result<Option<u64>> {
        self.metadata().map(|metadata| Some(metadata.ino()))
    }

    fn length(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        FileExt::read_at(self, buffer, offset)
    }
}

impl ReadAt for [u8] {
    fn length(&self) -> io::Result<u64> {
        Ok(u64_from_usize(self.len()))
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        let start = usize_from_u64(offset.min(u64_from_usize(self.len())));
        let count = buffer.len().min(self.len().strict_sub(start));
        buffer[..count].copy_from_slice(&self[start..start.strict_add(count)]);
        Ok(count)
    }
}
