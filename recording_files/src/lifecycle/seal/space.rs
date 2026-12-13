//! A seal gets one more chance on a full disk. Spending the reserve stops appends
//! until retention or the user has made room for the next seal too.
use std::io::{self, Write};
use std::sync::atomic::Ordering;

use super::{Build, Failure, Name, Notice, PassStep, SealEnd, Sealer, Steps};

const RESERVE_BYTES: u64 = 1024 * 1024;
static RESERVE_ZEROS: [u8; 64 * 1024] = [0; 64 * 1024];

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
        self.shared.awaiting_reserve.store(true, Ordering::Release);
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

    pub(super) fn reserve_keep(&mut self) {
        let kept = self.reserve_ensure();
        self.shared
            .awaiting_reserve
            .store(kept.is_err(), Ordering::Release);
        if let Err(error) = kept {
            self.notice(Notice::Failed {
                step: PassStep::Reserve,
                error: error.kind(),
            });
        }
    }

    fn reserve_ensure(&self) -> io::Result<()> {
        let name = Name::text("reserve");
        let mut file = match self.root.create_file(&name) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let existing = self.root.open_regular(&name)?;
                let length = existing.metadata()?.len();
                if length == RESERVE_BYTES {
                    return Ok(());
                }
                // A crash during creation may leave only some of the blocks.
                if length > RESERVE_BYTES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                drop(existing);
                self.root.remove(&name)?;
                self.root.create_file(&name)?
            }
            Err(error) => return Err(error),
        };
        for _chunk in 0..16 {
            if let Err(error) = file.write_all(&RESERVE_ZEROS) {
                drop(file);
                self.root.remove(&name)?;
                return Err(error);
            }
        }
        Ok(())
    }
}
