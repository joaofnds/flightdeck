//! A controlled trial owns the grants it enrolled with. A caller cannot attach
//! another store to pending observations or keep a separate control for a save.

use super::{
    Choices, Coverage, Failure, Gap, History, Interval, Reading, SECOND_NS, Snapshot, Source,
};
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::Error;
use recording_files::lifecycle::sensitive::descriptors::minutes::{Observation, Sample};
use recording_files::lifecycle::sensitive::descriptors::{Enrollment, Store};
use recording_files::read::Place;
use recording_files::retention::ClockReading;
use recording_files::second::{ProcessIdentity, Second};
use std::io;
use std::process::Child;
use std::sync::Arc;

mod latest;
mod queue;
use queue::Writer;

pub struct Trial<const SOURCES: usize> {
    history: History,
    latest: latest::Latest,
    stores: [Writer; SOURCES],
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

        // Two last verified lists, the most recent attempt and one incoming tick.
        let mut history = History::with_capacity(choices, children, 4)?;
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
            latest: latest::Latest::new(),
        })
    }

    pub fn enrollment(&self) -> &[Result<ProcessIdentity, Failure>] {
        self.history.enrollment()
    }

    /// Run between appends while idle, including immediately on wake.
    pub fn maintain(&mut self) {
        self.history.maintain();
        for writer in &mut self.stores {
            writer.maintain(&mut self.history);
        }
    }

    /// The bounded acquisition step does no file I/O.
    pub fn record(&mut self, position: AppendPosition, second: &Second) {
        self.maintain();
        let history = &mut self.history;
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
        self.latest.keep(history, first);
    }

    /// Inspect the current scan. For earlier observations use the archive,
    /// since the scanner releases superseded lists after each handoff.
    pub fn report(
        &self,
        place: Place,
        identity: ProcessIdentity,
        source: Source,
    ) -> Result<Reading, Gap> {
        let report = self.history.report(place, identity, source);
        let writer = self
            .stores
            .iter()
            .find(|writer| writer.source == source)
            .ok_or(Gap::Off)?;
        if report == Err(Gap::Missed)
            && self
                .latest
                .expired(&place, &identity, source, writer.floor())
        {
            return Err(Gap::Expired);
        }
        let reading = report?;
        if reading.interval.first_ns < writer.floor() {
            return Err(Gap::Expired);
        }
        Ok(reading)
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
    bytes: Vec<u8>,
}

struct Tick {
    place: Place,
    sampled_ns: u64,
    interval: Option<Interval>,
    end: usize,
}

struct Process {
    identity: ProcessIdentity,
    coverage: Result<Coverage, Gap>,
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
            let mut observations = Vec::with_capacity(next - self.next);
            let samples = save_samples(batch, minute, self.next, &mut observations, &mut gap);
            if let Some(last) = samples.last()
                && last.interval.last_ns > now.continuous_ns
            {
                return Err(SaveError::Storage(Error::Denied));
            }
            let at = ClockReading {
                continuous_ns: current().map_err(SaveError::Storage)?,
                ..*now
            };
            if !samples.is_empty()
                && let Err(error) =
                    self.store
                        .save_minute_checked(&self.enrollment, &at, &samples, &current)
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

fn save_samples<'a, 'rows>(
    batch: &'rows Batch,
    ticks: &[Tick],
    mut start: usize,
    observations: &'a mut Vec<Observation<'rows>>,
    gap: &mut Option<Gap>,
) -> Vec<Sample<'a>> {
    // A gap consumes a snapshot but no observation. Record the compacted
    // boundaries before borrowing slices from the finished minute.
    let mut ends = [0; TICKS_PER_MINUTE];
    for (index, tick) in ticks.iter().enumerate() {
        for row in &batch.snapshots[start..tick.end] {
            match row.coverage {
                Ok(coverage) => observations.push(Observation {
                    identity: row.identity,
                    coverage,
                    count: row.count,
                    rows: &batch.bytes[row.bytes.clone()],
                }),
                Err(reason) => {
                    gap.get_or_insert(reason);
                }
            }
        }
        ends[index] = observations.len();
        start = tick.end;
    }

    let mut samples = Vec::with_capacity(ticks.len());
    let mut first = 0;
    for (tick, end) in ticks.iter().zip(ends) {
        if let Some(interval) = tick.interval {
            samples.push(Sample {
                place: tick.place,
                sampled_ns: tick.sampled_ns,
                interval,
                processes: &observations[first..end],
            });
        } else {
            assert_eq!(first, end);
        }
        first = end;
    }
    samples
}
