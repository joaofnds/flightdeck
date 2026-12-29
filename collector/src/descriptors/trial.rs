//! A controlled trial owns the grants it enrolled with. A caller cannot attach
//! another store to pending observations or keep a separate control for a save.

use super::{
    Choices, Coverage, Failure, Gap, History, Interval, Reading, SECOND_NS, Snapshot, Source,
};
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::Error;
use recording_files::lifecycle::sensitive::descriptors::minutes::{
    IndexedSample, Observation, Sample,
};
use recording_files::lifecycle::sensitive::descriptors::{Enrollment, Store};
use recording_files::read::Place;
use recording_files::retention::ClockReading;
use recording_files::second::{ProcessIdentity, Second};
use std::io;
use std::process::Child;
use std::sync::Arc;

pub(super) mod early;
mod latest;
mod queue;
#[cfg(test)]
pub(crate) mod replay;
use queue::Writer;

pub struct Trial<const SOURCES: usize> {
    history: History,
    scope: Scope,
    stores: [Writer; SOURCES],
}

enum Scope {
    Enrolled(latest::Latest),
    Eligible,
}

struct Destination {
    store: Store,
    enrollment: Enrollment,
    next: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SaveError {
    Gap(Gap),
    Storage(Error),
}

impl<const SOURCES: usize> Trial<SOURCES> {
    pub fn new(stores: [Store; SOURCES], children: &mut [&mut Child]) -> io::Result<Self> {
        Self::start(stores, Scope::Enrolled(latest::Latest::new()), |choices| {
            // Reserve two verified lists, the latest attempt and the incoming tick per child.
            History::with_capacity(choices, children, 4, super::TARGETS)
        })
    }

    fn start(
        stores: [Store; SOURCES],
        scope: Scope,
        history: impl FnOnce(Choices) -> io::Result<History>,
    ) -> io::Result<Self> {
        if !(1..=2).contains(&SOURCES) {
            return Err(io::ErrorKind::InvalidInput.into());
        }

        let mut choices = Choices::default();
        let mut enrolled = Vec::with_capacity(SOURCES);
        for store in stores {
            let enabled = match store.source() {
                Source::Files => &mut choices.files,
                Source::Network => &mut choices.network,
            };
            if *enabled {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let enrollment = store
                .enroll_minutes()
                .map_err(|_| io::ErrorKind::InvalidInput)?;
            enrolled.push(Destination {
                store,
                enrollment,
                next: 0,
            });
            *enabled = true;
        }

        let mut history = history(choices)?;
        let mut writers = Vec::with_capacity(SOURCES);
        let timebase = history.timebase;
        let began = history.began.ok_or(io::ErrorKind::InvalidInput)?;
        let saves = Arc::new(queue::Saves::default());
        for destination in enrolled {
            let writer = Writer::start(
                destination,
                history.control(),
                Arc::clone(&saves),
                began,
                move || timebase.checked_nanoseconds(crate::clock::now()),
            )?;
            // With a shorter grant, each in-memory tick must be erasable
            // independently. The minute encoder still shares identical lists.
            match writer.source {
                Source::Files => history.separate.files = writer.short(),
                Source::Network => history.separate.network = writer.short(),
            }
            writers.push(writer);
        }
        Ok(Self {
            stores: writers
                .try_into()
                .map_err(|_| io::ErrorKind::InvalidInput)?,
            history,
            scope,
        })
    }

    pub fn enrollment(&self) -> &[Result<ProcessIdentity, Failure>] {
        self.history.enrollment()
    }

    /// Include a controlled child in subsequent scans under the original grants.
    /// Repeating the same verified identity consumes no additional slot.
    pub fn enroll_child(&mut self, child: &mut Child) -> Result<(), Gap> {
        self.maintain();
        let history = &mut self.history;
        if matches!(self.scope, Scope::Eligible)
            || history.control.acquiring() == Choices::default()
        {
            return Err(Gap::Off);
        }
        if history.now().is_none() {
            return Err(Gap::Expired);
        }
        let identity = super::target(history.timebase, child).map_err(Gap::Failed)?;
        if history.targets.contains(&Ok(identity)) {
            return Ok(());
        }
        if history.targets.len() == super::TARGETS {
            return Err(Gap::Full);
        }
        history.targets.push(Ok(identity));
        Ok(())
    }

    /// Run between appends while idle, including immediately on wake.
    pub fn maintain(&mut self) {
        if matches!(self.scope, Scope::Eligible) {
            for writer in &self.stores {
                writer.recheck();
            }
        }
        self.history.maintain();
        for writer in &mut self.stores {
            writer.maintain(&mut self.history);
        }
    }

    /// The bounded acquisition step does no file I/O.
    pub fn record(&mut self, position: AppendPosition, second: &Second) {
        self.maintain();
        let history = &mut self.history;
        let Scope::Enrolled(latest) = &mut self.scope else {
            return;
        };
        let first = history.snapshots.len();
        let files = history.files.len();
        let network = history.network.len();
        history.record(position, second);
        if history.snapshots.len() <= first {
            return;
        }
        for writer in &mut self.stores {
            let (bytes, start) = match writer.source {
                Source::Files => (&mut history.files, files),
                Source::Network => (&mut history.network, network),
            };
            writer.offer(&mut history.snapshots[first..], bytes, start);
        }
        latest.keep(history, first);
    }

    /// Inspect the current scan. For earlier observations use the archive,
    /// since the scanner releases superseded lists after each handoff.
    pub fn report(
        &self,
        place: Place,
        identity: ProcessIdentity,
        source: Source,
    ) -> Result<Reading, Gap> {
        let writer = self
            .stores
            .iter()
            .find(|writer| writer.source == source)
            .ok_or(Gap::Off)?;
        if matches!(self.scope, Scope::Eligible) {
            writer.recheck();
        }
        let report = self.history.report(place, identity, source);
        if report == Err(Gap::Missed)
            && let Scope::Enrolled(latest) = &self.scope
            && latest.expired(&place, &identity, source, writer.floor())
        {
            return Err(Gap::Expired);
        }
        let reading = report?;
        if reading.interval.first_ns < writer.floor() {
            return Err(Gap::Expired);
        }
        Ok(reading)
    }

    /// Once the last save has replied, does this source have any observations
    /// or overflow to report? A tick may contain no eligible processes.
    #[cfg(feature = "process-history")]
    #[must_use]
    pub fn pending(&self, source: Source) -> bool {
        self.stores
            .iter()
            .any(|writer| writer.source == source && writer.pending())
    }

    /// Publish this source's pending ticks outside acquisition. Flush at minute
    /// boundaries or at the end of the trial, before stopping either grant.
    /// Report a gap even if other children were saved. Storage errors take
    /// precedence, and a failed batch never implies earlier writes rolled back.
    pub fn save(&mut self, now: &ClockReading, source: Source) -> Result<(), SaveError> {
        self.start_save(now, source)?;
        self.finish_save(source)
    }

    /// Queue a flush after the ticks already offered. Keep scanning while the
    /// write runs. Only one flush per source can await acknowledgement.
    pub fn start_save(&mut self, now: &ClockReading, source: Source) -> Result<(), SaveError> {
        if self.history.control.acquiring() == Choices::default() {
            return Err(SaveError::Gap(Gap::Off));
        }
        self.history.readable(source).map_err(SaveError::Gap)?;
        self.writer(source)?.start_save(now)
    }

    /// Wait outside acquisition. Later ticks belong to the next flush.
    pub fn finish_save(&mut self, source: Source) -> Result<(), SaveError> {
        let result = self.writer(source)?.finish_save();
        self.maintain();
        result
    }

    fn writer(&mut self, source: Source) -> Result<&mut Writer, SaveError> {
        self.stores
            .iter_mut()
            .find(|writer| writer.source == source)
            .ok_or(SaveError::Gap(Gap::Off))
    }

    #[cfg(test)]
    pub(crate) fn expire(&mut self) {
        let cutoff =
            self.history.began.unwrap() + crate::u64_from_usize(super::SECONDS) * SECOND_NS;
        self.history.maintain_at(Some(cutoff));
    }

    #[cfg(test)]
    pub(crate) fn pause_writer(&mut self, source: Source) -> std::sync::mpsc::SyncSender<()> {
        self.writer(source).unwrap().pause()
    }

    pub fn revoke(&mut self, source: Source) -> Result<(), Error> {
        self.history.control.revoke(source);
        self.history.maintain();
        self.writer(source).map_err(|_| Error::Denied)?.revoke()
    }

    pub fn stop(&mut self, now: &ClockReading) -> Result<(), SaveError> {
        self.history.control.stop();
        self.history.maintain_at(None);
        let stops = self.stores.each_ref().map(|writer| writer.stop(now));
        let mut result = Ok(());
        for (writer, stop) in self.stores.iter_mut().zip(stops) {
            let stopped = writer.stopped(stop);
            if result.is_ok() || matches!(stopped, Err(SaveError::Storage(_))) {
                result = stopped;
            }
        }
        result
    }
}

struct Batch {
    ticks: Vec<Tick>,
    snapshots: Vec<Process>,
    indexes: Vec<u32>,
    bytes: Vec<u8>,
}

struct Tick {
    place: Place,
    sampled_ns: u64,
    interval: Option<Interval>,
    // Save requests count all offered scans. Only verified ones have indexes.
    end: usize,
    verified: std::ops::Range<usize>,
    gap: Option<Gap>,
}

impl Batch {
    fn offered(&self) -> usize {
        self.ticks.last().map_or(0, |tick| tick.end)
    }

    fn observations(&self) -> Vec<Observation<'_>> {
        self.snapshots
            .iter()
            .map(|row| Observation {
                identity: row.identity,
                coverage: row.coverage,
                count: row.count,
                rows: &self.bytes[row.bytes.clone()],
            })
            .collect()
    }
}

struct Process {
    identity: ProcessIdentity,
    coverage: Coverage,
    count: u32,
    bytes: std::ops::Range<usize>,
}

const _: () = assert!(size_of::<Process>() <= 64);
const TICKS_PER_MINUTE: usize = 60;

impl Destination {
    fn save(
        &mut self,
        now: &ClockReading,
        batch: &Batch,
        end: usize,
        current: impl Fn() -> Result<u64, Error>,
    ) -> Result<(), SaveError> {
        let count = batch.ticks.partition_point(|tick| tick.end <= end);
        let mut ticks = &batch.ticks[..count];
        if count == 0 {
            return Err(SaveError::Gap(Gap::Missed));
        }
        let mut gap = None;
        let mut failure = None;
        let observations = batch.observations();
        // Each batch consumes at least one tick.
        for _ in 0..count {
            let Some(first) = ticks.first() else { break };
            let length = ticks
                .iter()
                .take(TICKS_PER_MINUTE)
                .take_while(|tick| same_minute(first, tick))
                .count();
            assert!(length > 0);
            let (minute, rest) = ticks.split_at(length);
            ticks = rest;
            let next = minute[length - 1].end;
            assert!(next > self.next);
            let samples = save_samples(batch, minute, &observations, &mut gap);
            if let Some(last) = samples.last()
                && last.sample.interval.last_ns > now.continuous_ns
            {
                return Err(SaveError::Storage(Error::Denied));
            }
            let at = ClockReading {
                continuous_ns: current().map_err(SaveError::Storage)?,
                ..*now
            };
            if !samples.is_empty()
                && let Err(error) = self.store.save_indexed_minute_checked(
                    &self.enrollment,
                    &at,
                    &samples,
                    &current,
                )
            {
                match error {
                    // Neither an expired nor an oversized batch should block a later one.
                    Error::Expired | Error::Full => {
                        failure.get_or_insert(error);
                    }
                    Error::Storage => {
                        // A failed directory sync can follow a successful rename.
                        // Report the uncertain write and never replay it.
                        self.next = next;
                        return Err(SaveError::Storage(error));
                    }
                    _ => return Err(SaveError::Storage(error)),
                }
            }
            self.next = next;
        }
        assert_eq!(self.next, end);
        if let Some(error) = failure {
            return Err(SaveError::Storage(error));
        }
        gap.map_or(Ok(()), |reason| Err(SaveError::Gap(reason)))
    }
}

fn same_minute(first: &Tick, next: &Tick) -> bool {
    // Floor wall times to minute numbers. Limit elapsed time separately
    // because a wall clock adjustment can stretch the same minute.
    const MINUTE: u64 = 60 * SECOND_NS;
    first.place.wall_ns / MINUTE == next.place.wall_ns / MINUTE
        && next.sampled_ns.saturating_sub(first.sampled_ns) < MINUTE
}

// A save reports one gap. Keep the first refusal unless a row was lost
// to expiry or overflow. Apply the same rule within a tick and across ticks.
fn save_gap(gap: &mut Option<Gap>, reason: Gap) {
    let first = gap.get_or_insert(reason);
    if reason == Gap::Full || (reason == Gap::Expired && *first != Gap::Full) {
        *first = reason;
    }
}

fn save_samples<'a>(
    batch: &'a Batch,
    ticks: &[Tick],
    observations: &'a [Observation<'a>],
    gap: &mut Option<Gap>,
) -> Vec<IndexedSample<'a>> {
    let mut samples = Vec::with_capacity(ticks.len());
    for tick in ticks {
        if let Some(reason) = tick.gap {
            save_gap(gap, reason);
        }
        let indexes = &batch.indexes[tick.verified.clone()];
        if let Some(interval) = tick.interval {
            assert!(!indexes.is_empty());
            samples.push(IndexedSample {
                sample: Sample {
                    place: tick.place,
                    sampled_ns: tick.sampled_ns,
                    interval,
                    processes: observations,
                },
                indexes,
            });
        } else {
            assert!(indexes.is_empty());
        }
    }
    samples
}
