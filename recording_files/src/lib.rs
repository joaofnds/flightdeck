//! The recording's files, as docs/recording-format.md lays them out: the records the recording
//! process appends each second, the minute files a seal writes, the hour files of ended hours,
//! and the checks every reader makes before it uses a byte of them.
mod crc;

pub use crc::{crc32c, crc32c_append};
