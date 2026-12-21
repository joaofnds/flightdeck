//! Descriptor snapshots for controlled processes only, one observation per source and time.
use std::fs::File;
use std::net::SocketAddr;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::rc::{Rc, Weak};

pub use super::Source;
use super::{Archive, ClockReading, Error, RetentionPeriod};
use crate::directory::Directory;
use crate::read::Place;
use crate::second::ProcessIdentity;

pub mod rows;

pub struct Store {
    archive: Archive,
    source: Source,
}

/// Keep this with the acquisition session, including while its scans await a flush.
pub struct Enrollment(Weak<()>);

/// Keep only the access marker open. Holding a page must never block revocation.
pub struct Witness(File);

impl Witness {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.0
            .metadata()
            .is_ok_and(|metadata| metadata.nlink() == 1)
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
        let directory = Directory::open(parent)?;
        if grant == 0 || now.boot == 0 || !crate::lifecycle::owned_private(directory.file())? {
            return Err(Error::Denied);
        }

        directory.make_directory(&source.name())?;
        directory.sync()?;
        let archive = Archive::start(&directory, source, grant, now)?;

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
        let directory = Directory::open(parent)?;
        let archive = Archive::open(&directory, source, Some(grant), now, period)?;
        archive.access.ok_or(Error::Denied)?;

        Ok(Self { archive, source })
    }

    #[must_use]
    pub fn source(&self) -> Source {
        self.source
    }

    #[must_use]
    pub fn recording(&self) -> bool {
        self.archive.access.is_some_and(|access| !access.stopped)
    }

    pub fn enroll(&self) -> Result<Enrollment, Error> {
        if self.archive.access.ok_or(Error::Denied)?.stopped {
            return Err(Error::Stopped);
        }

        Ok(Enrollment(Rc::downgrade(&self.archive.session)))
    }

    /// Ask after lookup. Every replacement of the access record cancels earlier witnesses.
    pub fn witness(&self) -> Result<Witness, Error> {
        let state = self.archive.access.ok_or(Error::Denied)?;
        let marker = self.archive.storage.marker()?;
        if self.archive.storage.saved()? != Some(state) {
            return Err(Error::Denied);
        }

        Ok(Witness(marker))
    }

    pub fn stop(&mut self, now: &ClockReading) -> Result<(), Error> {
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
        if !enrollment.0.ptr_eq(&Rc::downgrade(&self.archive.session))
            || place.boot != now.boot
            || identity.pid <= 0
            || identity.unique_id == 0
            || report.continuous_ns > now.continuous_ns
        {
            return Err(Error::Denied);
        }
        let mut ticket = self.archive.begin(now)?;
        if bytes.len() > super::storage::PAYLOAD_MAX - HEADER {
            return Err(Error::Full);
        }
        report.validate(self.source, bytes)?;

        let mut payload = key(&place, &identity);
        let coverage = report.coverage;
        for count in [
            coverage.listed,
            coverage.missed,
            coverage.denied,
            coverage.unsupported,
            report.count,
        ] {
            payload.extend_from_slice(&count.to_le_bytes());
        }
        payload.push(u8::from(coverage.truncated));
        assert_eq!(payload.len(), HEADER);
        payload.extend_from_slice(bytes);

        ticket.time_ns = report.continuous_ns;
        self.archive.seal(now, &ticket, &payload)
    }

    /// The caller supplies the observation from the ordinary incident reader.
    pub fn lookup(
        &mut self,
        now: &ClockReading,
        place: Place,
        identity: ProcessIdentity,
        sampled_ns: u64,
        mut take: impl FnMut(i32, Detail<'_>),
    ) -> Result<Report, Error> {
        self.archive.maintain(now)?;
        let state = self.archive.access.ok_or(Error::Denied)?;
        if place.boot != state.boot {
            return Err(Error::Denied);
        }

        if state.granted_ns.saturating_sub(sampled_ns) >= super::NANOSECONDS_PER_SECOND {
            return Err(Error::Missing);
        }
        if state.earliest_ns.saturating_sub(sampled_ns) >= super::NANOSECONDS_PER_SECOND {
            return Err(Error::Expired);
        }

        let wanted = key(&place, &identity);
        let storage = &mut self.archive.storage;
        let (times, complete) = storage.times()?;
        if !complete {
            return Err(Error::Damaged);
        }

        let mut matched = None;
        for time in times {
            if time < sampled_ns
                || time.strict_sub(sampled_ns) >= super::NANOSECONDS_PER_SECOND
                || !(state.earliest_ns..=state.last_ns).contains(&time)
            {
                continue;
            }

            let bytes = storage.reveal(&state, time, |payload| {
                payload.strip_prefix(wanted.as_slice()).map(<[u8]>::to_vec)
            })?;
            if let Some(bytes) = bytes {
                if matched.is_some() {
                    return Err(Error::Damaged);
                }
                matched = Some((time, bytes));
            }
        }

        let (time, bytes) = matched.ok_or(Error::Missing)?;
        let mut input = bytes.as_slice();
        let report = Report::read(time, &mut input)?;
        report.validate(self.source, input)?;
        for _ in 0..report.count {
            let (number, detail) = rows::next(&mut input).ok_or(Error::Damaged)?;
            take(number, detail);
        }

        Ok(report)
    }
}

// Boot, grant, source and continuous time already have fields in the archive envelope.
const KEY: usize = 8 + 16 + 4 + 8 + 4 + 8 + 4 + 8;
const HEADER: usize = KEY + 5 * 4 + 1;

fn key(place: &Place, identity: &ProcessIdentity) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(KEY);
    bytes.extend_from_slice(&place.wall_ns.to_le_bytes());
    bytes.extend_from_slice(&place.run);
    bytes.extend_from_slice(&place.part.to_le_bytes());
    bytes.extend_from_slice(&place.tick.to_le_bytes());
    bytes.extend_from_slice(&identity.pid.to_le_bytes());
    bytes.extend_from_slice(&identity.unique_id.to_le_bytes());
    bytes.extend_from_slice(&identity.pid_version.to_le_bytes());
    bytes.extend_from_slice(&identity.start_awake_ns.to_le_bytes());

    assert_eq!(bytes.len(), KEY);
    bytes
}

impl Report {
    // The scanner reserves one entry beyond its limit to detect truncation.
    // Omitted rows, including those for the other source, do not count as misses.
    fn validate(&self, source: Source, mut input: &[u8]) -> Result<(), Error> {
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
