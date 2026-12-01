//! A build of one hour or day file in a process of its own (docs/recording-format.md, What the
//! recording process allocates). The recording process starts it for each build and it exits
//! after, so a build's pages go back to macOS when it ends, and a build that fails or crashes
//! costs that build alone, which the seal tries again.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use crate::column::open_checked;
use crate::period::{DayBuilder, HourBuilder, LeftOut, Period};

/// `F_FULLFSYNC` of macOS's `sys/fcntl.h`: the drive writes its cache out before the call
/// returns, which `fsync` alone does not ask of it.
const F_FULLFSYNC: i32 = 51;

unsafe extern "C" {
    fn fcntl(descriptor: i32, command: i32, ...) -> i32;
}

#[cfg(test)]
mod tests;

/// Builds the file of `period` starting at `start`, stamped `stamp`, from the files at `inputs`,
/// into a new file at `output`, synced to the disk. An input that cannot be opened or read fails
/// the build, and `output` is then removed; one that fails its checks is left out and counted.
pub fn build_file(
    period: Period,
    inputs: &[PathBuf],
    start_and_stamp: (u64, u64),
    output: &Path,
) -> io::Result<LeftOut> {
    let files: Vec<File> = inputs
        .iter()
        .map(|path| open_checked(path))
        .collect::<io::Result<_>>()?;
    let sources: Vec<&File> = files.iter().collect();
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;

    let built = build_file_written(period, &sources, start_and_stamp, &mut out);

    match built {
        Ok(left_out) => Ok(left_out),
        Err(error) => {
            drop(out);
            std::fs::remove_file(output)?;
            Err(error)
        }
    }
}

/// Builds the file into `out` and syncs it to the disk.
fn build_file_written(
    period: Period,
    sources: &[&File],
    start_and_stamp: (u64, u64),
    out: &mut File,
) -> io::Result<LeftOut> {
    let left_out = match period {
        Period::Hour => HourBuilder::hour().build(sources, start_and_stamp, out)?,
        Period::Day => DayBuilder::day().build(sources, start_and_stamp, out)?,
    };
    // SAFETY: `fcntl` with `F_FULLFSYNC` takes no argument and touches no memory of ours.
    if unsafe { fcntl(out.as_raw_fd(), F_FULLFSYNC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(left_out)
}
