//! A build of one hour or day file in a process of its own (docs/recording-format.md, What the
//! recording process allocates). The recording process starts it for each build and it exits
//! after, so a build's pages go back to macOS when it ends, and a build that fails or crashes
//! costs that build alone, which the seal tries again.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::ReadError;
use crate::column::open_checked;
use crate::period::{DayBuilder, HourBuilder, LeftOut, Period, PeriodFile, PeriodName};

/// `F_FULLFSYNC` of macOS's `sys/fcntl.h`: the drive writes its cache out before the call
/// returns, which `fsync` alone does not ask of it.
const F_FULLFSYNC: i32 = 51;
/// `O_NOFOLLOW` of `sys/fcntl.h`.
const O_NOFOLLOW: i32 = 0x0100;

unsafe extern "C" {
    fn fcntl(descriptor: i32, command: i32, ...) -> i32;
}

pub(crate) mod pace;
#[cfg(test)]
mod tests;

pub(crate) use pace::pace_keep;
pub use pace::{Clock, Pace};

/// Builds the file of `period` starting at `start`, stamped `stamp`, from the files at `inputs`,
/// into a new file at `output`, synced to the disk. An input that cannot be opened or read fails
/// the build, and leaves `output` for the seal that asked for it to delete, which reports a
/// deletion that fails apart from the build's failure; one that fails its checks is left out and
/// counted, with the `inputs_past_bound` the listing left out. The build rests as `pace` asks,
/// or not at all where there is none.
pub fn build_file(
    period: Period,
    inputs: &[PathBuf],
    name: PeriodName,
    inputs_past_bound: u64,
    output: &Path,
    pace: Option<&Rc<Pace>>,
) -> io::Result<LeftOut> {
    let files: Vec<File> = inputs
        .iter()
        .map(|path| open_checked(path))
        .collect::<io::Result<_>>()?;
    let sources: Vec<&File> = files.iter().collect();
    // Mode 600, refusing a link, as every file of the recording (docs/recording-format.md,
    // Modes).
    let mut out = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(output)?;

    build_file_written(period, &sources, name, inputs_past_bound, (&mut out, pace))
}

/// Builds the file into `out`, syncs it to the disk and reads back all it holds.
fn build_file_written(
    period: Period,
    sources: &[&File],
    name: PeriodName,
    inputs_past_bound: u64,
    (out, pace): (&mut File, Option<&Rc<Pace>>),
) -> io::Result<LeftOut> {
    let left_out = match period {
        Period::Hour => HourBuilder::hour().paced(pace.cloned()).build_counted(
            sources,
            name,
            inputs_past_bound,
            out,
        )?,
        Period::Day => DayBuilder::day().paced(pace.cloned()).build_counted(
            sources,
            name,
            inputs_past_bound,
            out,
        )?,
    };
    // SAFETY: `fcntl` with `F_FULLFSYNC` takes no argument and touches no memory of ours.
    if unsafe { fcntl(out.as_raw_fd(), F_FULLFSYNC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    PeriodFile::read(out, period)
        .and_then(|mut written| written.read_back(out, pace.map(Rc::as_ref)))
        .map_err(|error| match error {
            ReadError::Refused => io::ErrorKind::InvalidData.into(),
            ReadError::Unreadable(kind) => io::Error::from(kind),
        })?;
    Ok(left_out)
}
