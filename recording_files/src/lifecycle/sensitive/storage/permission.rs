//! A minute archive cannot authorize itself. Only opt-in creates the separate
//! permission file. A writer may replace its access marker, never this file.
use super::{
    DEVICE, Directory, Error, File, Layout, Name, RecordingLock, Source, Storage, crc32c,
    file_sync, owned_private,
};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

/// Everything a permission holds but its checksum.
const FIELDS: usize = 53;
const PERMISSION_BYTES: usize = FIELDS + 4;
// This bit is set only by a Settings opt-in. The same directory inode
// moved from a trial must never authorize recording every process.
const SETTINGS: u8 = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::lifecycle::sensitive) struct Recording {
    pub identity: (u64, u64),
    pub application: bool,
}

// The app uses "recording" and the controlled trials use "files". A standalone
// archive cannot later acquire an ordinary recording, or choose between two.
pub(super) fn recording(parent: &Directory) -> Result<Option<Recording>, Error> {
    let mut found = None;
    for name in ["recording", "files"] {
        let files = match parent.open_real_directory(&Name::text(name)) {
            Ok(files) => files,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if found.is_some() || !owned_private(files.file())? {
            return Err(Error::Denied);
        }
        let metadata = files.file().metadata()?;
        found = Some(Recording {
            identity: (metadata.dev(), metadata.ino()),
            application: name == "recording",
        });
    }
    Ok(found)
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
    pub(in crate::lifecycle::sensitive) fn choice(
        self,
        parent: &Directory,
    ) -> Result<Option<u128>, Error> {
        if !owned_private(parent.file())? {
            return Err(Error::Denied);
        }
        let recording = recording(parent)?;
        if !recording.is_some_and(|recording| recording.application) {
            return Ok(None);
        }
        let identity = Storage::<()>::identity(parent, self, Layout::Minutes)?;
        Ok(permission(parent, self, &identity, recording)?.map(|(_, grant)| grant))
    }

    pub(super) fn permission_present(self, parent: &Directory) -> Result<bool, Error> {
        match parent.open_regular(&self.permission_name()) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    fn permission_name(self) -> Name {
        Name::text(match self {
            Source::Files => "allow-files",
            Source::Network => "allow-network",
        })
    }

    pub(super) fn withdraw_in(self, parent: &Directory) -> Result<(), Error> {
        match parent.remove(&self.permission_name()) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(Error::PendingDeletion),
        }
        parent.sync().map_err(|_| Error::PendingDeletion)?;
        Ok(())
    }
}

impl Locked {
    fn withdraw(&self) -> Result<(), Error> {
        self.source.withdraw_in(&self.parent)
    }
}

impl<Guard> Storage<Guard> {
    pub(in crate::lifecycle::sensitive) fn withdrawn(&self) -> bool {
        self.lock.withdrawn.load(Ordering::Acquire)
    }
}

impl Storage {
    // Settings can withdraw independently of the scanner's in-memory flag.
    // A held writer must check the same grant and recording as the card.
    pub(in crate::lifecycle::sensitive) fn authorized(&self, grant: u128) -> bool {
        self.layout != Layout::Minutes
            || (self
                .permission()
                .is_ok_and(|permission| permission.is_some_and(|(_, current)| current == grant))
                && recording(&self.lock.parent) == Ok(self.recording))
    }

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

// The identity includes source, layout and the parent's device and inode.
fn permission_fields(
    parent: &Directory,
    identity: &[u8; 17],
    recording: Option<Recording>,
    grant: u128,
) -> Result<[u8; FIELDS], Error> {
    let mut bytes = [0; FIELDS];
    bytes[..17].copy_from_slice(identity);
    bytes[17..21].copy_from_slice(&parent.file().metadata()?.uid().to_le_bytes());
    bytes[21..37].copy_from_slice(&grant.to_le_bytes());
    if let Some(recording) = recording {
        if recording.application {
            bytes[0] |= SETTINGS;
        }
        let (device, inode) = recording.identity;
        bytes[37..45].copy_from_slice(&device.to_le_bytes());
        bytes[45..53].copy_from_slice(&inode.to_le_bytes());
    }
    Ok(bytes)
}

/// Whether two permissions agree on everything but the devices of the parent and the recording,
/// which macOS can number anew when the Mac restarts.
fn same_permission(saved: &[u8; FIELDS], expected: &[u8; FIELDS]) -> bool {
    saved[..DEVICE.start] == expected[..DEVICE.start]
        && saved[DEVICE.end..37] == expected[DEVICE.end..37]
        && saved[45..] == expected[45..]
}

fn permission(
    parent: &Directory,
    source: Source,
    identity: &[u8; 17],
    recording: Option<Recording>,
) -> Result<Option<(File, u128)>, Error> {
    let Some((file, saved)) = read(parent, &source.permission_name())? else {
        return Ok(None);
    };
    let grant = super::wide(&saved[21..37]);
    let expected = permission_fields(parent, identity, recording, grant)?;
    if grant == 0 || !same_permission(&saved, &expected) {
        return Ok(None);
    }
    Ok(Some((file, grant)))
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
        let fields = permission_fields(&self.lock.parent, &self.identity, self.recording, grant)?;
        file.write_all(&fields)?;
        file.write_all(&crc32c(&fields).to_le_bytes())?;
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
        permission(
            &self.lock.parent,
            self.source,
            &self.identity,
            self.recording,
        )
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
            expected: permission_fields(&self.lock.parent, &self.identity, self.recording, grant)?,
            recording: self.recording,
        }))
    }
}

pub(in crate::lifecycle::sensitive) struct Permission {
    parent: Directory,
    source: Source,
    expected: [u8; FIELDS],
    recording: Option<Recording>,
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
            .is_some_and(|(_, saved)| same_permission(&saved, &self.expected))
            && recording(&self.parent)? == self.recording)
    }
}

// A held card and a new reader must reject the same unsafe or incomplete file.
fn read(parent: &Directory, name: &Name) -> Result<Option<(File, [u8; FIELDS])>, Error> {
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
    let mut fields = [0; FIELDS];
    let mut check = [0; 4];
    file.read_exact(&mut fields)?;
    file.read_exact(&mut check)?;
    if check != crc32c(&fields).to_le_bytes() {
        return Ok(None);
    }
    Ok(Some((file, fields)))
}
