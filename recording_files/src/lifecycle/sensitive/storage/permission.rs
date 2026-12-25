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

const PERMISSION_BYTES: usize = 57;

// A standalone archive has no ordinary recording. Creating a "files" directory
// later must never confer the right to inspect an earlier grant.
pub(super) fn recording(parent: &Directory) -> Result<Option<(u64, u64)>, Error> {
    let files = match parent.open_real_directory(&Name::text("files")) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !owned_private(files.file())? {
        return Err(Error::Denied);
    }
    let metadata = files.file().metadata()?;
    Ok(Some((metadata.dev(), metadata.ino())))
}

pub(super) struct Locked<Guard = RecordingLock> {
    pub(super) _lock: Guard,
    pub(super) parent: Directory,
    pub(super) source: Source,
    pub(super) withdrawn: AtomicBool,
}

/// May cancel this writer's permission even while its data queue is blocked.
/// A stale handle cannot take the lock away from a later grant.
pub struct Withdrawal {
    lock: Weak<Locked>,
    permission: Permission,
}

impl Withdrawal {
    /// Check the original grant and recording independently of the replaceable
    /// access record. Once missing, a restored marker cannot restart this writer.
    #[must_use]
    pub fn authorized(&self) -> bool {
        let Some(current) = self.lock.upgrade() else {
            return false;
        };
        if self.permission.valid() != Ok(true) {
            current.withdrawn.store(true, Ordering::Release);
        }
        !current.withdrawn.load(Ordering::Acquire)
    }

    pub fn withdraw(&self) -> Result<(), Error> {
        let current = self.lock.upgrade().ok_or(Error::Denied)?;
        current.withdrawn.store(true, Ordering::Release);
        current.withdraw()
    }
}

impl Source {
    fn permission_name(self) -> Name {
        Name::text(match self {
            Source::Files => "allow-files",
            Source::Network => "allow-network",
        })
    }
}

impl Locked {
    fn withdraw(&self) -> Result<(), Error> {
        match self.parent.remove(&self.source.permission_name()) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(Error::PendingDeletion),
        }
        self.parent.sync().map_err(|_| Error::PendingDeletion)?;
        Ok(())
    }
}

impl<Guard> Storage<Guard> {
    pub(in crate::lifecycle::sensitive) fn withdrawn(&self) -> bool {
        self.lock.withdrawn.load(Ordering::Acquire)
    }
}

impl Storage {
    pub(in crate::lifecycle::sensitive) fn withdrawal(
        &mut self,
        grant: u128,
    ) -> Result<Withdrawal, Error> {
        if self.layout != Layout::Minutes || self.withdrawn() {
            return Err(Error::Denied);
        }
        // The scanner must own the only cancellation handle. A caller that
        // kept one cannot transfer this store to a running scanner.
        if Arc::get_mut(&mut self.lock).is_none() {
            return Err(Error::Busy);
        }
        Ok(Withdrawal {
            lock: Arc::downgrade(&self.lock),
            permission: self.permission_witness(grant)?.ok_or(Error::Denied)?,
        })
    }

    pub(in crate::lifecycle::sensitive) fn withdraw(&self) -> Result<(), Error> {
        if self.layout == Layout::Minutes {
            self.lock.withdraw()?;
        }
        Ok(())
    }
}

impl<Guard> Storage<Guard> {
    // The identity includes source, layout and the parent's device and inode.
    fn permission_bytes(&self, grant: u128) -> Result<[u8; PERMISSION_BYTES], Error> {
        let mut bytes = [0; PERMISSION_BYTES];
        bytes[..17].copy_from_slice(&self.identity);
        bytes[17..21].copy_from_slice(&self.lock.parent.file().metadata()?.uid().to_le_bytes());
        bytes[21..37].copy_from_slice(&grant.to_le_bytes());
        if let Some((device, inode)) = self.recording {
            bytes[37..45].copy_from_slice(&device.to_le_bytes());
            bytes[45..53].copy_from_slice(&inode.to_le_bytes());
        }
        let check = crc32c(&bytes[..53]);
        bytes[53..].copy_from_slice(&check.to_le_bytes());
        Ok(bytes)
    }
}

impl Storage {
    pub(in crate::lifecycle::sensitive) fn allow(&self, grant: u128) -> Result<(), Error> {
        assert!(self.layout == Layout::Minutes);
        assert_ne!(grant, 0);
        let mut file = self
            .lock
            .parent
            .create_file(&self.source.permission_name())?;
        self.private(&file)?;
        file.write_all(&self.permission_bytes(grant)?)?;
        file_sync(&file)?;
        self.lock.parent.sync()?;
        Ok(())
    }
}

impl<Guard> Storage<Guard> {
    pub(in crate::lifecycle::sensitive) fn permission(
        &self,
    ) -> Result<Option<(File, u128)>, Error> {
        assert!(self.layout == Layout::Minutes);
        if self.withdrawn() {
            return Ok(None);
        }
        let Some((file, bytes)) = read(&self.lock.parent, &self.source.permission_name())? else {
            return Ok(None);
        };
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
            source: self.source,
            expected: self.permission_bytes(grant)?,
            recording: self.recording,
        }))
    }
}

pub(in crate::lifecycle::sensitive) struct Permission {
    parent: Directory,
    source: Source,
    expected: [u8; PERMISSION_BYTES],
    recording: Option<(u64, u64)>,
}

impl Permission {
    // The writer can die after a hold was opened, without replacing access.
    pub(in crate::lifecycle::sensitive) fn check_staging(&self) -> Result<(), Error> {
        let directory = self.parent.open_real_directory(&self.source.name())?;
        if Storage::<()>::changing(&directory)? {
            return Err(Error::Denied);
        }
        match Storage::<()>::publishing(&directory) {
            Err(Error::Missing) => Ok(()),
            result => result,
        }
    }

    pub(in crate::lifecycle::sensitive) fn inspect(&self) -> Result<Storage<()>, Error> {
        Storage::inspect(&self.parent, self.source)
    }

    pub(in crate::lifecycle::sensitive) fn valid(&self) -> Result<bool, Error> {
        Ok(read(&self.parent, &self.source.permission_name())?
            .is_some_and(|(_, bytes)| bytes == self.expected)
            && recording(&self.parent)? == self.recording)
    }
}

// A held card and a new reader must reject the same unsafe or incomplete file.
fn read(parent: &Directory, name: &Name) -> Result<Option<(File, [u8; PERMISSION_BYTES])>, Error> {
    if !owned_private(parent.file())? {
        return Ok(None);
    }
    let mut file = match parent.open_regular(name) {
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
    if file.metadata()?.len() != crate::convert::u64_from_usize(PERMISSION_BYTES) {
        return Ok(None);
    }
    match Storage::<()>::private_in(parent, &file) {
        Ok(()) => {}
        Err(Error::Denied) => return Ok(None),
        Err(error) => return Err(error),
    }
    let mut bytes = [0; PERMISSION_BYTES];
    file.read_exact(&mut bytes)?;
    Ok(Some((file, bytes)))
}
