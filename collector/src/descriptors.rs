//! Controlled, local descriptor trials. The ordinary recorder never scans for these details.

mod native;
mod rows;
#[cfg(test)]
mod tests;

use crate::clock::{self, Timebase};
use crate::programs::{self, CreationError};
use recording_files::lifecycle::AppendPosition;
use recording_files::read::Place;
use recording_files::second::{ProcessIdentity, Second};
use std::io;
use std::net::SocketAddr;
use std::ops::Range;
use std::process::Child;

/// Each source requires its own opt-in.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Choices {
    pub files: bool,
    pub network: bool,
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

// Short trials only. One fixed grant per instance, no rotation, reuse or disk spill.
const TARGETS: usize = 8;
const SECONDS: usize = 600;
const BYTES: usize = 4 * 1024 * 1024;
const SECOND_NS: u64 = 1_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Files,
    Network,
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

struct Snapshot {
    place: Place,
    identity: ProcessIdentity,
    continuous_ns: u64,
    result: Result<Coverage, Failure>,
    files: Span,
    network: Span,
}

struct Span {
    bytes: Range<usize>,
    count: u32,
    full: bool,
}

impl Span {
    fn at(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.len()..bytes.len(),
            count: 0,
            full: false,
        }
    }

    fn add(&mut self, bytes: &mut Vec<u8>, number: i32, detail: Detail<'_>) {
        if self.full {
            return;
        }
        if rows::append(bytes, BYTES, number, detail) {
            self.bytes.end = bytes.len();
            self.count += 1;
        } else {
            self.full = true;
            self.discard(bytes);
        }
    }

    fn discard(&mut self, bytes: &mut Vec<u8>) {
        bytes[self.bytes.clone()].fill(0);
        bytes.truncate(self.bytes.start);
        self.bytes.end = self.bytes.start;
        self.count = 0;
    }
}

/// A private in-memory companion to one trial run. Borrow the verified child identities
/// at startup. No command, setting or environment variable turns this on in the recorder.
pub struct History {
    choices: Choices,
    boot: u128,
    timebase: Timebase,
    began: u64,
    targets: Vec<Result<ProcessIdentity, Failure>>,
    last: Option<Place>,
    scanner: native::Scanner,
    snapshots: Vec<Snapshot>,
    files: Vec<u8>,
    network: Vec<u8>,
}

impl History {
    /// Bind the trial to already running controlled children. Reaped PIDs cannot enroll.
    pub fn new(choices: Choices, children: &mut [&mut Child]) -> io::Result<Self> {
        if children.is_empty() || children.len() > TARGETS {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let timebase = Timebase::read()?;
        let mut targets = Vec::with_capacity(children.len());
        if choices.files || choices.network {
            for child in children {
                targets.push(target(timebase, child));
            }
        }
        let reading = crate::recording::retention_reading(timebase)?;
        Ok(Self {
            choices,
            boot: reading.boot,
            timebase,
            began: reading.continuous_ns,
            snapshots: Vec::with_capacity(SECONDS * targets.len()),
            targets,
            last: None,
            scanner: native::Scanner::new(),
            files: Vec::with_capacity(if choices.files { BYTES } else { 0 }),
            network: Vec::with_capacity(if choices.network { BYTES } else { 0 }),
        })
    }

    /// In child order. A refused child leaves its own gap. With both sources off
    /// there are no enrollment attempts.
    pub fn enrollment(&self) -> &[Result<ProcessIdentity, Failure>] {
        &self.targets
    }

    fn now(&self) -> Option<u64> {
        let now = self.timebase.checked_nanoseconds(clock::now())?;
        let age = now.checked_sub(self.began)?;
        (age < crate::u64_from_usize(SECONDS) * SECOND_NS).then_some(now)
    }

    /// Take one snapshot per enrolled process present in this successful append.
    /// A replayed tick or old batch can never acquire today's descriptors.
    pub fn record(&mut self, position: AppendPosition, second: &Second) {
        let Some(place) = place_of(position, second) else {
            return;
        };
        if place.boot != self.boot || second.tick.continuous_ns < self.began {
            return;
        }
        if let Some(last) = self.last
            && (last.run != place.run || place.tick <= last.tick)
        {
            return;
        }
        self.last = Some(place);
        for index in 0..self.targets.len() {
            let Ok(identity) = self.targets[index] else {
                continue;
            };
            if !second.processes.iter().any(|row| row.identity == identity) {
                continue;
            }
            if self.snapshots.len() == self.snapshots.capacity() {
                return;
            }
            self.capture(place, identity, second.tick.continuous_ns, verify);
        }
    }

    fn within_second(&self, sampled: u64) -> Option<u64> {
        let now = self.now()?;
        (now.checked_sub(sampled)? < SECOND_NS).then_some(now)
    }

    fn capture(
        &mut self,
        place: Place,
        identity: ProcessIdentity,
        sampled: u64,
        mut check: impl FnMut(ProcessIdentity) -> Result<(), Failure>,
    ) {
        let Some(continuous_ns) = self.within_second(sampled) else {
            return;
        };
        let mut files = Span::at(&self.files);
        let mut network = Span::at(&self.network);
        let result = check(identity).and_then(|()| {
            let coverage = self
                .scanner
                .scan(identity.pid, self.choices, |number, detail| match detail {
                    Detail::Internet { .. } => network.add(&mut self.network, number, detail),
                    Detail::File { .. } | Detail::Local { .. } => {
                        files.add(&mut self.files, number, detail);
                    }
                })?;
            check(identity)?;
            Ok(coverage)
        });
        let late = self.within_second(sampled).is_none();
        if result.is_err() || late {
            files.discard(&mut self.files);
            network.discard(&mut self.network);
        }
        if late {
            return;
        }
        self.snapshots.push(Snapshot {
            place,
            identity,
            continuous_ns,
            result,
            files,
            network,
        });
    }

    fn held(
        &self,
        place: Place,
        identity: ProcessIdentity,
        source: Source,
    ) -> Result<(Report, &[u8]), Gap> {
        let bytes = match source {
            Source::Files if self.choices.files => &self.files,
            Source::Network if self.choices.network => &self.network,
            _ => return Err(Gap::Off),
        };
        self.now().ok_or(Gap::Expired)?;
        let snapshot = self
            .snapshots
            .iter()
            .find(|item| item.place == place && item.identity == identity)
            .ok_or(Gap::Missed)?;
        let coverage = snapshot.result.map_err(Gap::Failed)?;
        let span = match source {
            Source::Files => &snapshot.files,
            Source::Network => &snapshot.network,
        };
        if span.full {
            return Err(Gap::Full);
        }
        let report = Report {
            continuous_ns: snapshot.continuous_ns,
            coverage,
            count: span.count,
        };
        Ok((report, &bytes[span.bytes.clone()]))
    }

    /// Answer a held process observation without disclosing any names or addresses.
    pub fn report(
        &self,
        place: Place,
        identity: ProcessIdentity,
        source: Source,
    ) -> Result<Report, Gap> {
        self.held(place, identity, source).map(|(report, _)| report)
    }

    /// Reveal only the selected source at this exact recorded place, even after exit.
    pub fn reveal(
        &self,
        place: Place,
        identity: ProcessIdentity,
        source: Source,
        mut take: impl FnMut(i32, Detail<'_>),
    ) -> Result<Report, Gap> {
        let (report, mut bytes) = self.held(place, identity, source)?;
        for _ in 0..report.count {
            let (number, detail) =
                rows::next(&mut bytes).ok_or(Gap::Failed(Failure::Unreadable))?;
            self.now().ok_or(Gap::Expired)?;
            take(number, detail);
        }
        assert!(bytes.is_empty());
        Ok(report)
    }
}

fn place_of(position: AppendPosition, second: &Second) -> Option<Place> {
    if position.tick != second.tick.tick {
        return None;
    }
    Some(Place {
        boot: position.boot,
        run: position.run,
        part: position.part?,
        tick: position.tick,
        wall_ns: second.tick.wall_ns,
    })
}

fn target(timebase: Timebase, child: &mut Child) -> Result<ProcessIdentity, Failure> {
    use crate::processes::Unreadable;
    if child.try_wait().map_err(|_| Failure::Unreadable)?.is_some() {
        return Err(Failure::Gone);
    }
    let pid = i32::try_from(child.id()).map_err(|_| Failure::Unreadable)?;
    let creation = creation(pid)?;
    let usage = crate::processes::read_usage(timebase, pid)
        .map_err(|_| Failure::Unreadable)?
        .map_err(|absence| match absence {
            Unreadable::Gone => Failure::Gone,
            Unreadable::Refused => Failure::Denied,
        })?;
    let identity = ProcessIdentity {
        pid,
        unique_id: creation.unique_id,
        pid_version: creation.pid_version,
        start_awake_ns: usage.awake_ns_at_start,
    };
    verify(identity)?;
    Ok(identity)
}

fn creation(pid: i32) -> Result<crate::identity::ProcessCreation, Failure> {
    let mut read = Err(CreationError::NotRead);
    programs::read_creation(pid, false, &mut read);
    read.map_err(|error| match error {
        CreationError::Refused(_) => Failure::Denied,
        CreationError::Gone(_) => Failure::Gone,
        _ => Failure::Unreadable,
    })
}

fn verify(identity: ProcessIdentity) -> Result<(), Failure> {
    if !native::owned(identity.pid)? {
        return Err(Failure::Denied);
    }
    let live = creation(identity.pid)?;
    if live.unique_id == 0
        || live.unique_id != identity.unique_id
        || live.pid_version != identity.pid_version
    {
        return Err(Failure::Changed);
    }
    Ok(())
}
