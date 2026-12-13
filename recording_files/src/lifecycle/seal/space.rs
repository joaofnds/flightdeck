//! A seal gets one more chance on a full disk. Spending the reserve stops appends
//! until retention or the user has made room for the next seal too.
use std::io;
use std::os::unix::fs::MetadataExt;

use super::{Build, Failure, Name, Notice, PassStep, SealEnd, Sealer, Steps};

use crate::lifecycle::reserve::{BASE_BYTES, fill};

impl<Builder: Build> Sealer<Builder> {
    pub(super) fn seal(&mut self, name: &Name, steps: Steps<'_>) -> Result<SealEnd, Failure> {
        let result = self.seal_once(name, steps);
        let Err(Failure::Io(error)) = &result else {
            return result;
        };
        // Only a kernel refusal can be helped by releasing blocks. The isolation
        // directory's entry limit also reports StorageFull but has no OS error.
        if error.raw_os_error().is_none()
            || !matches!(
                error.kind(),
                io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
            )
        {
            return result;
        }
        self.shared.reserve.report(Some(error.kind()));
        self.shared.reserve.release()?;
        let reserve = Name::text("reserve");
        match self.root.remove(&reserve) {
            Ok(()) => self.seal_once(name, steps),
            Err(error) if error.kind() == io::ErrorKind::NotFound => result,
            Err(error) => {
                self.notice(Notice::Failed {
                    step: PassStep::Reserve,
                    error: error.kind(),
                });
                result
            }
        }
    }

    /// Never unlink history on a cutoff that the next reader cannot see.
    pub(super) fn publish_clock(&self) -> io::Result<()> {
        match self.clock.write(&self.root) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
                ) =>
            {
                self.shared.reserve.report(Some(error.kind()));
                self.shared.reserve.release()?;
                self.root.remove(&Name::text("reserve"))?;
                self.clock.write(&self.root)
            }
            result => result,
        }
    }

    pub(super) fn reserve_keep(&mut self) {
        let error = self.reserve_ensure().err().map(|error| error.kind());
        self.shared.reserve.report(error);
        if let Some(error) = error {
            self.notice(Notice::Failed {
                step: PassStep::Reserve,
                error,
            });
        }
    }

    fn reserve_ensure(&self) -> io::Result<()> {
        let name = Name::text("reserve");
        let file = match self.root.create_file(&name) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let existing = self.root.open_regular(&name)?;
                let metadata = existing.metadata()?;
                let length = metadata.len();
                if length == BASE_BYTES && metadata.blocks().saturating_mul(512) >= BASE_BYTES {
                    return Ok(());
                }
                // A crash during creation may leave only some of the blocks.
                if length > BASE_BYTES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                drop(existing);
                self.root.remove(&name)?;
                self.root.create_file(&name)?
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = fill(&file, 0, BASE_BYTES) {
            drop(file);
            self.root.remove(&name)?;
            return Err(error);
        }
        Ok(())
    }
}
