//! A seal gets one more chance on a full disk. Spending the reserve stops appends
//! until retention or the user has made room for the next seal too.
use std::io;
use std::os::unix::fs::MetadataExt;

use super::{Build, Directory, Failure, Name, Notice, PassStep, SealEnd, Sealer, Shared, Steps};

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
    pub(super) fn publish_cutoff(&mut self) -> bool {
        if let Err(error) = self.publish_clock() {
            self.notice(Notice::Failed {
                step: PassStep::ClockWrite,
                error: error.kind(),
            });
            return false;
        }
        true
    }

    fn publish_clock(&self) -> io::Result<()> {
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

/// Cleanup can spend the base reserve even while the next summary is being built.
pub(super) fn remove_with_reserve(
    root: &Directory,
    shared: &Shared,
    mut remove: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    match remove() {
        Err(error) if error.kind() == io::ErrorKind::StorageFull => {
            shared.reserve.report(Some(error.kind()));
            match root.remove(&Name::text("reserve")) {
                Ok(()) => remove(),
                Err(_) => Err(error),
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directory::tests::Scratch;
    use crate::lifecycle::{Outcome, Recording, harness::recording_path};

    #[test]
    fn cleanup_pauses_appends_before_retrying_with_the_base_reserve() {
        // Goal: a builder's failed cleanup cannot leave the appender using the reserve.
        // Method: refuse the first unlink, then inspect the shared state on the retry.
        let scratch = Scratch::new("cleanup-reserve");
        let path = recording_path(&scratch.0);
        let recording = Recording::open(&path).unwrap();
        let root = recording.root();
        let shared = Shared::new();
        root.create_file(&Name::text("reserve")).unwrap();
        let mut attempts = 0;
        remove_with_reserve(root, &shared, || {
            attempts += 1;
            if attempts == 1 {
                assert_eq!(shared.reserve.pause(), None);
                return Err(io::ErrorKind::StorageFull.into());
            }
            assert_eq!(shared.reserve.pause(), Some(Outcome::Paused));
            assert!(!path.join("reserve").exists());
            Ok(())
        })
        .unwrap();
        assert_eq!(attempts, 2);
    }
}
