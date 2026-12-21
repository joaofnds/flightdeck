//! One compressed batch per sampled minute of a controlled run. The file name is the
//! last interval's lower bound, so the file expires when its last possible hold does.
use std::path::Path;
use std::rc::Rc;

use super::{
    Coverage, Detail, Enrollment, Error, Layout, Place, ProcessIdentity, Report, Source, Store,
};
use crate::lifecycle::sensitive::storage::{Access, Storage};
use crate::retention::{ClockReading, NANOSECONDS_PER_SECOND, RetentionPeriod};

mod codec;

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

impl Store {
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
        if self.archive.storage.layout != Layout::Minutes
            || !enrollment.0.ptr_eq(&Rc::downgrade(&self.archive.session))
        {
            return Err(Error::Denied);
        }

        let state = self.archive.write_access(now)?;
        let key = check(&state, samples)?;
        let samples = retained(&state, samples)?;

        let storage = &mut self.archive.storage;
        check_previous(storage, &state, &samples[0])?;

        let packed = codec::pack(self.source, samples)?;
        if storage.saved()? != Some(state) {
            return Err(Error::Denied);
        }

        storage.seal(&state, key, &packed)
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
        let (times, complete) = storage.times()?;
        if !complete {
            return Err(Error::Damaged);
        }

        let mut found = None;
        for key in times {
            if key < sampled_ns || key.strict_sub(sampled_ns) >= MINUTE + NANOSECONDS_PER_SECOND {
                continue;
            }

            let bytes = read(storage, &state, key)?;
            let ticks = codec::decode(self.source, &state, key, &bytes)?;
            for tick in ticks {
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

        report.show(self.source, &rows, take)?;
        Ok(Reading {
            interval,
            count: report.count,
            coverage: report.coverage,
        })
    }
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
    let ticks = codec::decode(storage.source, state, key, &bytes)?;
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
fn retained<'a>(state: &Access, samples: &'a [Sample<'a>]) -> Result<&'a [Sample<'a>], Error> {
    let first = samples.partition_point(|sample| sample.interval.first_ns < state.earliest_ns);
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
    let ticks = codec::decode(storage.source, state, key, &bytes)?;
    let samples: Vec<_> = ticks.iter().map(codec::Tick::sample).collect();
    let kept = retained(state, &samples)?;
    if kept.len() < samples.len() {
        let packed = codec::pack(storage.source, kept)?;
        storage.replace(state, key, &packed)?;
    }

    Ok(())
}

fn read(storage: &Storage, state: &Access, key: u64) -> Result<Vec<u8>, Error> {
    storage.reveal(state, key, codec::unpack)?
}

fn check(state: &Access, samples: &[Sample<'_>]) -> Result<u64, Error> {
    let first = samples.first().ok_or(Error::Damaged)?;
    if samples.len() > 60 {
        return Err(Error::Full);
    }

    let mut previous: Option<&Sample<'_>> = None;
    for sample in samples {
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
            || sample.processes.is_empty()
            || previous.is_some_and(|prior| !follows(prior, sample))
        {
            return Err(Error::Damaged);
        }
        previous = Some(sample);
    }

    Ok(samples.last().ok_or(Error::Damaged)?.interval.first_ns)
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
