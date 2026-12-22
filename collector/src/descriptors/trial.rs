//! A controlled trial owns the grants it enrolled with. A caller cannot attach
//! another store to pending observations or keep a separate control for a save.

use super::{Choices, Failure, Gap, History, Reading, SECOND_NS, Snapshot, Source};
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::Error;
use recording_files::lifecycle::sensitive::descriptors::minutes::{Observation, Sample};
use recording_files::lifecycle::sensitive::descriptors::{Enrollment, Store};
use recording_files::read::Place;
use recording_files::retention::ClockReading;
use recording_files::second::{ProcessIdentity, Second};
use std::io;
use std::process::Child;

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
        for destination in enrolled {
            let writer = Writer::start(destination, history.control(), began, move || {
                timebase.checked_nanoseconds(crate::clock::now())
            })?;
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

impl Destination {
    fn save(
        &mut self,
        now: &ClockReading,
        snapshots: &[Snapshot],
        bytes: &[u8],
        current: impl Fn() -> Result<u64, Error>,
    ) -> Result<(), SaveError> {
        let pending = &snapshots[self.next..];
        let mut ticks = pending.chunk_by(|a, b| a.place == b.place).peekable();
        if pending.is_empty() {
            return Err(SaveError::Gap(Gap::Missed));
        }
        let mut gap = None;
        let mut failure = None;
        // Each batch consumes at least one tick. Only row references live
        // here, even when the same list occurs at every tick.
        for _ in 0..pending.len() {
            let Some(&first) = ticks.peek() else { break };
            let mut lists: [_; 60] = std::array::from_fn(|_| Vec::new());
            let mut samples = Vec::with_capacity(lists.len());
            let mut next = self.next;
            for processes in &mut lists {
                let Some(tick) = ticks.next_if(|tick| same_minute(&first[0], &tick[0])) else {
                    break;
                };
                next = next.strict_add(tick.len());
                if let Some(sample) =
                    save_sample(tick, self.store.source(), bytes, processes, &mut gap)
                {
                    samples.push(sample);
                }
            }

            assert!(next > self.next);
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
        assert_eq!(self.next, snapshots.len());
        if let Some(error) = failure {
            return Err(SaveError::Storage(error));
        }
        gap.map_or(Ok(()), |reason| Err(SaveError::Gap(reason)))
    }
}

fn same_minute(first: &Snapshot, next: &Snapshot) -> bool {
    // Floor wall times to minute numbers. Limit elapsed time separately
    // because a wall clock adjustment can stretch the same minute.
    const MINUTE: u64 = 60 * SECOND_NS;
    first.place.wall_ns / MINUTE == next.place.wall_ns / MINUTE
        && next.sampled_ns.saturating_sub(first.sampled_ns) < MINUTE
}

fn save_sample<'a, 'rows>(
    tick: &[Snapshot],
    source: Source,
    bytes: &'rows [u8],
    processes: &'a mut Vec<Observation<'rows>>,
    gap: &mut Option<Gap>,
) -> Option<Sample<'a>> {
    let mut interval = None;
    for snapshot in tick {
        let (reading, rows) = match snapshot.reading(source, bytes) {
            Ok(pair) => pair,
            Err(reason) => {
                gap.get_or_insert(reason);
                continue;
            }
        };
        // One interval bounds all verified scans for this source. A failed
        // child contributes neither rows nor a claim about its scan time.
        interval.get_or_insert(reading.interval).last_ns = reading.interval.last_ns;
        processes.push(Observation {
            identity: snapshot.identity,
            coverage: reading.coverage,
            count: reading.count,
            rows,
        });
    }

    Some(Sample {
        place: tick[0].place,
        sampled_ns: tick[0].sampled_ns,
        interval: interval?,
        processes,
    })
}
