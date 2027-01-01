//! Separate directories per choice. Only the access record and complete,
//! independently expiring observations can survive a successful maintenance pass.
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;

use super::descriptors::minutes;
use super::{Error, Source};
use crate::convert::u64_from_usize;
use crate::crc32c;
use crate::directory::{Directory, Listing, file_sync};
use crate::lifecycle::{RecordingLock, acl, owned_private};
use crate::names::Name;
use crate::retention::RetentionPeriod;

mod checked;
mod permission;
pub use checked::Checked;
use permission::Locked;
pub(super) use permission::Permission;
pub use permission::Withdrawal;

// A descriptor slot holds one immutable list and a replaceable file of observations.
pub(super) const SLOTS: usize = 128;
/// The most minutes one choice keeps: twelve hours of them, and room for those a restart splits.
const MINUTES_MAX: usize = 768;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    Single,
    Lists,
    Minutes,
}

impl Layout {
    fn payload_max(self) -> usize {
        match self {
            Self::Single | Self::Lists => PAYLOAD_MAX,
            Self::Minutes => MINUTE_MAX,
        }
    }

    fn files(self) -> usize {
        match self {
            Self::Single => SLOTS,
            Self::Lists => 2 * SLOTS,
            Self::Minutes => MINUTES_MAX,
        }
    }
}

const LIST_TAG: u8 = 4;
const MINUTE_TAG: u8 = 8;
pub(super) const PAYLOAD_MAX: usize = 32 * 1024;
pub(super) const MINUTE_MAX: usize = 512 * 1024;
const RESERVE: u64 = 1024 * 1024;
const _: () = assert!(RESERVE < Source::Files.allocated_max());
const _: () = assert!(RESERVE < Source::Network.allocated_max());
const ACCESS: &str = "access";
const PROGRESS: &str = ".progress.tmp";
const PENDING: &str = "pending";
/// Where a saved identity names the parent folder's device. No reader compares it, since macOS can
/// give a volume another number when the Mac restarts, and the inode alone names the folder. It is
/// still written for release 0.8.31, which compares it.
const DEVICE: std::ops::Range<usize> = 1..9;

pub(super) struct Storage<Guard = RecordingLock> {
    directory: Directory,
    lock: Arc<Locked<Guard>>,
    pub(super) identity: [u8; 17],
    pub(super) recording: Option<permission::Recording>,
    listing: Listing,
    /// The disk blocks of each minute checked or sealed since this archive was opened. Only the cut
    /// changes a minute's file, so a minute is checked again once the cut is near it, and no save
    /// reads a full history.
    blocks: HashMap<u64, u64>,
    /// The minutes checked or sealed by this opening and the earlier ones of the same caller, for
    /// the next to read only what changed.
    pub(super) checked: Checked,
    /// The minute this writer sealed last and its last scan, so the next save need not read it.
    pub(super) newest: Option<(u64, minutes::End)>,
    pub(super) layout: Layout,
    pub(super) source: Source,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Access {
    pub grant: u128,
    pub boot: u128,
    pub granted_ns: u64,
    pub last_ns: u64,
    pub earliest_ns: u64,
    pub period: RetentionPeriod,
    pub stopped: bool,
}

impl Source {
    /// The most room this choice's files take on the disk. Lists of open files need more than lists
    /// of sockets to keep twelve busy hours.
    #[must_use]
    pub const fn allocated_max(self) -> u64 {
        match self {
            Self::Files => 128 * 1024 * 1024,
            Self::Network => 64 * 1024 * 1024,
        }
    }

    pub(super) fn name(self) -> Name {
        Name::text(match self {
            Self::Files => "trial-paths",
            Self::Network => "trial-peers",
        })
    }
}

impl Storage {
    pub fn open(parent: &Directory, source: Source, layout: Layout) -> Result<Self, Error> {
        Self::ensure_directory(parent, source)?;
        let storage = Self::open_existing(parent, source, layout)?;
        if storage.is_application() {
            return Err(Error::Denied);
        }
        Ok(storage)
    }

    // Serialize Settings changes independently of a long-lived writer.
    // Opening "." gives each caller its own lock, even on a shared handle.
    pub(super) fn settings_lock(parent: &Directory) -> Result<RecordingLock, Error> {
        let directory = parent.open_real_directory(&Name::text("."))?;
        let file = directory.file().try_clone()?;
        file.try_lock().map_err(|_| Error::Busy)?;
        Ok(RecordingLock::new(file))
    }

    pub(super) fn application(
        parent: &Directory,
        source: Source,
        create: bool,
        expected: Option<(u64, u64)>,
    ) -> Result<Self, Error> {
        if create {
            Self::ensure_directory(parent, source)?;
        }
        let storage = Self::open_existing(parent, source, Layout::Minutes)?;
        storage.check_application(expected)?;
        Ok(storage)
    }

    fn open_existing(parent: &Directory, source: Source, layout: Layout) -> Result<Self, Error> {
        let mut storage = Self::locked(parent, source, layout)?;
        if layout == Layout::Minutes {
            storage.recording = permission::recording(parent)?;
        }
        Ok(storage)
    }

    fn ensure_directory(parent: &Directory, source: Source) -> Result<(), Error> {
        if !owned_private(parent.file())? {
            return Err(Error::Denied);
        }
        let name = source.name();
        match parent.make_directory(&name) {
            Ok(()) => {
                parent.sync()?;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    // Erasing private data must work even when the ordinary recording
    // is missing, replaced by a link, or no longer owner-only.
    pub(super) fn erase_minutes(parent: &Directory, source: Source) -> Result<(), Error> {
        Self::ensure_directory(parent, source)?;
        Self::locked(parent, source, Layout::Minutes)?.erase()
    }

    // Permission belongs to the parent. Withdraw even if the worker has
    // the archive locked or the archive itself cannot be opened safely.
    pub(super) fn disable(parent: &Directory, source: Source) -> Result<(), Error> {
        if !owned_private(parent.file())? {
            return Err(Error::Denied);
        }
        match Self::locked(parent, source, Layout::Minutes) {
            Ok(mut storage) => storage.erase(),
            Err(Error::Missing) => source.withdraw_in(parent),
            Err(_) => {
                source.withdraw_in(parent)?;
                Err(Error::PendingDeletion)
            }
        }
    }

    fn locked(parent: &Directory, source: Source, layout: Layout) -> Result<Self, Error> {
        Self::existing(parent, source, layout, |directory| {
            let lock = directory.file().try_clone()?;
            lock.try_lock().map_err(|_| Error::Busy)?;
            Ok(RecordingLock::new(lock))
        })
    }
}

// Only Storage<RecordingLock> has write, cleanup or permission-changing operations.
impl Storage<()> {
    pub(super) fn inspect(parent: &Directory, source: Source) -> Result<Self, Error> {
        let mut storage = Self::existing(parent, source, Layout::Minutes, |_| Ok(()))?;
        storage.recording = permission::recording(parent)?;
        Ok(storage)
    }

    pub(super) fn deletion_pending(parent: &Directory, source: Source) -> Result<bool, Error> {
        if source.choice(parent)?.is_some() {
            return Ok(false);
        }
        let mut storage = match Self::inspect(parent, source) {
            Ok(storage) => storage,
            Err(Error::Missing) => return source.permission_present(parent),
            Err(Error::Denied) => return Ok(true),
            Err(error) => return Err(error),
        };
        // A single entry, even an unknown name that cleanup refused to
        // remove, is enough to rule out a completed withdrawal.
        let entries = storage
            .listing
            .list(&storage.directory, 0, |_| unreachable!())?;
        Ok(entries.past_bound || source.permission_present(parent)?)
    }
}

impl<Guard> Storage<Guard> {
    pub(super) fn is_application(&self) -> bool {
        self.recording
            .is_some_and(|recording| recording.application)
    }

    pub(super) fn check_application(&self, expected: Option<(u64, u64)>) -> Result<(), Error> {
        let recording = self.recording.ok_or(Error::Denied)?;
        if !recording.application || expected.is_some_and(|identity| identity != recording.identity)
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    fn identity(parent: &Directory, source: Source, layout: Layout) -> Result<[u8; 17], Error> {
        let metadata = parent.file().metadata()?;
        let mut identity = [0; 17];
        identity[0] = u8::from(source == Source::Network)
            | match layout {
                Layout::Single => 0,
                Layout::Lists => LIST_TAG,
                Layout::Minutes => MINUTE_TAG,
            };
        identity[1..9].copy_from_slice(&metadata.dev().to_le_bytes());
        identity[9..].copy_from_slice(&metadata.ino().to_le_bytes());
        Ok(identity)
    }

    fn existing(
        parent: &Directory,
        source: Source,
        layout: Layout,
        guard: impl FnOnce(&Directory) -> Result<Guard, Error>,
    ) -> Result<Self, Error> {
        if !owned_private(parent.file())? {
            return Err(Error::Denied);
        }
        let directory = parent.open_real_directory(&source.name())?;
        if !owned_private(directory.file())? {
            return Err(Error::Denied);
        }
        let lock = guard(&directory)?;
        Ok(Self {
            directory,
            lock: Arc::new(Locked {
                _lock: lock,
                parent: parent.duplicate()?,
                withdrawn: std::sync::atomic::AtomicBool::new(false),
                source,
            }),
            identity: Self::identity(parent, source, layout)?,
            recording: None,
            listing: Listing::new(),
            blocks: HashMap::new(),
            checked: Checked::default(),
            newest: None,
            layout,
            source,
        })
    }

    fn private(&self, file: &File) -> Result<(), Error> {
        Self::private_in(&self.directory, file)
    }

    fn private_in(directory: &Directory, file: &File) -> Result<(), Error> {
        let metadata = file.metadata()?;
        if metadata.uid() != directory.file().metadata()?.uid()
            || metadata.mode() & 0o777 != 0o600
            || metadata.nlink() != 1
            || acl::acl_carried(file)?
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    fn read(&self, name: &Name) -> Result<Vec<u8>, Error> {
        let file = self.directory.open_regular(name)?;
        self.private(&file)?;
        let mut bytes = Vec::new();
        file.take(u64_from_usize(self.layout.payload_max().strict_add(128)))
            .read_to_end(&mut bytes)?;
        let end = bytes.len().checked_sub(4).ok_or(Error::Damaged)?;
        let mut expected = self.identity;
        if name.as_str() != ACCESS {
            expected[0] |= 2;
        }
        if end < expected.len() || bytes[end..] != crc32c(&bytes[..end]).to_le_bytes() {
            return Err(Error::Damaged);
        }
        expected[DEVICE].copy_from_slice(&bytes[DEVICE]);
        // Opening a different fixture format must not revoke a valid grant.
        if name.as_str() == ACCESS
            && bytes[0] ^ expected[0] == LIST_TAG ^ MINUTE_TAG
            && bytes[1..17] == expected[1..]
        {
            return Err(Error::Denied);
        }
        if bytes[..17] != expected {
            return Err(Error::Damaged);
        }
        bytes.truncate(end);
        Ok(bytes)
    }
}

impl Storage {
    fn write(&self, name: &Name, parts: &[&[u8]]) -> Result<File, Error> {
        let mut bytes = self.identity.to_vec();
        if name.as_str() == PENDING {
            bytes[0] |= 2;
        }
        for part in parts {
            bytes.extend_from_slice(part);
        }
        bytes.extend_from_slice(&crc32c(&bytes).to_le_bytes());
        let mut file = if self.layout == Layout::Minutes && name.as_str() == PENDING {
            self.directory.create_locked(name)?
        } else {
            self.directory.create_file(name)?
        };
        self.private(&file)?;
        file.write_all(&bytes)?;
        file_sync(&file)?;
        Ok(file)
    }
}

impl<Guard> Storage<Guard> {
    pub fn marker(&self) -> Result<File, Error> {
        let marker = self.directory.open_regular(&Name::text(ACCESS))?;
        self.private(&marker)?;
        Ok(marker)
    }

    fn changing(directory: &Directory) -> Result<bool, Error> {
        match directory.open_regular(&Name::text(ACCESS).temporary()) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    // An interrupted access change provides no authority to reuse old rows.
    pub fn saved(&self) -> Result<Option<Access>, Error> {
        if Self::changing(&self.directory)? {
            return Ok(None);
        }
        let name = Name::text(ACCESS);
        let bytes = match self.read(&name) {
            Ok(bytes) => bytes,
            Err(Error::Missing | Error::Damaged) => return Ok(None),
            Err(error) => return Err(error),
        };
        if bytes.len() != 82 || bytes[73] > 1 {
            return Ok(None);
        }
        let Some(period) = RetentionPeriod::from_seconds(word(&bytes[65..73])) else {
            return Ok(None);
        };
        let grant = wide(&bytes[17..33]);
        if self.layout == Layout::Minutes
            && self
                .permission()?
                .is_none_or(|(_, allowed)| allowed != grant)
        {
            return Ok(None);
        }
        Ok(Some(Access {
            grant,
            boot: wide(&bytes[33..49]),
            granted_ns: word(&bytes[74..82]),
            last_ns: word(&bytes[49..57]),
            earliest_ns: word(&bytes[57..65]),
            period,
            stopped: bytes[73] == 1,
        }))
    }
}

impl Storage {
    pub(super) fn erase(&mut self) -> Result<(), Error> {
        let withdrawn = self.withdraw();
        let saved = self.save(None);
        let cleaned = self.clean(None);
        withdrawn
            .and(saved)
            .and(cleaned)
            .map_err(|_| Error::PendingDeletion)
    }

    // A restart recomputes expiry from the committed period and the current clock.
    // An interrupted refresh or stop therefore needs no veto on the old access record.
    pub(super) fn advance(&mut self, current: &mut Access, next: Access) -> Result<(), Error> {
        assert_eq!(current.grant, next.grant);
        assert_eq!(current.boot, next.boot);
        assert_eq!(current.granted_ns, next.granted_ns);
        assert_eq!(current.period, next.period);
        // A card refuses a record whose cut is past a minute still there, so the minutes go first.
        // Where one stays, the record then closes the history, and the caller learns of the
        // minute even if the record fails too, since it has to delete it later.
        let cleaned = self.clean(Some(&next)).map_err(|_| Error::PendingDeletion);
        if let Err(error) = self.progress(&next) {
            return cleaned.and(Err(error));
        }
        *current = next;
        let synced = self.directory.sync();
        cleaned?;
        synced?;
        Ok(())
    }

    /// Replaces the access record of a choice made before the Mac restarted. What the choice saved
    /// goes first, so an interruption leaves the old record, and the next start does all of this
    /// again.
    pub(super) fn carry_over(&mut self, next: &Access) -> Result<(), Error> {
        assert!(self.is_application());
        self.clean(None).map_err(|_| Error::PendingDeletion)?;
        self.progress(next)?;
        self.directory.sync()?;
        Ok(())
    }

    fn progress(&self, next: &Access) -> Result<(), Error> {
        let temporary = Name::text(PROGRESS);
        if let Err(error) = self.replace_access(&temporary, next) {
            self.remove(&temporary)?;
            return Err(error);
        }
        Ok(())
    }

    fn replace_access(&self, temporary: &Name, state: &Access) -> Result<(), Error> {
        if !owned_private(self.directory.file())? {
            return Err(Error::Denied);
        }
        self.write(
            temporary,
            &[
                &state.grant.to_le_bytes(),
                &state.boot.to_le_bytes(),
                &state.last_ns.to_le_bytes(),
                &state.earliest_ns.to_le_bytes(),
                &state.period.seconds().to_le_bytes(),
                &[u8::from(state.stopped)],
                &state.granted_ns.to_le_bytes(),
            ],
        )?;
        self.directory
            .rename(temporary, &self.directory, &Name::text(ACCESS))?;
        Ok(())
    }

    pub fn save(&self, access: Option<&Access>) -> Result<(), Error> {
        let name = Name::text(ACCESS);
        let temporary = name.temporary();
        if let Some(state) = access {
            self.replace_access(&temporary, state)?;
        } else {
            if !owned_private(self.directory.file())? {
                return Err(Error::Denied);
            }
            // The temporary record vetoes the old grant. Keep that veto
            // until the old access record is durably gone.
            self.remove(&name)?;
            self.directory.sync()?;
            self.remove(&temporary)?;
            if self.layout == Layout::Minutes {
                self.remove(&Name::text(PROGRESS))?;
            }
        }
        self.directory.sync()?;
        Ok(())
    }

    pub(super) fn remove(&self, name: &Name) -> Result<(), Error> {
        match self.directory.remove(name) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

impl<Guard> Storage<Guard> {
    // No names from disk reach a removal. Only canonical decimal numbers
    // and fixed staging names belong to this archive.
    pub fn times(&mut self) -> Result<(Vec<u64>, bool), Error> {
        let mut times = Vec::new();
        let mut unknown = false;
        let mut pending = false;
        // The committed marker remains authoritative while progress is staged.
        let progress = self.layout == Layout::Minutes;
        let bound = self
            .layout
            .files()
            .strict_add(1)
            .strict_add(usize::from(progress));
        let found = self.listing.list(&self.directory, bound, |name| {
            if name == PENDING && self.layout == Layout::Minutes {
                pending = true;
            } else if name != ACCESS && !(progress && name == PROGRESS) {
                if let Ok(time) = name.parse::<u64>()
                    && Name::decimal(time).as_str() == name
                {
                    times.push(time);
                } else {
                    unknown = true;
                }
            }
        })?;
        if pending {
            match Self::publishing(&self.directory) {
                Ok(()) => {}
                Err(Error::PendingDeletion) => unknown = true,
                Err(Error::Missing) => return Err(Error::Busy),
                Err(error) => return Err(error),
            }
        }

        let complete = !unknown
            && !found.past_bound
            && found.not_text == 0
            && times.len() <= self.layout.files();
        Ok((times, complete))
    }

    fn publishing(directory: &Directory) -> Result<(), Error> {
        let file = directory.open_regular(&Name::text(PENDING))?;
        Self::private_in(directory, &file)?;
        // macOS shows the new file before it locks it for the writer, which writes only then.
        // Trying the lock here could take it from the writer and fail the save.
        if file.metadata()?.len() == 0 {
            return Ok(());
        }

        // Two readers of an abandoned file can both take a shared lock.
        // Only a writer still publishing its batch holds the exclusive lock.
        match file.try_lock_shared() {
            Ok(()) => Err(Error::PendingDeletion),
            Err(std::fs::TryLockError::WouldBlock) => Ok(()),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }
}

impl Storage {
    fn known_slots(&self) -> Result<Vec<u64>, Error> {
        let mut known = Vec::new();
        for slot in 0..u64_from_usize(self.layout.files()) {
            match self.directory.open_regular(&Name::decimal(slot)) {
                Ok(_) => known.push(slot),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
        }

        Ok(known)
    }

    pub fn clean(&mut self, access: Option<&Access>) -> Result<(), Error> {
        let whole = |time| access.is_some_and(|state| !minutes::near_cut(state, time));
        self.blocks.retain(|&time, _| whole(time));
        self.checked.retain(whole);
        let mut failed = self.remove(&Name::text(PENDING)).is_err();
        if self.layout == Layout::Minutes {
            // Only the writer holding the directory lock can discard a prior writer's scratch.
            failed |= self.remove(&Name::text(PROGRESS)).is_err();
        }
        let (times, complete) = self.times()?;
        if self.layout == Layout::Lists
            && let Some(state) = access
        {
            if complete {
                failed |= super::descriptors::clean(self, state, &times).is_err();
            } else {
                // A foreign name can displace one half of a pair from the bounded listing.
                // Probe our slots directly. Refuse access until the directory is clean.
                let known = self.known_slots()?;
                failed |= super::descriptors::clean(self, state, &known).is_err();
            }
        } else {
            for time in times {
                if !access.is_some_and(|state| (state.earliest_ns..=state.last_ns).contains(&time))
                {
                    failed |= self.remove(&Name::decimal(time)).is_err();
                } else if self.layout == Layout::Minutes
                    && let Some(state) = access
                    && !self.blocks.contains_key(&time)
                {
                    failed |= self.check_minute(state, time).is_err();
                }
            }
        }
        self.directory.sync()?;
        if failed || !complete {
            return Err(Error::Damaged);
        }
        Ok(())
    }

    fn check_minute(&mut self, state: &Access, time: u64) -> Result<(), Error> {
        let name = Name::decimal(time);
        let mut file = self.directory.open_regular(&name)?.metadata()?;
        if !self.checked.holds(time, state.grant, &file) {
            minutes::trim(self, state, time)?;
            if minutes::near_cut(state, time) {
                // The trim may have put a shorter file in its place.
                file = self.directory.open_regular(&name)?.metadata()?;
            } else {
                self.checked.note(time, state.grant, &file);
            }
        }
        self.blocks.insert(time, file.blocks());
        Ok(())
    }

    pub fn seal(&mut self, state: &Access, time: u64, data: &[u8]) -> Result<(), Error> {
        self.seal_checked(state, time, data, || Ok(()))
    }

    pub(super) fn seal_checked(
        &mut self,
        state: &Access,
        time: u64,
        data: &[u8],
        check: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        if data.len() > self.layout.payload_max() || !self.room_for(None, data.len())? {
            return Err(Error::Full);
        }
        let staging = self.prepare(state, time, data)?;
        let checked = check().and_then(|()| {
            if self.layout == Layout::Minutes && self.saved()? != Some(*state) {
                return Err(Error::Denied);
            }
            Ok(())
        });
        if let Err(error) = checked {
            self.remove(&Name::text(PENDING))
                .map_err(|_| Error::PendingDeletion)?;
            self.directory.sync()?;
            return Err(error);
        }
        self.directory
            .rename_exclusive(&Name::text(PENDING), &Name::decimal(time))?;
        if self.layout == Layout::Minutes {
            let file = staging.metadata()?;
            self.blocks.insert(time, file.blocks());
            self.checked.note(time, state.grant, &file);
        }
        self.directory.sync()?;
        Ok(())
    }

    pub(super) fn replace(&self, state: &Access, slot: u64, data: &[u8]) -> Result<(), Error> {
        assert!(self.layout != Layout::Single);
        assert!(data.len() <= self.layout.payload_max());

        let _staging = self.prepare(state, slot, data)?;
        self.directory
            .rename(&Name::text(PENDING), &self.directory, &Name::decimal(slot))?;
        self.directory.sync()?;
        Ok(())
    }

    fn prepare(&self, state: &Access, time: u64, data: &[u8]) -> Result<File, Error> {
        let pending = Name::text(PENDING);
        self.write(
            &pending,
            &[
                &state.grant.to_le_bytes(),
                &state.boot.to_le_bytes(),
                &time.to_le_bytes(),
                data,
            ],
        )
    }

    pub(super) fn room(&mut self, replacing: Option<u64>) -> Result<bool, Error> {
        self.room_for(replacing, PAYLOAD_MAX)
    }

    fn room_for(&mut self, replacing: Option<u64>, size: usize) -> Result<bool, Error> {
        let mut blocks = self.directory.file().metadata()?.blocks();
        if self.layout == Layout::Minutes {
            let (permission, _) = self.permission()?.ok_or(Error::Denied)?;
            blocks = blocks.saturating_add(permission.metadata()?.blocks());
        }
        let mut rows = 0_usize;
        let mut names = Vec::new();
        let listed =
            self.listing
                .list(&self.directory, self.layout.files().strict_add(1), |name| {
                    if name == ACCESS {
                        names.push(Name::text(ACCESS));
                    } else if let Ok(time) = name.parse::<u64>() {
                        rows = rows.strict_add(1);
                        names.push(Name::decimal(time));
                    }
                })?;
        let reuse = replacing.is_some_and(|slot| names.contains(&Name::decimal(slot)));
        for name in names {
            let time = name.as_str().parse().ok();
            let used = if let Some(&known) = time.and_then(|time| self.blocks.get(&time)) {
                known
            } else {
                let file = self.directory.open_regular(&name)?;
                self.private(&file)?;
                file.metadata()?.blocks()
            };
            blocks = blocks.saturating_add(used);
        }
        // Include the identity, grant, boot, time and CRC in the incoming allocation.
        let incoming = u64_from_usize(size.strict_add(61))
            .div_ceil(4096)
            .strict_mul(4096);

        Ok(!listed.past_bound
            && (rows < self.layout.files() || reuse)
            && blocks.saturating_mul(512).saturating_add(incoming)
                <= self.source.allocated_max().strict_sub(RESERVE))
    }
}

impl<Guard> Storage<Guard> {
    pub fn reveal<T>(
        &self,
        state: &Access,
        time: u64,
        show: impl FnOnce(&[u8]) -> T,
    ) -> Result<T, Error> {
        let bytes = self.read(&Name::decimal(time))?;
        if !(57..=self.layout.payload_max().strict_add(57)).contains(&bytes.len())
            || wide(&bytes[17..33]) != state.grant
            || wide(&bytes[33..49]) != state.boot
            || word(&bytes[49..57]) != time
        {
            return Err(Error::Damaged);
        }
        Ok(show(&bytes[57..]))
    }
}

fn word(bytes: &[u8]) -> u64 {
    let mut field = [0; 8];
    field.copy_from_slice(bytes);
    u64::from_le_bytes(field)
}

fn wide(bytes: &[u8]) -> u128 {
    let mut field = [0; 16];
    field.copy_from_slice(bytes);
    u128::from_le_bytes(field)
}
