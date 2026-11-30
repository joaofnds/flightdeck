//! The CRC32C a seal records for each file of a sealed minute.
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::Arc;

use crate::resources::ByteBudget;

#[cfg(test)]
mod tests;

#[cfg(not(all(target_arch = "aarch64", target_feature = "crc")))]
compile_error!("the CRC32C of a sealed minute's files needs the aarch64 CRC instructions");

/// What a read of a saved file checks the file's bytes against before a parser sees them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileCrc(Check);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    /// The CRC32C the seal recorded of a sealed minute's file, which only a manifest a seal
    /// wrote holds.
    Recorded(u32),
    /// A file of an attempt, which no seal has recorded yet, so it is read as it is.
    Attempt,
}

impl FileCrc {
    pub(crate) fn recorded(crc: u32) -> Self {
        Self(Check::Recorded(crc))
    }

    /// The check of a file an attempt wrote, for the routes that read an attempt's files before
    /// any seal recorded their CRCs. The tidy test counts these calls.
    pub(crate) fn attempt() -> Self {
        Self(Check::Attempt)
    }

    /// A file no seal recorded, for another crate's tests, which read files they wrote.
    #[cfg(feature = "fixtures")]
    #[must_use]
    pub fn unsealed() -> Self {
        Self(Check::Attempt)
    }

    /// Refuses `bytes` unless they are the bytes the seal recorded.
    pub(crate) fn check(self, bytes: &[u8]) -> io::Result<()> {
        match self.0 {
            Check::Recorded(crc) if crc32c(bytes) != crc => Err(changed_after_seal_error()),
            Check::Recorded(_) | Check::Attempt => Ok(()),
        }
    }

    /// Refuses `file` unless its bytes, read whole, are the bytes the seal recorded.
    pub(crate) fn check_file(self, file: &File, budget: &Arc<ByteBudget>) -> io::Result<()> {
        match self.0 {
            Check::Recorded(crc) if crc32c_of_file(file, budget)? != crc => {
                Err(changed_after_seal_error())
            }
            Check::Recorded(_) | Check::Attempt => Ok(()),
        }
    }
}

/// A saved minute's file whose bytes are not those its seal recorded.
#[derive(Debug)]
struct ChangedAfterSeal;

impl std::fmt::Display for ChangedAfterSeal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a saved minute's file changed after it was sealed")
    }
}

impl std::error::Error for ChangedAfterSeal {}

/// The refusal of a saved minute's file whose bytes changed after its seal, the one error every
/// read of such a file returns.
#[must_use]
pub fn changed_after_seal_error() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, ChangedAfterSeal)
}

/// Whether `error` refuses a saved minute's file whose bytes changed after its seal, which no
/// parser returns.
#[must_use]
pub fn changed_after_seal(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidData
        && error
            .get_ref()
            .is_some_and(<dyn std::error::Error + Send + Sync>::is::<ChangedAfterSeal>)
}

/// The bytes a file's CRC is read in at a time, so the read's memory does not grow with the file.
const PIECE_BYTES: usize = 64 * 1024;

/// The CRC32C of the whole of `file`, read from its start in pieces through one buffer that
/// `budget` holds for the read.
pub(crate) fn crc32c_of_file(file: &File, budget: &Arc<ByteBudget>) -> io::Result<u32> {
    let length = file.metadata()?.len();
    let _piece_reservation = budget
        .reserve(PIECE_BYTES)
        .ok_or_else(|| io::Error::from(io::ErrorKind::OutOfMemory))?;
    let mut piece = vec![0; PIECE_BYTES];

    crc32c_of_file_pieces(length, &mut piece, |piece, offset| {
        file.read_at(piece, offset)
    })
}

/// The CRC32C of the `length` bytes `read_at` gives from offset zero, read through `piece`. A
/// read past `length` is a file that grew while it was read, and is refused.
fn crc32c_of_file_pieces(
    length: u64,
    piece: &mut [u8],
    mut read_at: impl FnMut(&mut [u8], u64) -> io::Result<usize>,
) -> io::Result<u32> {
    assert!(!piece.is_empty());
    let pieces_max = length.div_ceil(collector::u64_from_usize(piece.len())) + 1;
    let mut crc = 0;
    let mut offset = 0;
    for _piece in 0..pieces_max {
        if offset == length {
            return Ok(crc);
        }
        let count = read_at(piece, offset)?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        crc = crc32c_append(crc, &piece[..count]);
        offset += collector::u64_from_usize(count);
    }

    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "a file grew while its CRC was read",
    ))
}

/// The CRC32C, the Castagnoli CRC of RFC 3720, of `bytes`.
#[must_use]
pub fn crc32c(bytes: &[u8]) -> u32 {
    crc32c_append(0, bytes)
}

/// The CRC32C of the bytes `crc` covers followed by `bytes`, so a file read in pieces gives the
/// CRC32C of its whole. The instructions' register starts and ends inverted.
#[must_use]
fn crc32c_append(crc: u32, bytes: &[u8]) -> u32 {
    let (words, rest) = bytes.as_chunks::<8>();
    let mut register = !crc;
    for word in words {
        // SAFETY: the crate compiles only where the CRC instructions are enabled, as the
        // compile_error above holds it to.
        register = unsafe { std::arch::aarch64::__crc32cd(register, u64::from_le_bytes(*word)) };
    }
    for &byte in rest {
        // SAFETY: as above.
        register = unsafe { std::arch::aarch64::__crc32cb(register, byte) };
    }

    !register
}
