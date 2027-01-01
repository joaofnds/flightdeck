//! Descriptor snapshots for controlled processes only, one observation per source and time.
use std::fs::File;
use std::net::SocketAddr;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Weak};

pub use super::Source;
pub use super::storage::{Checked, Withdrawal};
use super::{Archive, ClockReading, Error, RetentionPeriod};
use crate::directory::Directory;
use crate::read::Place;
use crate::second::ProcessIdentity;

mod lists;
pub mod minutes;
pub mod rows;
use super::storage::{Access, Layout};
pub(super) use lists::clean;

pub struct Store {
    archive: Archive,
    source: Source,
}

/// Opaque witness for one Settings confirmation. Never expose the grant in a report.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Choice(u128);

/// Keep this with the acquisition session, including while its scans await a flush.
pub struct Enrollment(Weak<()>);

/// Holding a page must never keep the writer lock alive.
pub struct Witness {
    access: std::sync::Mutex<(File, Access)>,
    permission: Option<super::storage::Permission>,
    recording: Option<(std::path::PathBuf, (u64, u64))>,
}

impl Witness {
    fn read<Guard>(storage: &super::Storage<Guard>, state: Access) -> Result<Self, Error> {
        let access = storage.marker()?;
        let permission = storage.permission_witness(state.grant)?;
        if storage.saved()? != Some(state) {
            return Err(Error::Denied);
        }
        Ok(Self {
            access: std::sync::Mutex::new((access, state)),
            permission,
            recording: None,
        })
    }

    fn marker(&self) -> Result<std::fs::Metadata, Error> {
        let access = self.access.try_lock().map_err(|_| Error::Busy)?;
        Ok(access.0.metadata()?)
    }

    /// A queued reveal stays with the permission that offered it, which a save leaves as it is.
    #[must_use]
    pub fn same_grant(&self, other: &Self) -> bool {
        let (Ok(first), Ok(second)) = (self.access.try_lock(), other.access.try_lock()) else {
            return false;
        };
        first.1.grant == second.1.grant
    }

    pub fn check(
        &self,
        interval: minutes::Interval,
        clock: impl Fn() -> std::io::Result<ClockReading>,
    ) -> Result<(), Error> {
        let mut access = self.access.try_lock().map_err(|_| Error::Busy)?;
        minutes::reread(|| self.check_once(&mut access, interval, &clock))
    }

    fn check_once(
        &self,
        access: &mut (File, Access),
        interval: minutes::Interval,
        clock: impl Fn() -> std::io::Result<ClockReading>,
    ) -> Result<(), Error> {
        if self.recording.is_some() {
            let permission = self.permission.as_ref().ok_or(Error::Denied)?;
            if access.0.metadata()?.nlink() == 0 {
                *access = match minutes::progress(permission, access.1) {
                    Err(Error::Missing) => return Err(Error::Denied),
                    result => result?,
                };
            } else {
                permission.check_staging()?;
            }
        }
        let state = access.1;
        let now = clock()?;
        if access.0.metadata()?.nlink() != 1
            || !self.authorized()
            || !state.valid_at(&now)
            || interval.last_ns > now.continuous_ns
        {
            return Err(Error::Denied);
        }
        if interval.first_ns < state.earliest_ns.max(super::earliest(&now, state.period)) {
            return Err(Error::Expired);
        }
        Ok(())
    }

    #[must_use]
    pub fn valid(&self) -> bool {
        self.marker().is_ok_and(|metadata| metadata.nlink() == 1) && self.authorized()
    }

    fn authorized(&self) -> bool {
        self.recording.as_ref().is_none_or(|(path, expected)| {
            path.symlink_metadata().is_ok_and(|metadata| {
                metadata.is_dir() && (metadata.dev(), metadata.ino()) == *expected
            })
        }) && self
            .permission
            .as_ref()
            .is_none_or(|permission| permission.valid() == Ok(true))
    }
}

/// Borrowed only for an explicit reveal. Keep paths and endpoints out of diagnostics.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Detail<'a> {
    File {
        path: &'a [u8],
        device: u32,
        inode: u64,
    },
    Internet {
        local: SocketAddr,
        peer: Option<SocketAddr>,
        transport: u8,
        state: Option<u32>,
    },
    /// Each empty name is an unnamed side of the Unix socket.
    Local { bound: &'a [u8], peer: &'a [u8] },
}

/// A descriptor may close or change between listing the numbers and reading one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    pub listed: u32,
    pub missed: u32,
    pub denied: u32,
    pub unsupported: u32,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Denied,
    Gone,
    Unreadable,
    Changed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    Off,
    Missed,
    Full,
    Expired,
    Failed(Failure),
}

/// Coverage describes the whole scan. Only the count is specific to the selected source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub continuous_ns: u64,
    pub coverage: Coverage,
    pub count: u32,
}

impl Store {
    /// Start a fresh source under a private scratch root. Never replace an existing grant.
    pub fn start(
        parent: &Path,
        source: Source,
        grant: u128,
        now: &ClockReading,
    ) -> Result<Self, Error> {
        Self::start_layout(parent, source, grant, now, Layout::Lists)
    }

    fn start_layout(
        parent: &Path,
        source: Source,
        grant: u128,
        now: &ClockReading,
        layout: Layout,
    ) -> Result<Self, Error> {
        let directory = Directory::open(parent)?;
        if grant == 0 || now.boot == 0 || !crate::lifecycle::owned_private(directory.file())? {
            return Err(Error::Denied);
        }

        directory.make_directory(&source.name())?;
        directory.sync()?;
        let archive = Archive::start(&directory, source, layout, grant, now)?;

        Ok(Self { archive, source })
    }

    /// The caller must supply the original grant and the current boot and clock.
    pub fn open(
        parent: &Path,
        source: Source,
        grant: u128,
        now: &ClockReading,
        period: RetentionPeriod,
    ) -> Result<Self, Error> {
        Self::open_layout(parent, source, grant, now, period, Layout::Lists)
    }

    fn open_layout(
        parent: &Path,
        source: Source,
        grant: u128,
        now: &ClockReading,
        period: RetentionPeriod,
        layout: Layout,
    ) -> Result<Self, Error> {
        let directory = Directory::open(parent)?;
        let archive = Archive::open(&directory, source, layout, Some(grant), now, period)?;
        archive.access.ok_or(Error::Denied)?;

        Ok(Self { archive, source })
    }

    #[must_use]
    pub fn source(&self) -> Source {
        self.source
    }

    #[must_use]
    pub fn recording(&self) -> bool {
        self.archive
            .access
            .is_some_and(|access| !access.stopped && self.archive.storage.authorized(access.grant))
    }

    /// The caller handing an enrolled store to a worker must also expire
    /// observations still in memory under this grant.
    pub fn retention(&self) -> Result<RetentionPeriod, Error> {
        Ok(self.archive.access.ok_or(Error::Denied)?.period)
    }

    /// Only Settings grants last beyond the bounded scanner trials.
    #[must_use]
    pub fn is_application(&self) -> bool {
        self.archive
            .storage
            .recording
            .is_some_and(|recording| recording.application)
    }

    /// Continuous time on this boot when the current permission began.
    /// Resuming a writer keeps the original permission boundary.
    pub fn granted_ns(&self) -> Result<u64, Error> {
        Ok(self.archive.access.ok_or(Error::Denied)?.granted_ns)
    }

    pub fn enroll(&self) -> Result<Enrollment, Error> {
        let access = self.archive.access.ok_or(Error::Denied)?;
        if !self.archive.storage.authorized(access.grant) {
            return Err(Error::Denied);
        }
        if access.stopped {
            return Err(Error::Stopped);
        }

        Ok(Enrollment(Arc::downgrade(&self.archive.session)))
    }

    /// Ask after lookup. Every replacement of the access record cancels earlier witnesses.
    pub fn witness(&self) -> Result<Witness, Error> {
        let state = self.archive.access.ok_or(Error::Denied)?;
        Witness::read(&self.archive.storage, state)
    }

    pub fn stop(&mut self, now: &ClockReading) -> Result<(), Error> {
        // A missing grant also makes recording() false. Finish the active
        // session anyway so a failed deletion reaches the writer for retry.
        if self.archive.access.is_none_or(|access| access.stopped) {
            return Ok(());
        }
        self.archive.stop(now)
    }

    pub fn revoke(&mut self) -> Result<(), Error> {
        self.archive.revoke()
    }

    pub fn maintain(&mut self, now: &ClockReading, period: RetentionPeriod) -> Result<(), Error> {
        let Some(access) = self.archive.access else {
            return self.revoke();
        };

        self.archive.change(now, period, access.stopped)
    }

    /// Each scan must fit as a whole. Store the observation's time, never its later flush time.
    pub fn save(
        &mut self,
        enrollment: &Enrollment,
        now: &ClockReading,
        place: Place,
        identity: ProcessIdentity,
        report: &Report,
        bytes: &[u8],
    ) -> Result<(), Error> {
        if self.archive.storage.layout != Layout::Lists
            || !enrollment.0.ptr_eq(&Arc::downgrade(&self.archive.session))
            || place.boot != now.boot
            || identity.pid <= 0
            || identity.unique_id == 0
            || report.continuous_ns > now.continuous_ns
        {
            return Err(Error::Denied);
        }
        let state = self.archive.write_access(now)?;
        if report.continuous_ns < state.earliest_ns {
            return Err(Error::Expired);
        }
        if bytes.len() > super::storage::PAYLOAD_MAX - lists::HEADER {
            return Err(Error::Full);
        }
        report.validate(self.source, bytes)?;

        lists::save(
            &mut self.archive.storage,
            &state,
            &place,
            &identity,
            report,
            bytes,
        )
    }

    fn lookup_access(
        &mut self,
        now: &ClockReading,
        layout: Layout,
        boot: u128,
        sampled_ns: u64,
    ) -> Result<Access, Error> {
        self.archive.maintain(now)?;
        let state = self.archive.access.ok_or(Error::Denied)?;
        if self.archive.storage.layout != layout || boot != state.boot {
            return Err(Error::Denied);
        }

        state.check_sample(sampled_ns, state.earliest_ns)?;
        Ok(state)
    }

    /// The caller supplies the observation from the ordinary incident reader.
    pub fn lookup(
        &mut self,
        now: &ClockReading,
        place: Place,
        identity: ProcessIdentity,
        sampled_ns: u64,
        take: impl FnMut(i32, Detail<'_>),
    ) -> Result<Report, Error> {
        let state = self.lookup_access(now, Layout::Lists, place.boot, sampled_ns)?;
        let (report, bytes) = lists::lookup(
            &mut self.archive.storage,
            &state,
            &place,
            &identity,
            sampled_ns,
        )?;
        report.show(self.source, &bytes, take, || true)?;

        Ok(report)
    }
}

impl Report {
    const BYTES: usize = 5 * 4 + 1;

    fn encoded(&self) -> [u8; Self::BYTES] {
        let coverage = self.coverage;
        let counts = [
            coverage.listed,
            coverage.missed,
            coverage.denied,
            coverage.unsupported,
            self.count,
        ];
        let mut bytes = [0; Self::BYTES];
        for (field, count) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(counts) {
            field.copy_from_slice(&count.to_le_bytes());
        }
        bytes[Self::BYTES - 1] = u8::from(coverage.truncated);
        bytes
    }

    fn show(
        &self,
        source: Source,
        mut input: &[u8],
        mut take: impl FnMut(i32, Detail<'_>),
        allowed: impl Fn() -> bool,
    ) -> Result<(), Error> {
        self.validate(source, input)?;

        for _ in 0..self.count {
            let (number, detail) = rows::next(&mut input).ok_or(Error::Damaged)?;
            if !allowed() {
                return Err(Error::Denied);
            }
            take(number, detail);
            if !allowed() {
                return Err(Error::Denied);
            }
        }

        Ok(())
    }

    // The scanner reserves one entry beyond its limit to detect truncation.
    // Omitted rows, including those for the other source, do not count as misses.
    fn validate(&self, source: Source, input: &[u8]) -> Result<(), Error> {
        self.validate_counts()?;
        self.validate_rows(source, input)
    }

    fn validate_counts(&self) -> Result<(), Error> {
        const LIMIT: u32 = 8192;
        let scan = self.coverage;
        let accounted = u64::from(self.count)
            .strict_add(u64::from(scan.denied))
            .strict_add(u64::from(scan.missed))
            .strict_add(u64::from(scan.unsupported));
        if scan.listed > LIMIT + 1
            || scan.truncated != (scan.listed > LIMIT)
            || accounted > u64::from(scan.listed.min(LIMIT))
        {
            return Err(Error::Damaged);
        }

        Ok(())
    }

    fn validate_rows(&self, source: Source, mut input: &[u8]) -> Result<(), Error> {
        let mut numbers = Vec::new();
        for _ in 0..self.count {
            let (number, detail) = rows::next(&mut input).ok_or(Error::Damaged)?;
            match (source, detail) {
                (Source::Files, Detail::File { .. } | Detail::Local { .. })
                | (
                    Source::Network,
                    Detail::Internet {
                        transport: 6,
                        state: Some(0..=11),
                        ..
                    }
                    | Detail::Internet {
                        transport: 17,
                        state: None,
                        ..
                    },
                ) => numbers.push(number),
                _ => return Err(Error::Damaged),
            }
        }
        numbers.sort_unstable();
        if !input.is_empty() || numbers.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(Error::Damaged);
        }
        Ok(())
    }

    fn read(continuous_ns: u64, input: &mut &[u8]) -> Result<Self, Error> {
        let listed = read_count(input)?;
        let missed = read_count(input)?;
        let denied = read_count(input)?;
        let unsupported = read_count(input)?;
        let count = read_count(input)?;
        let truncated = match input.split_off_first() {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(Error::Damaged),
        };

        Ok(Self {
            continuous_ns,
            coverage: Coverage {
                listed,
                missed,
                denied,
                unsupported,
                truncated,
            },
            count,
        })
    }
}

fn read_count(input: &mut &[u8]) -> Result<u32, Error> {
    let (value, rest) = input.split_first_chunk().ok_or(Error::Damaged)?;
    *input = rest;

    Ok(u32::from_le_bytes(*value))
}
