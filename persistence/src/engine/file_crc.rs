//! The CRC32C a seal records for each file of a sealed minute.
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

#[cfg(test)]
mod tests;

#[cfg(not(all(target_arch = "aarch64", target_feature = "crc")))]
compile_error!("the CRC32C of a sealed minute's files needs the aarch64 CRC instructions");

/// The bytes a file's CRC is read in at a time, so the read's memory does not grow with the file.
const PIECE_BYTES: usize = 64 * 1024;

/// The CRC32C of the whole of `file`, read from its start in pieces.
pub(crate) fn crc32c_of_file(file: &File) -> io::Result<u32> {
    let length = file.metadata()?.len();
    let pieces_max = length.div_ceil(collector::u64_from_usize(PIECE_BYTES)) + 1;
    let mut piece = vec![0; PIECE_BYTES];
    let mut crc = 0;
    let mut offset = 0;
    for _piece in 0..pieces_max {
        if offset == length {
            return Ok(crc);
        }
        let count = file.read_at(&mut piece, offset)?;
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
pub fn crc32c_append(crc: u32, bytes: &[u8]) -> u32 {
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
