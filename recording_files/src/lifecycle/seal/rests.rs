//! Rests between the reads and writes of a pass's seals, so that no one second pays for sealing a
//! whole minute (docs/recording-format.md, Which thread seals).
use std::io;

use crate::build_process::Pace;
use crate::column::WriteAt;
use crate::lifecycle::PASS_PERIOD_SECONDS;
use crate::read_at::ReadAt;
use crate::retention::NANOSECONDS_PER_SECOND;

/// How long into a pass its seals rest, three quarters of the time to the next one. What is left of
/// them then runs at once, so that a pass ends before the next is due whatever its minutes hold.
const WITHIN_NS: u64 = PASS_PERIOD_SECONDS * NANOSECONDS_PER_SECOND / 4 * 3;

/// The pace the seals of a pass keep, where the sealer was given one.
#[derive(Default)]
pub(super) struct Rests {
    pace: Option<Pace>,
    /// The awake time at which the pass under way stops resting.
    end_ns: u64,
}

impl Rests {
    pub(super) fn at(pace: Pace) -> Self {
        Self {
            pace: Some(pace),
            end_ns: 0,
        }
    }

    /// Lets the pass that starts now rest, for its own work alone.
    pub(super) fn begin(&mut self) {
        if let Some(pace) = &self.pace {
            pace.restart();
            self.end_ns = pace.awake_ns().strict_add(WITHIN_NS);
        }
    }

    /// `file`, with any rest the seal owes taken before each read or write of it.
    pub(super) const fn before<Inner>(&self, file: Inner) -> Paced<'_, Inner> {
        Paced { rests: self, file }
    }

    fn keep(&self) -> io::Result<()> {
        match &self.pace {
            Some(pace) => pace.keep_until(self.end_ns),
            None => Ok(()),
        }
    }
}

pub(super) struct Paced<'rests, Inner> {
    rests: &'rests Rests,
    file: Inner,
}

impl<Inner> Paced<'_, Inner> {
    pub(super) fn into_inner(self) -> Inner {
        self.file
    }
}

impl<Inner: ReadAt> ReadAt for Paced<'_, &Inner> {
    fn inode(&self) -> io::Result<Option<u64>> {
        self.file.inode()
    }

    fn length(&self) -> io::Result<u64> {
        self.file.length()
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        self.rests.keep()?;
        self.file.read_at(buffer, offset)
    }
}

impl<Inner: WriteAt> WriteAt for Paced<'_, Inner> {
    fn write_all_at(&mut self, bytes: &[u8], offset: u64) -> io::Result<()> {
        self.rests.keep()?;
        self.file.write_all_at(bytes, offset)
    }
}
