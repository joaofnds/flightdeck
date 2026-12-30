//! Permission-bound file and network history. Only the worker scans on ordinary runs.

mod calls;
mod native;
mod selection;
#[cfg(feature = "process-history")]
pub mod stream;
mod trial;

pub use trial::early::PendingScans;
#[cfg(test)]
pub(crate) use trial::replay;
pub use trial::{SaveError, Trial};
#[cfg(test)]
mod tests;

use crate::clock::{self, Timebase};
use crate::programs::{self, CreationError};
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::descriptors::Store;
use recording_files::lifecycle::sensitive::descriptors::minutes::Interval;
pub use recording_files::lifecycle::sensitive::descriptors::minutes::Reading;
use recording_files::lifecycle::sensitive::descriptors::rows;
pub use recording_files::lifecycle::sensitive::descriptors::{
    Coverage, Detail, Failure, Gap, Source,
};
use recording_files::read::Place;
use recording_files::second::{EventKind, ProcessIdentity, Second};
use std::io;
use std::ops::Range;
use std::process::Child;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use calls::Calls;

/// Each source requires its own opt-in.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Choices {
    pub files: bool,
    pub network: bool,
}

impl Choices {
    fn enabled(self, source: Source) -> bool {
        match source {
            Source::Files => self.files,
            Source::Network => self.network,
        }
    }

    fn accepts(self, detail: &Detail<'_>) -> bool {
        match detail {
            Detail::Internet { .. } => self.network,
            Detail::File { .. } | Detail::Local { .. } => self.files,
        }
    }
}

// Short trials only. One fixed grant per instance, no rotation or disk spill.
const TARGETS: usize = 8;
const SECONDS: usize = 600;
const BYTES: usize = 4 * 1024 * 1024;
const SECOND_NS: u64 = 1_000_000_000;

/// One session's permissions can only shrink. A fresh grant needs a new history.
pub struct Control {
    state: AtomicU8,
    lifetime: Lifetime,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lifetime {
    Trial,
    Settings,
}

impl Lifetime {
    fn eligible(stores: &[Store]) -> Self {
        if stores.iter().all(Store::is_application) {
            Self::Settings
        } else {
            Self::Trial
        }
    }

    fn time(self, began: u64, now: u64) -> Option<u64> {
        let age = now.checked_sub(began)?;
        (self == Self::Settings || age < crate::u64_from_usize(SECONDS) * SECOND_NS).then_some(now)
    }
}

impl Control {
    const FILES: u8 = 1;
    const NETWORK: u8 = 2;
    const RUNNING: u8 = 4;

    fn new(choices: Choices) -> Self {
        Self::with_lifetime(choices, Lifetime::Trial)
    }

    fn with_lifetime(choices: Choices, lifetime: Lifetime) -> Self {
        let files = u8::from(choices.files) * Self::FILES;
        let network = u8::from(choices.network) * Self::NETWORK;

        Self {
            state: AtomicU8::new(files | network | Self::RUNNING),
            lifetime,
        }
    }

    /// Withhold this source immediately. The next maintenance pass erases its rows.
    pub fn revoke(&self, source: Source) {
        let permission = match source {
            Source::Files => Self::FILES,
            Source::Network => Self::NETWORK,
        };
        self.state.fetch_and(!permission, Ordering::SeqCst);
    }

    /// End acquisition, including pending scans. Existing holds keep their grants.
    pub fn stop(&self) {
        self.state.fetch_and(!Self::RUNNING, Ordering::SeqCst);
    }

    fn choices(&self) -> Choices {
        Self::permissions(self.state.load(Ordering::SeqCst))
    }

    fn acquiring(&self) -> Choices {
        let state = self.state.load(Ordering::SeqCst);
        if state & Self::RUNNING == 0 {
            return Choices::default();
        }

        Self::permissions(state)
    }

    fn permissions(state: u8) -> Choices {
        Choices {
            files: state & Self::FILES != 0,
            network: state & Self::NETWORK != 0,
        }
    }
}

#[derive(Clone)]
struct Snapshot<P = Place> {
    place: P,
    identity: ProcessIdentity,
    sampled_ns: u64,
    interval: Interval,
    result: Result<Coverage, Failure>,
    calls: Option<Calls>,
    files: Span,
    network: Span,
}

#[derive(Clone)]
struct Span {
    bytes: Range<usize>,
    count: u32,
    gap: Option<Gap>,
}

impl Span {
    fn coverage(&self, scan: Result<Coverage, Failure>) -> Result<Coverage, Gap> {
        let coverage = scan.map_err(Gap::Failed)?;
        if let Some(gap) = self.gap {
            return Err(gap);
        }
        Ok(coverage)
    }
}

impl Snapshot<()> {
    fn locate(self, place: Place) -> Snapshot {
        Snapshot {
            place,
            identity: self.identity,
            sampled_ns: self.sampled_ns,
            interval: self.interval,
            result: self.result,
            calls: self.calls,
            files: self.files,
            network: self.network,
        }
    }
}

impl Snapshot {
    fn reading<'a>(&self, source: Source, bytes: &'a [u8]) -> Result<(Reading, &'a [u8]), Gap> {
        let span = self.span(source);
        let reading = Reading {
            interval: self.interval,
            coverage: span.coverage(self.result)?,
            count: span.count,
        };

        Ok((reading, &bytes[span.bytes.clone()]))
    }

    fn span_mut(&mut self, source: Source) -> &mut Span {
        match source {
            Source::Files => &mut self.files,
            Source::Network => &mut self.network,
        }
    }

    fn span(&self, source: Source) -> &Span {
        match source {
            Source::Files => &self.files,
            Source::Network => &self.network,
        }
    }
}

// Match fresh rows as they arrive. Even when the buffer is full an unchanged
// list can still be recorded. Only the new tail is ever ours to erase.
struct Pending {
    span: Span,
    previous: Range<usize>,
    matched: usize,
}

impl Pending {
    fn new(history: &History, place: &Place, identity: &ProcessIdentity, source: Source) -> Self {
        let start = match source {
            Source::Files => history.files.len(),
            Source::Network => history.network.len(),
        };
        let previous = if history.separate.enabled(source) {
            None
        } else {
            history.snapshots.iter().rev().find_map(|snapshot| {
                if snapshot.place.boot != place.boot
                    || snapshot.place.run != place.run
                    || snapshot.identity != *identity
                    || snapshot.result.is_err()
                {
                    return None;
                }

                let span = snapshot.span(source);
                span.gap.is_none().then(|| span.bytes.clone())
            })
        };

        Self::at(start, previous.unwrap_or_default())
    }

    fn at(start: usize, previous: Range<usize>) -> Self {
        Self {
            span: Span {
                bytes: start..start,
                count: 0,
                gap: None,
            },
            previous,
            matched: 0,
        }
    }

    fn add(&mut self, bytes: &mut Vec<u8>, number: i32, detail: Detail<'_>) {
        if self.span.gap.is_some() {
            return;
        }

        if !self.previous.is_empty() {
            let mut remaining = &bytes[self.previous.start + self.matched..self.previous.end];
            // The row encoding is canonical. Equality covers every field, including
            // the descriptor number and IPv6 flow and scope.
            if rows::next(&mut remaining) == Some((number, detail)) {
                self.matched = self.previous.len() - remaining.len();
                self.span.count += 1;
                return;
            }

            self.copy_prefix(bytes);
            if self.span.gap.is_some() {
                return;
            }
        }

        if rows::append(bytes, BYTES, number, detail) {
            self.span.bytes.end = bytes.len();
            self.span.count += 1;
        } else {
            self.span.gap = Some(Gap::Full);
            self.span.discard(bytes);
        }
    }

    fn copy_prefix(&mut self, bytes: &mut Vec<u8>) {
        assert_eq!(self.span.bytes.start, bytes.len());
        assert!(bytes.capacity() >= BYTES);

        if self.matched <= BYTES - bytes.len() {
            bytes.extend_from_within(self.previous.start..self.previous.start + self.matched);
            self.span.bytes.end = bytes.len();
        } else {
            self.span.gap = Some(Gap::Full);
            self.span.count = 0;
        }
        self.previous = 0..0;
    }

    fn finish(mut self, bytes: &mut Vec<u8>, accepted: bool) -> Span {
        if !accepted {
            self.span.discard(bytes);
        } else if !self.previous.is_empty() {
            if self.matched == self.previous.len() {
                self.span.bytes = self.previous;
            } else {
                self.copy_prefix(bytes);
            }
        }

        self.span
    }
}

impl Span {
    fn discard(&mut self, bytes: &mut Vec<u8>) {
        erase(&mut bytes[self.bytes.clone()]);
        bytes.truncate(self.bytes.start);
        self.bytes.end = self.bytes.start;
        self.count = 0;
    }
}

fn erase(bytes: &mut [u8]) {
    unsafe extern "C" {
        fn memset_s(buffer: *mut u8, size: usize, value: i32, count: usize) -> i32;
    }

    if bytes.is_empty() {
        return;
    }
    // Unlike memset, memset_s must wipe even just before truncation or drop.
    // The scanner clears a whole kernel record after each file or socket.
    // SAFETY: bytes is writable for exactly the length passed as both bounds.
    let result = unsafe { memset_s(bytes.as_mut_ptr(), bytes.len(), 0, bytes.len()) };
    if result != 0 {
        // Even if libc refuses the wipe, leave no private data behind.
        for byte in bytes {
            // SAFETY: Each byte is exclusively borrowed and initialized.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

/// A private in-memory companion to one trial run. Borrow the verified child identities
/// at startup. No command, setting or environment variable turns this on in the recorder.
pub struct History {
    control: Arc<Control>,
    separate: Choices,
    selection: selection::Selection,
    timebase: Timebase,
    began: Option<u64>,
    targets: Vec<Result<ProcessIdentity, Failure>>,
    scanner: native::Scanner,
    snapshots: Vec<Snapshot>,
    files: Vec<u8>,
    network: Vec<u8>,
}

impl History {
    /// Bind the trial to already running controlled children. Reaped PIDs cannot enroll.
    pub fn new(choices: Choices, children: &mut [&mut Child]) -> io::Result<Self> {
        Self::with_capacity(choices, children, SECONDS, children.len())
    }

    fn with_capacity(
        choices: Choices,
        children: &mut [&mut Child],
        ticks: usize,
        slots: usize,
    ) -> io::Result<Self> {
        if children.is_empty() || children.len() > slots || slots > TARGETS {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Self::allocate(Control::new(choices), children, ticks, slots)
    }

    fn allocate(
        control: Control,
        children: &mut [&mut Child],
        ticks: usize,
        slots: usize,
    ) -> io::Result<Self> {
        let timebase = Timebase::read()?;
        let choices = control.choices();
        let slots = if choices == Choices::default() {
            0
        } else {
            slots
        };
        let mut targets = Vec::with_capacity(slots.min(TARGETS));
        if slots > 0 {
            for child in children {
                targets.push(target(timebase, child));
            }
        }
        let reading = crate::recording::retention_reading(timebase)?;
        Ok(Self {
            control: Arc::new(control),
            separate: Choices::default(),
            selection: selection::Selection::new(reading.boot),
            timebase,
            began: Some(reading.continuous_ns),
            snapshots: Vec::with_capacity(ticks * slots),
            targets,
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

    /// May be used while this history is capturing or delivering a reveal.
    #[must_use]
    pub fn control(&self) -> Arc<Control> {
        Arc::clone(&self.control)
    }

    /// Run at least once a minute while stopped or between appends, and on wake.
    pub fn maintain(&mut self) {
        self.maintain_at(self.timebase.checked_nanoseconds(clock::now()));
    }

    fn maintain_at(&mut self, now: Option<u64>) {
        let choices = if self.time(now).is_some() {
            self.control.choices()
        } else {
            self.began = None;
            Choices::default()
        };

        if !choices.files {
            erase(&mut self.files);
            self.files.clear();
        }
        if !choices.network {
            erase(&mut self.network);
            self.network.clear();
        }
        if choices == Choices::default() {
            self.snapshots.clear();
        }
    }

    fn now(&self) -> Option<u64> {
        self.time(self.timebase.checked_nanoseconds(clock::now()))
    }

    fn time(&self, now: Option<u64>) -> Option<u64> {
        self.control.lifetime.time(self.began?, now?)
    }

    /// Take one snapshot per enrolled process present in this successful append.
    /// A replayed tick or old batch can never acquire today's descriptors.
    pub fn record(&mut self, position: AppendPosition, second: &Second) {
        self.maintain();
        if self.control.acquiring() == Choices::default() {
            return;
        }

        if self
            .began
            .is_none_or(|began| second.tick.continuous_ns < began)
        {
            return;
        }

        let Some(place) = self.selection.select(position, second) else {
            return;
        };

        for index in 0..self.selection.processes.len() {
            let identity = self.selection.processes[index];
            // Automatic selection grants no access to the native scanner.
            if !self.targets.contains(&Ok(identity)) {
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
        check: impl FnMut(ProcessIdentity) -> Result<(), Failure>,
    ) {
        let lists = [
            Pending::new(self, &place, &identity, Source::Files),
            Pending::new(self, &place, &identity, Source::Network),
        ];
        if let Some(row) = self.scan(identity, sampled, lists, || &[], check) {
            self.snapshots.push(row.locate(place));
        }
        self.maintain();
    }

    /// `standing` gives the file rows of an earlier scan that still hold, inside this one's
    /// interval.
    fn scan<'a>(
        &mut self,
        identity: ProcessIdentity,
        sampled: u64,
        [mut files, mut network]: [Pending; 2],
        standing: impl FnOnce() -> &'a [u8],
        mut check: impl FnMut(ProcessIdentity) -> Result<(), Failure>,
    ) -> Option<Snapshot<()>> {
        if self.control.acquiring() == Choices::default() {
            return None;
        }
        let first_ns = self.within_second(sampled)?;
        let result = check(identity).and_then(|()| {
            let take = |number, detail: Detail<'_>| match detail {
                Detail::Internet { .. } => network.add(&mut self.network, number, detail),
                Detail::File { .. } | Detail::Local { .. } => {
                    files.add(&mut self.files, number, detail);
                }
            };
            let coverage = self
                .scanner
                .scan(identity.pid, &self.control, standing(), take)?;
            check(identity)?;
            Ok(coverage)
        });
        let end = self.within_second(sampled);
        let choices = self.control.acquiring();

        let verified = result.is_ok() && end.is_some();
        let files = files.finish(&mut self.files, verified && choices.files);
        let network = network.finish(&mut self.network, verified && choices.network);
        if let Some(last_ns) = end
            && choices != Choices::default()
        {
            return Some(Snapshot {
                place: (),
                identity,
                sampled_ns: sampled,
                interval: Interval { first_ns, last_ns },
                result,
                calls: None,
                files,
                network,
            });
        }

        None
    }

    fn readable(&self, source: Source) -> Result<&[u8], Gap> {
        let choices = self.control.choices();
        let bytes = match source {
            Source::Files if choices.files => &self.files,
            Source::Network if choices.network => &self.network,
            _ => return Err(Gap::Off),
        };
        self.now().ok_or(Gap::Expired)?;

        Ok(bytes)
    }

    fn held(
        &self,
        place: Place,
        identity: ProcessIdentity,
        source: Source,
    ) -> Result<(Reading, &[u8]), Gap> {
        let bytes = self.readable(source)?;
        let snapshot = self
            .snapshots
            .iter()
            .find(|item| item.place == place && item.identity == identity)
            .ok_or(Gap::Missed)?;
        snapshot.reading(source, bytes)
    }

    /// Answer a held process observation without disclosing any names or addresses.
    pub fn report(
        &self,
        place: Place,
        identity: ProcessIdentity,
        source: Source,
    ) -> Result<Reading, Gap> {
        self.held(place, identity, source).map(|(report, _)| report)
    }

    /// Reveal only the selected source at this exact recorded place, even after exit.
    pub fn reveal(
        &self,
        place: Place,
        identity: ProcessIdentity,
        source: Source,
        mut take: impl FnMut(i32, Detail<'_>),
    ) -> Result<Reading, Gap> {
        let (report, mut bytes) = self.held(place, identity, source)?;
        for _ in 0..report.count {
            let (number, detail) =
                rows::next(&mut bytes).ok_or(Gap::Failed(Failure::Unreadable))?;
            self.readable(source)?;
            take(number, detail);
        }
        assert!(bytes.is_empty());
        self.readable(source)?;

        Ok(report)
    }
}

impl Drop for History {
    fn drop(&mut self) {
        erase(&mut self.files);
        erase(&mut self.network);
    }
}

/// Only a written tick can identify a descriptor observation.
#[must_use]
pub fn place_of(position: AppendPosition, second: &Second) -> Option<Place> {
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
    if child.try_wait().map_err(|_| Failure::Unreadable)?.is_some() {
        return Err(Failure::Gone);
    }
    let pid = i32::try_from(child.id()).map_err(|_| Failure::Unreadable)?;
    let creation = creation(pid)?;
    let identity = ProcessIdentity {
        pid,
        unique_id: creation.unique_id,
        pid_version: creation.pid_version,
        start_awake_ns: start_time(timebase, pid)?,
    };
    verify(identity)?;
    Ok(identity)
}

#[cfg(test)]
thread_local! {
    static START_READS: std::cell::Cell<(usize, i32)> = const { std::cell::Cell::new((0, 0)) };
}

fn start_time(timebase: Timebase, pid: i32) -> Result<u64, Failure> {
    use crate::processes::{ExitTimeUnavailable, Unreadable, UsageOverflow, read_exit_usage};
    #[cfg(test)]
    START_READS.set((START_READS.get().0 + 1, pid));

    // Keep even the overflow path allocation-free during acquisition.
    let mut overflow = UsageOverflow::default();
    let usage = read_exit_usage(
        timebase,
        pid,
        &mut Err(ExitTimeUnavailable::Unread),
        &mut overflow,
    )
    .map_err(|_| Failure::Unreadable)?
    .map_err(|absence| match absence {
        Unreadable::Gone => Failure::Gone,
        Unreadable::Refused => Failure::Denied,
    })?;
    if overflow != UsageOverflow::default() {
        return Err(Failure::Unreadable);
    }
    Ok(usage.awake_ns_at_start)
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
    native::Verifier::new().verify_separately(&identity)
}

fn check_creation(
    identity: &ProcessIdentity,
    live: crate::identity::ProcessCreation,
) -> Result<(), Failure> {
    if live.unique_id == 0
        || live.unique_id != identity.unique_id
        || live.pid_version != identity.pid_version
    {
        return Err(Failure::Changed);
    }
    Ok(())
}
