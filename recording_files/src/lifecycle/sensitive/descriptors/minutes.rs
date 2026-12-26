//! One compressed batch per sampled minute of a controlled run. The file name is the
//! last interval's lower bound, so the file expires when its last possible hold does.
use std::path::Path;
use std::sync::Arc;

use super::{
    Coverage, Detail, Enrollment, Error, Layout, Place, ProcessIdentity, Report, Source, Store,
    Witness,
};
use crate::directory::Directory;
use crate::lifecycle::sensitive::Archive;
use crate::lifecycle::sensitive::storage::{Access, Storage, Withdrawal};
use crate::open_file::Rows;
use crate::retention::{ClockReading, NANOSECONDS_PER_SECOND, RetentionPeriod};

mod codec;

/// Maximum simultaneous process lists in one archived sample.
pub const PROCESSES_MAX: usize = 12_000;

const MINUTE: u64 = 60 * NANOSECONDS_PER_SECOND;

/// Inclusive bounds from the first scan through the last identity check.
/// The process was observed somewhere inside them, not throughout the interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    pub first_ns: u64,
    pub last_ns: u64,
}

pub struct Sample<'a> {
    pub place: Place,
    pub sampled_ns: u64,
    pub interval: Interval,
    pub processes: &'a [Observation<'a>],
}

/// Only the indexes identify observations made at this tick. The process
/// table can also contain earlier or later observations of the same PID.
pub struct IndexedSample<'a> {
    pub sample: Sample<'a>,
    pub indexes: &'a [u32],
}

trait Input {
    fn sample(&self) -> &Sample<'_>;
    fn indexes(&self) -> Option<&[u32]>;

    fn count(&self) -> usize {
        self.indexes()
            .map_or(self.sample().processes.len(), <[u32]>::len)
    }
}

impl Input for Sample<'_> {
    fn sample(&self) -> &Sample<'_> {
        self
    }

    fn indexes(&self) -> Option<&[u32]> {
        None
    }
}

impl Input for IndexedSample<'_> {
    fn sample(&self) -> &Sample<'_> {
        &self.sample
    }

    fn indexes(&self) -> Option<&[u32]> {
        Some(self.indexes)
    }
}

pub struct Observation<'a> {
    pub identity: ProcessIdentity,
    pub coverage: Coverage,
    pub count: u32,
    pub rows: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub interval: Interval,
    pub coverage: Coverage,
    pub count: u32,
}

/// Read-only access alongside the ordinary files. The incident supplies the
/// directory identity, never an archive path or a grant from a command.
pub struct History {
    parent: Directory,
    path: std::path::PathBuf,
    recording: (u64, u64),
}

impl History {
    pub(crate) fn open(path: &Path, recording: (u64, u64)) -> Option<Self> {
        if path.file_name()? != "files" || recording == (0, 0) {
            return None;
        }
        let parent = Directory::open(&path.join("..")).ok()?;
        crate::lifecycle::owned_private(parent.file())
            .ok()?
            .then_some(Self {
                parent,
                path: path.to_owned(),
                recording,
            })
    }

    /// An absent archive is off. Never start, repair or expire a writer's
    /// archive as a side effect of inspecting an ordinary recording.
    pub fn lookup(
        &self,
        source: Source,
        now: &ClockReading,
        place: Place,
        identity: ProcessIdentity,
        sampled_ns: u64,
        take: impl FnMut(i32, Detail<'_>),
    ) -> Result<Option<(Reading, Witness)>, Error> {
        let mut storage = match Storage::inspect(&self.parent, source) {
            Ok(storage) => storage,
            Err(Error::Missing) => return Ok(None),
            Err(error) => return Err(error),
        };
        if storage.recording != Some(self.recording) {
            return Err(Error::Denied);
        }
        let state = storage.saved()?.ok_or(Error::Denied)?;
        if !state.valid_at(now) || place.boot != state.boot {
            return Err(Error::Denied);
        }
        let floor = state
            .earliest_ns
            .max(super::super::earliest(now, state.period));
        state.check_sample(sampled_ns, floor)?;
        let (reading, report, rows) =
            find(&mut storage, state, place, identity, sampled_ns, floor)?;
        let mut witness = Witness::read(&storage, state)?;
        witness.recording = Some((self.path.clone(), self.recording));
        witness.check(now, reading.interval)?;
        report.show(source, &rows, take, || witness.valid())?;
        Ok(Some((reading, witness)))
    }
}

impl Store {
    /// Explicit opt-in only. A replacement gets a fresh grant even at the same instant.
    pub fn allow_minutes(parent: &Path, source: Source, now: &ClockReading) -> Result<Self, Error> {
        Self::allow_minutes_in(&Directory::open(parent)?, source, now)
    }

    /// Keep a private trial bound to its original directory even if the path changes.
    pub fn allow_minutes_in(
        directory: &Directory,
        source: Source,
        now: &ClockReading,
    ) -> Result<Self, Error> {
        use std::io::Read;
        let mut bytes = [0; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let grant = u128::from_ne_bytes(bytes);
        let archive = Archive::start(directory, source, Layout::Minutes, grant, now)?;
        Ok(Self { archive, source })
    }

    /// Pass the exact one-shot grant to a helper over the recorder's private socket.
    #[cfg(feature = "fixtures")]
    pub fn grant_trial(
        directory: &Directory,
        source: Source,
        now: &ClockReading,
    ) -> Result<u128, Error> {
        let store = Self::allow_minutes_in(directory, source, now)?;
        Ok(store.archive.access.ok_or(Error::Denied)?.grant)
    }

    /// Transfer a freshly opened trial to its helper. A missing or stopped
    /// grant is never a request to recover, erase or restart a recording.
    #[cfg(feature = "fixtures")]
    pub fn resume_trial(
        directory: &Directory,
        source: Source,
        expected: u128,
        now: &ClockReading,
    ) -> Result<Self, Error> {
        let storage = Storage::open(directory, source, Layout::Minutes)?;
        let (_, grant) = storage.permission()?.ok_or(Error::Denied)?;
        let state = storage.saved()?.ok_or(Error::Denied)?;
        if grant != expected || state.grant != grant || state.stopped || !state.valid_at(now) {
            return Err(Error::Denied);
        }
        let archive = Archive::recover(storage, Some(grant), now, state.period)?;
        Ok(Self { archive, source })
    }

    /// Restore the user's choice under the same lock as archive recovery.
    /// A missing choice still requires cleanup of any interrupted deletion.
    pub fn restore_minutes(
        parent: &Path,
        source: Source,
        now: &ClockReading,
        period: RetentionPeriod,
    ) -> Result<Self, Error> {
        let directory = Directory::open(parent)?;
        let storage = Storage::open(&directory, source, Layout::Minutes)?;
        let grant = storage.permission()?.map(|(_, grant)| grant);
        let archive = Archive::recover(storage, grant, now, period)?;
        archive.access.ok_or(Error::Denied)?;
        Ok(Self { archive, source })
    }

    /// Withdraw while recording is stopped. A damaged history must never
    /// prevent removal of the permission itself.
    pub fn revoke_minutes(parent: &Path, source: Source) -> Result<(), Error> {
        Self::revoke_minutes_in(&Directory::open(parent)?, source)
    }

    /// Roll back in the directory that received the grant, never a replacement.
    pub fn revoke_minutes_in(directory: &Directory, source: Source) -> Result<(), Error> {
        Storage::erase_minutes(directory, source)
    }

    /// Retry after `PendingDeletion`. A retention cut can leave a valid grant,
    /// whereas a revoked grant must finish removing the permission itself.
    pub fn retry_deletion(&mut self) -> Result<(), Error> {
        let Some(access) = &self.archive.access else {
            return self.revoke();
        };
        self.archive
            .storage
            .clean(Some(access))
            .map_err(|_| Error::PendingDeletion)
    }

    /// Invalidate permission before queuing deletion with the writer.
    pub fn withdrawal(&mut self) -> Result<Withdrawal, Error> {
        let grant = self.archive.access.ok_or(Error::Denied)?.grant;
        self.archive.storage.withdrawal(grant)
    }

    pub fn start_minutes(
        parent: &Path,
        source: Source,
        grant: u128,
        now: &ClockReading,
    ) -> Result<Self, Error> {
        Self::start_layout(parent, source, grant, now, Layout::Minutes)
    }

    pub fn open_minutes(
        parent: &Path,
        source: Source,
        grant: u128,
        now: &ClockReading,
        period: RetentionPeriod,
    ) -> Result<Self, Error> {
        Self::open_layout(parent, source, grant, now, period, Layout::Minutes)
    }

    /// Reject a mismatched archive before the trial starts scanning children.
    pub fn enroll_minutes(&self) -> Result<Enrollment, Error> {
        if self.archive.storage.layout != Layout::Minutes {
            return Err(Error::Denied);
        }

        self.enroll()
    }

    /// The caller holds the enrollment from before acquisition. Publish complete batches
    /// in order, never merging a delayed observation into already published history.
    pub fn save_minute(
        &mut self,
        enrollment: &Enrollment,
        now: &ClockReading,
        samples: &[Sample<'_>],
    ) -> Result<(), Error> {
        self.save_minute_checked(enrollment, now, samples, || Ok(now.continuous_ns))
    }

    /// Check the live permission and clock again after syncing the staging file.
    /// A stalled write may have crossed the cutoff even inside a single minute.
    pub fn save_minute_checked(
        &mut self,
        enrollment: &Enrollment,
        now: &ClockReading,
        samples: &[Sample<'_>],
        continuous_now: impl Fn() -> Result<u64, Error>,
    ) -> Result<(), Error> {
        self.save_batch(enrollment, now, samples, continuous_now)
    }

    /// Save a minute directly from a shared process table, in each tick's scan order.
    pub fn save_indexed_minute_checked(
        &mut self,
        enrollment: &Enrollment,
        now: &ClockReading,
        samples: &[IndexedSample<'_>],
        continuous_now: impl Fn() -> Result<u64, Error>,
    ) -> Result<(), Error> {
        self.save_batch(enrollment, now, samples, continuous_now)
    }

    fn save_batch(
        &mut self,
        enrollment: &Enrollment,
        now: &ClockReading,
        samples: &[impl Input],
        continuous_now: impl Fn() -> Result<u64, Error>,
    ) -> Result<(), Error> {
        if self.archive.storage.layout != Layout::Minutes
            || !enrollment.0.ptr_eq(&Arc::downgrade(&self.archive.session))
        {
            return Err(Error::Denied);
        }

        let mut state = self.archive.write_access(now)?;
        let key = check_times(&state, samples)?;
        if samples.iter().any(|input| input.count() == 0) {
            return Err(Error::Damaged);
        }
        let mut remaining = retained(&state, samples)?;
        // Each retry drops at least one expired tick. Never stage a
        // shortened batch until the previous staging file has been removed.
        for _ in 0..remaining.len() {
            let storage = &mut self.archive.storage;
            let first = remaining[0].sample();
            check_previous(storage, &state, first)?;
            let packed = codec::pack(self.source, remaining)?;
            if storage.saved()? != Some(state) {
                return Err(Error::Denied);
            }

            let mut at = *now;
            let result = storage.seal_checked(&state, key, &packed, || {
                at.continuous_ns = continuous_now()?;
                if at.continuous_ns < state.last_ns {
                    return Err(Error::Denied);
                }
                if first.interval.first_ns < super::super::earliest(&at, state.period) {
                    return Err(Error::Expired);
                }
                Ok(())
            });
            if result != Err(Error::Expired) || at.continuous_ns <= state.last_ns {
                return result;
            }
            state = self.archive.write_access(&at)?;
            let fresh = retained(&state, remaining)?;
            assert!(fresh.len() < remaining.len());
            remaining = fresh;
        }
        unreachable!("each retry removed at least one sample")
    }

    pub fn lookup_interval(
        &mut self,
        now: &ClockReading,
        place: Place,
        identity: ProcessIdentity,
        sampled_ns: u64,
        take: impl FnMut(i32, Detail<'_>),
    ) -> Result<Reading, Error> {
        let state = self.lookup_access(now, Layout::Minutes, place.boot, sampled_ns)?;
        let storage = &mut self.archive.storage;
        let (reading, report, rows) = find(
            storage,
            state,
            place,
            identity,
            sampled_ns,
            state.earliest_ns,
        )?;
        report.show(self.source, &rows, take, || !storage.withdrawn())?;
        Ok(reading)
    }
}

// A replacement access record is published before deletion. Check the
// listing and any straddling batches before trusting it on a held card.
pub(super) fn progress(
    permission: &super::super::storage::Permission,
    prior: Access,
) -> Result<(std::fs::File, Access), Error> {
    let mut storage = permission.inspect()?;
    let marker = storage.marker()?;
    let state = storage.saved()?.ok_or(Error::Denied)?;
    if state.grant != prior.grant
        || state.boot != prior.boot
        || state.granted_ns != prior.granted_ns
        || (prior.stopped && !state.stopped)
        || state.last_ns < prior.last_ns
        || state.earliest_ns < prior.earliest_ns
    {
        return Err(Error::Denied);
    }

    for key in published(&mut storage, &state, state.earliest_ns)? {
        if at_cut(key, state.earliest_ns, state.granted_ns) {
            let bytes = read(&storage, &state, key)?;
            let ticks = codec::read_ticks(storage.source, &state, key, &bytes, codec::Keep::None)?;
            if ticks
                .iter()
                .any(|tick| tick.interval.first_ns < state.earliest_ns)
            {
                return Err(Error::PendingDeletion);
            }
        }
    }

    Ok((marker, state))
}

fn published<Guard>(
    storage: &mut Storage<Guard>,
    state: &Access,
    floor: u64,
) -> Result<Vec<u64>, Error> {
    let (times, complete) = storage.times()?;
    if !complete || times.iter().any(|&key| key < floor || key > state.last_ns) {
        return Err(Error::PendingDeletion);
    }

    Ok(times)
}

fn at_cut(key: u64, floor: u64, granted_ns: u64) -> bool {
    floor > granted_ns && key.strict_sub(floor) < MINUTE + NANOSECONDS_PER_SECOND
}

fn find<Guard>(
    storage: &mut Storage<Guard>,
    state: Access,
    place: Place,
    identity: ProcessIdentity,
    sampled_ns: u64,
    floor: u64,
) -> Result<(Reading, Report, Vec<u8>), Error> {
    let mut found = None;
    for key in published(storage, &state, floor)? {
        // A batch straddling a cut may still contain an expired prefix.
        // Check the boundary as well as the requested second before serving either.
        if !at_cut(key, floor, state.granted_ns)
            && (key < sampled_ns || key.strict_sub(sampled_ns) >= MINUTE + NANOSECONDS_PER_SECOND)
        {
            continue;
        }

        let bytes = read(storage, &state, key)?;
        let ticks = codec::decode(storage.source, &state, key, &bytes)?;
        for tick in ticks {
            if tick.interval.first_ns < floor {
                if tick.place == place && tick.sampled_ns == sampled_ns {
                    return Err(Error::Expired);
                }
                return Err(Error::PendingDeletion);
            }
            if tick.place != place || tick.sampled_ns != sampled_ns {
                continue;
            }

            for process in tick.processes {
                if process.identity == identity {
                    if found.is_some() {
                        return Err(Error::Damaged);
                    }
                    found = Some((
                        tick.interval,
                        process.report(tick.interval),
                        process.rows.to_vec(),
                    ));
                }
            }
        }
    }

    let (interval, report, rows) = found.ok_or(Error::Missing)?;
    if interval.first_ns < state.earliest_ns || storage.saved()? != Some(state) {
        return Err(Error::Denied);
    }

    let reading = Reading {
        interval,
        count: report.count,
        coverage: report.coverage,
    };
    Ok((reading, report, rows))
}

fn check_previous(storage: &mut Storage, state: &Access, first: &Sample<'_>) -> Result<(), Error> {
    let (times, complete) = storage.times()?;
    if !complete {
        return Err(Error::Damaged);
    }

    let Some(key) = times.into_iter().max() else {
        return Ok(());
    };

    let bytes = read(storage, state, key)?;
    let ticks = codec::read_ticks(storage.source, state, key, &bytes, codec::Keep::None)?;
    let prior = ticks.last().ok_or(Error::Damaged)?;
    if !follows(&prior.sample(), first) {
        return Err(Error::Damaged);
    }

    Ok(())
}

fn follows(prior: &Sample<'_>, next: &Sample<'_>) -> bool {
    prior.interval.last_ns < next.interval.first_ns
        && prior.sampled_ns < next.sampled_ns
        && (prior.place.run != next.place.run || prior.place.tick < next.place.tick)
}

// A verified scan might have happened at the very first instant of the interval.
// Apply the persisted floor even to batches queued before retention was shortened.
fn retained<'a, T: Input>(state: &Access, samples: &'a [T]) -> Result<&'a [T], Error> {
    let first =
        samples.partition_point(|input| input.sample().interval.first_ns < state.earliest_ns);
    if first == samples.len() {
        return Err(Error::Expired);
    }

    Ok(&samples[first..])
}

pub(in crate::lifecycle::sensitive) fn trim(
    storage: &Storage,
    state: &Access,
    key: u64,
) -> Result<(), Error> {
    // Only skip decompression after checking the sealed key against the filename.
    let result = if key.strict_sub(state.earliest_ns) >= MINUTE + NANOSECONDS_PER_SECOND {
        storage.reveal(state, key, |_| ())
    } else {
        trim_partial(storage, state, key)
    };
    if matches!(result, Err(Error::Damaged | Error::Full)) {
        // A corrupt minute or an unrepresentable suffix cannot keep expired private rows.
        storage.remove(&crate::names::Name::decimal(key))?;
    }

    result
}

fn trim_partial(storage: &Storage, state: &Access, key: u64) -> Result<(), Error> {
    let bytes = read(storage, state, key)?;
    let ticks = codec::read_ticks(storage.source, state, key, &bytes, codec::Keep::Suffix)?;
    let samples: Vec<_> = ticks.iter().map(codec::Tick::sample).collect();
    let kept = retained(state, &samples)?;
    if kept.len() < samples.len() {
        let packed = codec::pack(storage.source, kept)?;
        storage.replace(state, key, &packed)?;
    }

    Ok(())
}

fn read<Guard>(storage: &Storage<Guard>, state: &Access, key: u64) -> Result<Rows<u8>, Error> {
    storage.reveal(state, key, codec::unpack)?
}

fn check_times(state: &Access, samples: &[impl Input]) -> Result<u64, Error> {
    let first = samples.first().ok_or(Error::Damaged)?.sample();
    if samples.len() > 60 {
        return Err(Error::Full);
    }

    let mut previous: Option<&Sample<'_>> = None;
    for input in samples {
        let sample = input.sample();
        let interval = sample.interval;
        if sample.place.boot != state.boot
            || interval.first_ns < state.granted_ns
            || interval.last_ns > state.last_ns
        {
            return Err(Error::Denied);
        }

        // Floor wall times to minute numbers. Age and order use continuous time.
        if sample.place.run != first.place.run
            || sample.place.wall_ns / MINUTE != first.place.wall_ns / MINUTE
            || sample.sampled_ns == 0
            || interval.first_ns < sample.sampled_ns
            || interval.last_ns < interval.first_ns
            || interval.last_ns.strict_sub(sample.sampled_ns) >= NANOSECONDS_PER_SECOND
            || sample.sampled_ns.saturating_sub(first.sampled_ns) >= MINUTE
            || previous.is_some_and(|prior| !follows(prior, sample))
        {
            return Err(Error::Damaged);
        }
        previous = Some(sample);
    }

    Ok(samples
        .last()
        .ok_or(Error::Damaged)?
        .sample()
        .interval
        .first_ns)
}

impl Observation<'_> {
    fn report(&self, interval: Interval) -> Report {
        Report {
            continuous_ns: interval.first_ns,
            coverage: self.coverage,
            count: self.count,
        }
    }
}
