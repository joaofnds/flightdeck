//! One compressed batch per sampled minute of a controlled run. The file name is the
//! last interval's lower bound, so the file expires when its last possible hold does.
use std::path::Path;
use std::sync::Arc;

use super::{
    Choice, Coverage, Detail, Enrollment, Error, Layout, Place, ProcessIdentity, Report, Source,
    Store, Witness,
};
use crate::directory::Directory;
use crate::lifecycle::sensitive::Archive;
use crate::lifecycle::sensitive::storage::{Access, Checked, Storage, Withdrawal};
use crate::open_file::Rows;
use crate::retention::{ClockReading, NANOSECONDS_PER_SECOND, RetentionPeriod};

mod codec;

/// Maximum simultaneous process lists in one archived sample.
pub const PROCESSES_MAX: usize = 12_000;

const MINUTE: u64 = 60 * NANOSECONDS_PER_SECOND;

/// Inclusive bounds from the sample, or the first scan where the last one ended or the session
/// began after the sample, through the last identity check. The process was observed somewhere
/// inside them, not throughout the interval.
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

/// What a save asks of its caller as it goes. A closure answers for a caller that never rests.
pub trait Caller {
    /// The continuous clock now, or why the save may no longer publish.
    ///
    /// # Errors
    ///
    /// Where the permission is gone or the clock cannot be read.
    fn now(&self) -> Result<u64, Error>;

    /// Runs between two steps, so the caller can spread a save over time. The step after it checks
    /// everything it would after a stalled write.
    fn rest(&self) {}
}

impl<F: Fn() -> Result<u64, Error>> Caller for F {
    fn now(&self) -> Result<u64, Error> {
        self()
    }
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

/// What one process's observation holds, before its rows are shown.
struct Found {
    reading: Reading,
    report: Report,
    rows: Vec<u8>,
}

/// Reads again where a step of the recorder may have come in between, which looks like a refusal or
/// an unfinished deletion. The next read meets the archive after that step. Of 300,000 reads made
/// through saves one right after the other, four needed a third.
pub(super) fn reread<T>(mut read: impl FnMut() -> Result<T, Error>) -> Result<T, Error> {
    const READS_MAX: usize = 4;

    for _ in 1..READS_MAX {
        let found = read();
        if !matches!(
            found,
            Err(Error::Denied | Error::Busy | Error::PendingDeletion)
        ) {
            return found;
        }
    }
    read()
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
        if !matches!(path.file_name()?.to_str()?, "recording" | "files") || recording == (0, 0) {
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
        clock: impl Fn() -> std::io::Result<ClockReading>,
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
        if storage.recording.map(|recording| recording.identity) != Some(self.recording) {
            return Err(Error::Denied);
        }

        let (
            Found {
                reading,
                report,
                rows,
            },
            witness,
        ) = reread(|| self.lookup_once(&mut storage, place, identity, sampled_ns, &clock))?;

        report.show(source, &rows, take, || {
            witness.valid() || witness.check(reading.interval, &clock).is_ok()
        })?;
        Ok(Some((reading, witness)))
    }

    fn lookup_once(
        &self,
        storage: &mut Storage<()>,
        place: Place,
        identity: ProcessIdentity,
        sampled_ns: u64,
        clock: impl Fn() -> std::io::Result<ClockReading>,
    ) -> Result<(Found, Witness), Error> {
        let state = storage.saved()?.ok_or(Error::Denied)?;
        // Read after the record, since a save in between would put the record ahead of the clock.
        let now = clock()?;
        // Nothing saved before a restart of the Mac is shown after it, and the choice itself stays.
        if place.boot != now.boot || state.boot != now.boot {
            return Err(Error::Missing);
        }
        if !state.valid_at(&now) {
            return Err(Error::Denied);
        }
        let floor = state
            .earliest_ns
            .max(super::super::earliest(&now, state.period));
        state.check_sample(sampled_ns, floor)?;
        let found = find(storage, state, place, identity, sampled_ns, floor)?;
        let mut witness = Witness::read(storage, state)?;
        witness.recording = Some((self.path.clone(), self.recording));
        witness.check(found.reading.interval, clock)?;
        Ok((found, witness))
    }
}

fn fresh_grant() -> Result<u128, Error> {
    use std::io::Read;
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let grant = u128::from_ne_bytes(bytes);
    if grant == 0 {
        return Err(Error::Denied);
    }
    Ok(grant)
}

impl Store {
    /// Settings reads the durable choice even while the worker is stopped
    /// or replacing its access marker. Never recover or create on inspection.
    pub fn enabled_in(parent: &Directory, source: Source) -> Result<bool, Error> {
        match Storage::inspect(parent, source) {
            Ok(storage) => Ok(storage
                .recording
                .is_some_and(|recording| recording.application)
                && storage.permission()?.is_some()),
            Err(Error::Missing) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Read the permission separately so that losing access to an archive
    /// never takes away the ability to withdraw its grant.
    pub fn choice_in(parent: &Directory, source: Source) -> Result<Option<Choice>, Error> {
        Ok(source.choice(parent)?.map(Choice))
    }

    /// Settings must distinguish an empty archive from a withdrawal
    /// still awaiting erasure after the recorder or app restarted.
    pub fn deletion_pending_in(parent: &Directory, source: Source) -> Result<bool, Error> {
        Storage::deletion_pending(parent, source)
    }

    /// An explicit opt-in belongs to exactly one ordinary recording. Repeating
    /// the choice must not replace its grant or destroy a running worker's rows.
    pub fn enable_in(
        parent: &Directory,
        source: Source,
        now: &ClockReading,
        period: RetentionPeriod,
    ) -> Result<(), Error> {
        Self::enable(parent, source, now, period, None)
    }

    /// Require the ordinary recording held by Settings when the user opted in.
    pub fn enable_at(
        parent: &Directory,
        source: Source,
        now: &ClockReading,
        period: RetentionPeriod,
        expected: (u64, u64),
    ) -> Result<(), Error> {
        Self::enable(parent, source, now, period, Some(expected))
    }

    fn enable(
        parent: &Directory,
        source: Source,
        now: &ClockReading,
        period: RetentionPeriod,
        expected: Option<(u64, u64)>,
    ) -> Result<(), Error> {
        if now.boot == 0 {
            return Err(Error::Denied);
        }
        let _settings = Storage::settings_lock(parent)?;
        let storage = match Storage::application(parent, source, true, expected) {
            Err(Error::Busy) => {
                let active = Storage::inspect(parent, source)?;
                active.check_application(expected)?;
                return active.permission()?.map(|_| ()).ok_or(Error::Busy);
            }
            result => result?,
        };
        if storage.permission()?.is_some() {
            return Ok(());
        }
        Archive::grant(storage, fresh_grant()?, now, period)?;
        Ok(())
    }

    /// Withdraw immediately. Retry after the writer releases its lock
    /// if the private rows still need to be removed.
    pub fn disable_in(parent: &Directory, source: Source) -> Result<(), Error> {
        let _settings = Storage::settings_lock(parent)?;
        Storage::disable(parent, source)
    }

    /// Compare and withdraw under the Settings lock. A cleanup retry
    /// passes None and cannot cancel a later opt-in.
    pub fn disable_if_in(
        parent: &Directory,
        source: Source,
        expected: Option<Choice>,
    ) -> Result<(), Error> {
        let _settings = Storage::settings_lock(parent)?;
        if Self::choice_in(parent, source)? != expected {
            return Err(Error::Denied);
        }
        Storage::disable(parent, source)
    }

    /// Only the worker resumes a stopped grant. No permission is created
    /// on startup, even when removal was interrupted after withdrawal.
    pub fn resume_in(
        parent: &Directory,
        source: Source,
        now: &ClockReading,
        period: RetentionPeriod,
    ) -> Result<Option<Self>, Error> {
        Self::reopen_in(parent, source, now, period, &Checked::default())
    }

    /// Resume an archive this program had open before, without reading again the minutes it
    /// checked then and nothing changed since.
    pub fn reopen_in(
        parent: &Directory,
        source: Source,
        now: &ClockReading,
        period: RetentionPeriod,
        checked: &Checked,
    ) -> Result<Option<Self>, Error> {
        let mut storage = match Storage::application(parent, source, false, None) {
            Ok(storage) => storage,
            Err(Error::Missing) => return Ok(None),
            Err(error) => return Err(error),
        };
        storage.checked = checked.clone();
        // saved() checks the separate permission against this exact recording.
        let saved = storage.saved()?;
        // Settings or the previous worker could have published after the
        // caller sampled its clock. Retry with a fresh clock, preserving the grant.
        if saved.is_some_and(|state| state.boot == now.boot && state.last_ns > now.continuous_ns) {
            return Err(Error::Busy);
        }
        if let Some(state) = saved
            && state.boot != now.boot
        {
            let archive = Archive::carry_over(storage, state.grant, now, period)?;
            return Ok(Some(Self { archive, source }));
        }
        let mut archive = Archive::load(storage, saved, now)?;
        if archive.access.is_none() {
            return Ok(None);
        }
        archive.change(now, period, false)?;
        Ok(Some(Self { archive, source }))
    }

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
        let archive = Archive::start(directory, source, Layout::Minutes, fresh_grant()?, now)?;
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
        self.save_minute_checked(enrollment, now, samples, &|| Ok(now.continuous_ns))
    }

    /// Check the live permission and clock again after syncing the staging file.
    /// A stalled write may have crossed the cutoff even inside a single minute.
    pub fn save_minute_checked(
        &mut self,
        enrollment: &Enrollment,
        now: &ClockReading,
        samples: &[Sample<'_>],
        caller: &impl Caller,
    ) -> Result<(), Error> {
        self.save_batch(enrollment, now, samples, caller)
    }

    /// Save a minute directly from a shared process table, in each tick's scan order.
    pub fn save_indexed_minute_checked(
        &mut self,
        enrollment: &Enrollment,
        now: &ClockReading,
        samples: &[IndexedSample<'_>],
        caller: &impl Caller,
    ) -> Result<(), Error> {
        self.save_batch(enrollment, now, samples, caller)
    }

    fn save_batch(
        &mut self,
        enrollment: &Enrollment,
        now: &ClockReading,
        samples: &[impl Input],
        caller: &impl Caller,
    ) -> Result<(), Error> {
        if self.archive.storage.layout != Layout::Minutes
            || !enrollment.0.ptr_eq(&Arc::downgrade(&self.archive.session))
        {
            return Err(Error::Denied);
        }

        let mut state = self.archive.write_access(now)?;
        caller.rest();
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
            let encoded = codec::encode(self.source, remaining)?;
            caller.rest();

            let mut at = *now;
            let mut kept = || {
                at.continuous_ns = caller.now()?;
                if at.continuous_ns < state.last_ns {
                    return Err(Error::Denied);
                }
                if first.interval.first_ns < super::super::earliest(&at, state.period) {
                    return Err(Error::Expired);
                }
                Ok(())
            };
            // The rest can outlast the retention, as where the Mac slept through it, and a tick
            // that expired never goes to disk.
            let result = kept().and_then(|()| {
                let packed = codec::compress(&encoded)?;
                drop(encoded);
                if storage.saved()? != Some(state) {
                    return Err(Error::Denied);
                }
                storage.seal_checked(&state, key, &packed, kept)
            });
            if result.is_ok() {
                storage.newest = remaining.last().map(|input| (key, End::of(input.sample())));
            }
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
        let Found {
            reading,
            report,
            rows,
        } = find(
            storage,
            state,
            place,
            identity,
            sampled_ns,
            state.earliest_ns,
        )?;
        report.show(self.source, &rows, take, || storage.authorized(state.grant))?;
        Ok(reading)
    }
}

// A deletion can fail, and a change of the retention period publishes the
// access record before it deletes. Check the listing and any straddling
// batches before trusting the record on a held card.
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
        || state.last_ns < prior.last_ns
        || state.earliest_ns < prior.earliest_ns
    {
        return Err(Error::Denied);
    }

    for key in published(&mut storage, &state)? {
        if at_cut(key, state.earliest_ns, state.granted_ns) {
            let bytes = read_published(&storage, &state, key)?;
            let minute = codec::decode(storage.source, &state, key, &bytes)?;
            if minute
                .ticks
                .iter()
                .any(|tick| tick.interval.first_ns < state.earliest_ns)
            {
                return Err(Error::PendingDeletion);
            }
        }
    }

    Ok((marker, state))
}

// A row below the writer's published cut means a deletion did not finish.
// The clock can move beyond that cut between scheduled cleanup passes.
fn published<Guard>(storage: &mut Storage<Guard>, state: &Access) -> Result<Vec<u64>, Error> {
    let (times, complete) = storage.times()?;
    if !complete
        || times
            .iter()
            .any(|&key| key < state.earliest_ns || key > state.last_ns)
    {
        return Err(Error::PendingDeletion);
    }

    Ok(times)
}

/// Reads a minute the listing gave. The recorder may have deleted it since.
fn read_published<Guard>(
    storage: &Storage<Guard>,
    state: &Access,
    key: u64,
) -> Result<Rows<u8>, Error> {
    match read(storage, state, key) {
        Err(Error::Missing) => Err(Error::Busy),
        result => result,
    }
}

fn at_cut(key: u64, floor: u64, granted_ns: u64) -> bool {
    floor > granted_ns && key.strict_sub(floor) < MINUTE + NANOSECONDS_PER_SECOND
}

/// Check a completed benchmark one batch at a time. No paths, addresses or
/// descriptor numbers leave the decoder, and inspection never starts a writer.
#[cfg(feature = "fixtures")]
pub fn check_counts(
    parent: &Directory,
    source: Source,
    now: &ClockReading,
    mut check: impl FnMut(Place, u64, &[(ProcessIdentity, u32)]) -> bool,
) -> Result<(), Error> {
    let mut storage = Storage::inspect(parent, source)?;
    let state = storage.saved()?.ok_or(Error::Denied)?;
    if !state.valid_at(now)
        || !storage
            .recording
            .is_some_and(|recording| recording.application)
    {
        return Err(Error::Denied);
    }
    let floor = state
        .earliest_ns
        .max(super::super::earliest(now, state.period));
    let mut keys = published(&mut storage, &state)?;
    keys.sort_unstable();
    let mut counts = Vec::new();
    for key in keys {
        let bytes = read(&storage, &state, key)?;
        let minute = codec::decode(source, &state, key, &bytes)?;
        for tick in &minute.ticks {
            state.check_sample(tick.sampled_ns, floor)?;
            if tick.interval.first_ns < floor {
                return Err(Error::Expired);
            }
            if storage.saved()? != Some(state) {
                return Err(Error::Denied);
            }
            counts.clear();
            counts.extend(
                minute
                    .processes_at(tick)
                    .map(|row| (row.identity, row.count)),
            );
            if !check(tick.place, tick.sampled_ns, &counts) {
                return Err(Error::Missing);
            }
        }
    }
    if storage.saved()? != Some(state) {
        return Err(Error::Denied);
    }
    Ok(())
}

fn find<Guard>(
    storage: &mut Storage<Guard>,
    state: Access,
    place: Place,
    identity: ProcessIdentity,
    sampled_ns: u64,
    floor: u64,
) -> Result<Found, Error> {
    let mut found = None;
    for key in published(storage, &state)? {
        // A batch straddling a cut may still contain an expired prefix.
        // Check the boundary as well as the requested second before serving either.
        if !at_cut(key, state.earliest_ns, state.granted_ns)
            && (key < sampled_ns || key.strict_sub(sampled_ns) >= MINUTE + NANOSECONDS_PER_SECOND)
        {
            continue;
        }

        let bytes = read_published(storage, &state, key)?;
        let minute = codec::decode(storage.source, &state, key, &bytes)?;
        for tick in &minute.ticks {
            if tick.interval.first_ns < state.earliest_ns {
                return Err(Error::PendingDeletion);
            }
            if tick.place != place || tick.sampled_ns != sampled_ns {
                continue;
            }
            if tick.interval.first_ns < floor {
                return Err(Error::Expired);
            }

            for process in minute.processes_at(tick) {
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
    Ok(Found {
        reading,
        report,
        rows,
    })
}

fn check_previous(storage: &mut Storage, state: &Access, first: &Sample<'_>) -> Result<(), Error> {
    let (times, complete) = storage.times()?;
    if !complete {
        return Err(Error::Damaged);
    }

    let Some(key) = times.into_iter().max() else {
        return Ok(());
    };

    let end = match storage.newest {
        Some((newest, end)) if newest == key => end,
        _ => read_end(storage, state, key)?,
    };
    if !end.precedes(first) {
        return Err(Error::Damaged);
    }

    Ok(())
}

fn read_end(storage: &Storage, state: &Access, key: u64) -> Result<End, Error> {
    let bytes = read(storage, state, key)?;
    let minute = codec::decode(storage.source, state, key, &bytes)?;
    let samples = minute.samples();
    let last = samples.last().ok_or(Error::Damaged)?;

    Ok(End::of(&last.sample))
}

/// The last scan of a minute, which every later one must follow.
#[derive(Clone, Copy)]
pub(in crate::lifecycle::sensitive) struct End {
    run: [u8; 16],
    tick: u64,
    sampled_ns: u64,
    last_ns: u64,
}

impl End {
    fn of(sample: &Sample<'_>) -> Self {
        Self {
            run: sample.place.run,
            tick: sample.place.tick,
            sampled_ns: sample.sampled_ns,
            last_ns: sample.interval.last_ns,
        }
    }

    fn precedes(&self, next: &Sample<'_>) -> bool {
        self.last_ns < next.interval.first_ns
            && self.sampled_ns < next.sampled_ns
            && (self.run != next.place.run || self.tick < next.place.tick)
    }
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

/// Whether the minute at `key` may hold observations the cut has passed, or be wholly past it.
pub(in crate::lifecycle::sensitive) fn near_cut(state: &Access, key: u64) -> bool {
    key.saturating_sub(state.earliest_ns) < MINUTE + NANOSECONDS_PER_SECOND
}

pub(in crate::lifecycle::sensitive) fn trim(
    storage: &Storage,
    state: &Access,
    key: u64,
) -> Result<(), Error> {
    // Only skip decompression after checking the sealed key against the filename.
    let result = if near_cut(state, key) {
        trim_partial(storage, state, key)
    } else {
        storage.reveal(state, key, |_| ())
    };
    if matches!(result, Err(Error::Damaged | Error::Full)) {
        // A corrupt minute or an unrepresentable suffix cannot keep expired private rows.
        storage.remove(&crate::names::Name::decimal(key))?;
    }

    result
}

fn trim_partial(storage: &Storage, state: &Access, key: u64) -> Result<(), Error> {
    let bytes = read(storage, state, key)?;
    let minute = codec::decode(storage.source, state, key, &bytes)?;
    let samples = minute.samples();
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
            || previous.is_some_and(|prior| !End::of(prior).precedes(sample))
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
