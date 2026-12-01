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
pub mod column;
pub mod compression;
mod convert;
mod crc;
pub mod frames;
#[cfg(test)]
mod hostile_tests;
mod interner;
pub mod level;
pub mod machine;
pub mod minute;
pub mod names;
pub mod open_file;
pub mod period;
#[cfg(test)]
mod property_tests;
mod read_at;
pub mod second;
pub mod summary;
#[cfg(test)]
mod test_files;
pub mod varint;

pub use crc::{crc32c, crc32c_append};
pub use read_at::ReadAt;

/// What every decoder returns for bytes it will not use: a value past a bound, past the end of
/// its buffer, or past the range of its type, a CRC that differs, or an encoding it does not
/// know. A reader draws what the refused bytes held as a gap, and never panics on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal;
