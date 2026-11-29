//! The CRC32C a seal records for each file of a sealed minute.

#[cfg(test)]
mod tests;

#[cfg(not(all(target_arch = "aarch64", target_feature = "crc")))]
compile_error!("the CRC32C of a sealed minute's files needs the aarch64 CRC instructions");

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
