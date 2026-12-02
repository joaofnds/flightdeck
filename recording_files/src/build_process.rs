//! A seal of one open file, or a build of one hour or day file, in a process of its own
//! (docs/recording-format.md, What the recording process allocates). The recording process
//! starts it for each seal or build and it exits after, so its pages go back to macOS when it
//! ends, and one that fails or crashes costs that seal or build alone, which the seal thread
//! tries again.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::column::open_checked;
use crate::directory::{Directory, Synced, file_sync};
use crate::minute::MinuteEncoder;
use crate::names::{Name, minute_temp_name, name_parse};
use crate::open_file::{DecodedFile, OpenFileReader};
use crate::period::{DayBuilder, HourBuilder, LeftOut, Period, PeriodName};
use crate::retention::{STAMP_MAX, stamp_of};

/// `F_FULLFSYNC` of macOS's `sys/fcntl.h`: the drive writes its cache out before the call
/// returns, which `fsync` alone does not ask of it.
const F_FULLFSYNC: i32 = 51;
/// `O_NOFOLLOW` of `sys/fcntl.h`.
const O_NOFOLLOW: i32 = 0x0100;

unsafe extern "C" {
    fn fcntl(descriptor: i32, command: i32, ...) -> i32;
}

#[cfg(test)]
mod tests;

/// What the recording process tells a seal about its own clock: the boot it runs in, and the
/// retention clock's stamp now, which stamps a minute of another boot (docs/recording-format.md,
/// Retention).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamping {
    pub boot: u128,
    pub clock_stamp: u64,
}

/// What a seal of an open file did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sealed {
    /// The file holds no whole second, so no minute is saved.
    Empty,
    /// The minute file is written beside the open file under its temporary name, stamped
    /// `stamp`, and synced as `synced` says. `place` is the newest second's place on the
    /// retention clock, to which the recording process raises its clock where the minute is of
    /// another boot.
    Written {
        stamp: u64,
        place: u64,
        synced: Synced,
    },
    /// The newest second's place passes the retention clock's range, which no run of the clock
    /// gives, so the header is not one the process wrote and nothing is written.
    PastRange,
}

/// Seals open files into minute files through a reader, a decoded file and an encoder taken
/// when it is made, so the builder process holds a seal's room and the recording process never
/// does.
pub struct MinuteSeal {
    reader: OpenFileReader,
    decoded: DecodedFile,
    encoder: MinuteEncoder,
}

impl MinuteSeal {
    #[must_use]
    pub fn new() -> Self {
        Self {
            reader: OpenFileReader::new(),
            decoded: DecodedFile::new(),
            encoder: MinuteEncoder::new(),
        }
    }

    /// Reads the open file `name` of `directory` up to its last whole second and writes its
    /// minute file beside it under the minute's temporary name, synced, replacing a temporary
    /// file an earlier try left there. A read that fails, rather than meeting a record that
    /// fails a check, fails the seal, so it is tried again rather than cut at a torn tail. So
    /// does a header this builder cannot read or that names another file than `name`, since the
    /// sealer read it and checked it against `name` before asking for the seal: a builder of
    /// another build may read it otherwise, and calling the minute empty would delete it. A
    /// seal that fails may leave its temporary file, which the sealer deletes.
    pub fn seal(
        &mut self,
        directory: &Directory,
        name: &Name,
        stamping: Stamping,
    ) -> io::Result<Sealed> {
        let file = directory.open_file(name)?;
        let recovered = self.reader.read(&file, &mut self.decoded);
        drop(file);
        if let Some(kind) = recovered.unreadable {
            return Err(kind.into());
        }
        let identity = self.decoded.identity();
        let named =
            name_parse("open", name.as_str()).and_then(|parsed| parsed.open_check(&identity));
        if !recovered.header || named.is_err() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let Some(newest) = self.decoded.seconds.last() else {
            return Ok(Sealed::Empty);
        };
        let place = stamp_of(self.decoded.retention_offset_ns, newest.tick.continuous_ns);
        if place > STAMP_MAX {
            return Ok(Sealed::PastRange);
        }
        let stamp = if self.decoded.boot == stamping.boot {
            place
        } else {
            place.max(stamping.clock_stamp)
        };
        let temporary = minute_temp_name(identity.wall_minute, identity.run, identity.part, stamp);
        remove_quietly(directory, &temporary)?;
        let synced = self.seal_written(directory, &temporary, stamp)?;
        Ok(Sealed::Written {
            stamp,
            place,
            synced,
        })
    }

    /// Writes the decoded minute stamped `stamp` to a new file `temporary` of `directory` and
    /// syncs it.
    fn seal_written(
        &mut self,
        directory: &Directory,
        temporary: &Name,
        stamp: u64,
    ) -> io::Result<Synced> {
        let mut out = directory.create_file(temporary)?;
        self.encoder.encode(&self.decoded, stamp, &mut out)?;
        file_sync(&out)
    }
}

impl Default for MinuteSeal {
    fn default() -> Self {
        Self::new()
    }
}

/// Removes `name` from `directory` where it is there.
fn remove_quietly(directory: &Directory, name: &Name) -> io::Result<()> {
    match directory.remove(name) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Builds the file of `period` starting at `start`, stamped `stamp`, from the files at `inputs`,
/// into a new file at `output`, synced to the disk. An input that cannot be opened or read fails
/// the build, which may leave `output` for the sealer to delete; one that fails its checks is
/// left out and counted, with the `inputs_past_bound` the listing left out.
pub fn build_file(
    period: Period,
    inputs: &[PathBuf],
    name: PeriodName,
    inputs_past_bound: u64,
    output: &Path,
) -> io::Result<LeftOut> {
    let files: Vec<File> = inputs
        .iter()
        .map(|path| open_checked(path))
        .collect::<io::Result<_>>()?;
    let sources: Vec<&File> = files.iter().collect();
    // Mode 600, refusing a link, as every file of the recording (docs/recording-format.md,
    // Modes).
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(output)?;

    build_file_written(period, &sources, name, inputs_past_bound, &mut out)
}

/// Builds the file into `out` and syncs it to the disk.
fn build_file_written(
    period: Period,
    sources: &[&File],
    name: PeriodName,
    inputs_past_bound: u64,
    out: &mut File,
) -> io::Result<LeftOut> {
    let left_out = match period {
        Period::Hour => HourBuilder::hour().build_counted(sources, name, inputs_past_bound, out)?,
        Period::Day => DayBuilder::day().build_counted(sources, name, inputs_past_bound, out)?,
    };
    // SAFETY: `fcntl` with `F_FULLFSYNC` takes no argument and touches no memory of ours.
    if unsafe { fcntl(out.as_raw_fd(), F_FULLFSYNC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(left_out)
}
