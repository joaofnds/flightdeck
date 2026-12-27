//! The recording's files, as docs/recording-format.md lays them out: the records the recording
//! process appends each second, the minute files a seal writes, the hour files of ended hours,
//! and the checks every reader makes before it uses a byte of them.
// A file's bytes reach every integer step of this crate, and an overflow there aborts the
// process that reads the file, so every step is checked against the file or asserts what the code
// itself guarantees (docs/recording-format.md, Every read checks its bytes and bounds).
#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]
#[cfg(test)]
mod allocator_count;
pub mod apps;
pub mod bounds;
pub mod build_process;
pub mod column;
pub mod compression;
mod convert;
mod crc;
pub mod directory;
pub mod exit;
pub mod facts;
#[cfg(feature = "fixtures")]
pub mod full_disk;
#[cfg(test)]
mod held_minute;
#[cfg(test)]
mod hostile_tests;
mod interner;
pub mod level;
pub mod lifecycle;
pub mod lines;
pub mod machine;
pub mod minute;
pub mod names;
pub mod open_file;
#[cfg(feature = "fixtures")]
pub mod overnight;
#[cfg(feature = "fixtures")]
pub mod parts;
pub mod period;
#[cfg(test)]
mod property_tests;
pub mod read;
mod read_at;
pub mod retention;
pub mod second;
mod sparse;
pub mod stated;
pub mod steps;
pub mod summary;
#[cfg(test)]
mod test_files;
pub mod varint;
pub mod work;

pub use crc::crc32c;
pub use read_at::ReadAt;

type CleanupReporter = fn(&'static str, &std::io::Error);
static CLEANUP_ERROR: std::sync::OnceLock<CleanupReporter> = std::sync::OnceLock::new();

/// Install the recorder's nonblocking writer for errors reported by destructors.
pub fn report_cleanup_errors(report: CleanupReporter) {
    assert!(CLEANUP_ERROR.set(report).is_ok());
}

fn cleanup_error(action: &'static str, error: &std::io::Error) {
    if let Some(report) = CLEANUP_ERROR.get() {
        report(action, error);
    } else {
        eprintln!("{action} failed with {error}");
    }
}

/// What every decoder returns for bytes it will not use: a value past a bound, past the end of
/// its buffer, or past the range of its type, a CRC that differs, or an encoding it does not
/// know. A reader draws what the refused bytes held as a gap, and never panics on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal;

/// Why a read of a file gave no value: its bytes failed a check, which a reader draws as a gap
/// and a build leaves out, or the file could not be read, which a caller tries again rather than
/// take for damage, since the bytes may be whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    Refused,
    Unreadable(std::io::ErrorKind),
}

/// Bytes a check refused are data that is not valid, which an operation that refuses them reports
/// as such.
impl From<Refusal> for std::io::Error {
    fn from(_: Refusal) -> Self {
        std::io::ErrorKind::InvalidData.into()
    }
}

impl From<Refusal> for ReadError {
    fn from(_: Refusal) -> Self {
        Self::Refused
    }
}

impl ReadError {
    /// The error of a failed read of a file: a short read, of a file shorter than its checked
    /// header said, is damage, and any other failure leaves the bytes unknown.
    #[must_use]
    pub fn of(error: &std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            Self::Refused
        } else {
            Self::Unreadable(error.kind())
        }
    }
}
