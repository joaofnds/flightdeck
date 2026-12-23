//! A minute archive cannot authorize itself. Only opt-in creates the separate
//! permission file. A writer may replace its access marker, never this file.
use super::{
    Directory, Error, File, Layout, Name, RecordingLock, Source, Storage, crc32c, file_sync,
    owned_private,
};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

pub(super) struct Locked {
    pub(super) _lock: RecordingLock,
    pub(super) parent: Directory,
    pub(super) source: Source,
    pub(super) withdrawn: AtomicBool,
}

/// May cancel this writer's permission even while its data queue is blocked.
/// A stale handle cannot take the lock away from a later grant.
pub struct Withdrawal(Weak<Locked>);

impl Withdrawal {
    pub fn withdraw(&self) -> Result<(), Error> {
        let current = self.0.upgrade().ok_or(Error::Denied)?;
        current.withdrawn.store(true, Ordering::Release);
        current.withdraw()
    }
}

impl Locked {
    fn name(&self) -> Name {
        Name::text(match self.source {
            Source::Files => "allow-files",
            Source::Network => "allow-network",
        })
    }

    fn withdraw(&self) -> Result<(), Error> {
        match self.parent.remove(&self.name()) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(Error::PendingDeletion),
        }
        self.parent.sync().map_err(|_| Error::PendingDeletion)?;
        Ok(())
    }
}

impl Storage {
    pub(in crate::lifecycle::sensitive) fn withdrawn(&self) -> bool {
        self.lock.withdrawn.load(Ordering::Acquire)
    }

    pub(in crate::lifecycle::sensitive) fn withdrawal(&mut self) -> Result<Withdrawal, Error> {
        if self.layout != Layout::Minutes || self.withdrawn() {
            return Err(Error::Denied);
        }
        // The scanner must own the only cancellation handle. A caller that
        // kept one cannot transfer this store to a running scanner.
        if Arc::get_mut(&mut self.lock).is_none() {
            return Err(Error::Busy);
        }
        Ok(Withdrawal(Arc::downgrade(&self.lock)))
    }

    pub(in crate::lifecycle::sensitive) fn withdraw(&self) -> Result<(), Error> {
        if self.layout == Layout::Minutes {
            self.lock.withdraw()?;
        }
        Ok(())
    }

    // The identity includes source, layout and the parent's device and inode.
    fn permission_bytes(&self, grant: u128) -> Result<[u8; 41], Error> {
        let mut bytes = [0; 41];
        bytes[..17].copy_from_slice(&self.identity);
        bytes[17..21].copy_from_slice(&self.lock.parent.file().metadata()?.uid().to_le_bytes());
        bytes[21..37].copy_from_slice(&grant.to_le_bytes());
        let check = crc32c(&bytes[..37]);
        bytes[37..].copy_from_slice(&check.to_le_bytes());
        Ok(bytes)
    }

    pub(in crate::lifecycle::sensitive) fn allow(&self, grant: u128) -> Result<(), Error> {
        assert!(self.layout == Layout::Minutes);
        assert_ne!(grant, 0);
        let mut file = self.lock.parent.create_file(&self.lock.name())?;
        self.private(&file)?;
        file.write_all(&self.permission_bytes(grant)?)?;
        file_sync(&file)?;
        self.lock.parent.sync()?;
        Ok(())
    }

    pub(in crate::lifecycle::sensitive) fn permission(
        &self,
    ) -> Result<Option<(File, u128)>, Error> {
        assert!(self.layout == Layout::Minutes);
        if self.withdrawn() || !owned_private(self.lock.parent.file())? {
            return Ok(None);
        }
        let mut file = match self.lock.parent.open_regular(&self.lock.name()) {
            Ok(file) => file,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        let mut bytes = [0; 41];
        if file.metadata()?.len() != 41 {
            return Ok(None);
        }
        match self.private(&file) {
            Ok(()) => {}
            Err(Error::Denied) => return Ok(None),
            Err(error) => return Err(error),
        }
        file.read_exact(&mut bytes)?;
        let grant = super::wide(&bytes[21..37]);
        if grant == 0 || bytes != self.permission_bytes(grant)? {
            return Ok(None);
        }
        Ok(Some((file, grant)))
    }

    pub(in crate::lifecycle::sensitive) fn permission_witness(
        &self,
        grant: u128,
    ) -> Result<Option<Permission>, Error> {
        if self.layout != Layout::Minutes {
            return Ok(None);
        }
        Ok(Some(Permission {
            parent: self.lock.parent.duplicate()?,
            name: self.lock.name(),
            expected: self.permission_bytes(grant)?,
        }))
    }
}

pub(in crate::lifecycle::sensitive) struct Permission {
    parent: Directory,
    name: Name,
    expected: [u8; 41],
}

impl Permission {
    pub(in crate::lifecycle::sensitive) fn valid(&self) -> Result<bool, Error> {
        let mut file = self.parent.open_regular(&self.name)?;
        Storage::private_in(&self.parent, &file)?;
        let mut bytes = [0; 41];
        file.read_exact(&mut bytes)?;
        Ok(bytes == self.expected
            && file.metadata()?.len() == 41
            && owned_private(self.parent.file())?)
    }
}
