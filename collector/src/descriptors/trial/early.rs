//! Observations have no recording position until the corresponding append succeeds.
//! The acquisition thread owns these slots in the order of the ordinary sample queue.

use super::{AppendPosition, Choices, History, Scope, Second, Snapshot, Source, Trial};
use crate::clock::Timebase;
use crate::descriptors::{
    BYTES, Control, Failure, Gap, Lifetime, Pending, TARGETS, calls, calls::Calls, erase,
    native::Verifier, place_of,
};
use recording_files::lifecycle::sensitive::descriptors::Store;
use recording_files::lifecycle::sensitive::descriptors::minutes::PROCESSES_MAX;
use recording_files::second::{ProcessIdentity, Tick};
use std::collections::VecDeque;
use std::io;

/// Scan processes before storage, then confirm ordinary appends in order.
/// Only the newest confirmed tick is available for live inspection.
pub struct PendingScans<const N: usize> {
    trial: Trial<N>,
    only: Option<std::num::NonZeroU64>,
    boot: u128,
    run: [u8; 16],
    free: Vec<Slot>,
    waiting: VecDeque<Slot>,
    /// When the last scan of an appended sample ended.
    #[cfg(feature = "process-history")]
    scanned_ns: u64,
}

struct Slot {
    tick: Option<Tick>,
    rows: Vec<Snapshot<()>>,
    files: Vec<u8>,
    network: Vec<u8>,
}

impl Slot {
    fn new(enabled: Choices, capacity: usize) -> Self {
        Self {
            tick: None,
            rows: Vec::with_capacity(capacity),
            files: Vec::with_capacity(if enabled.files { BYTES } else { 0 }),
            network: Vec::with_capacity(if enabled.network { BYTES } else { 0 }),
        }
    }

    fn observe(
        &mut self,
        history: &mut History,
        sampled: u64,
        scope: &Scope,
        target: impl Fn(&ProcessIdentity) -> ProcessIdentity,
        count: impl Fn(&ProcessIdentity) -> Result<i32, Failure>,
    ) -> io::Result<()> {
        let timebase = history.timebase;
        let verifier = Verifier::new();
        let mut previous = 0;
        for index in 0..history.selection.processes.len() {
            let identity = history.selection.processes[index];
            if matches!(scope, Scope::Enrolled(_)) && !history.targets.contains(&Ok(identity)) {
                continue;
            }

            let confirmed = observe_confirmed(&history.snapshots, &mut previous, &identity);
            // macOS gives no later process or program image the same identity. One the last scan
            // confirmed and the check after this scan finds again held the PID in between. That
            // check reads the owner too, which can change while the identity stays.
            let mut confirmed_before = confirmed.is_some();
            let mut check_start = matches!(scope, Scope::Eligible) && confirmed.is_none();
            let earlier = confirmed.and_then(|row| row.calls);
            // The exchange before this scan left the confirmed lists in this slot. A
            // withdrawal erases them, and with it the permission to look there.
            let with_files = history.control.acquiring().files;
            let files = match confirmed {
                Some(row) if with_files => &self.files[row.files.bytes.clone()],
                _ => &[],
            };
            let lists = [
                Pending::at(history.files.len(), 0..0),
                Pending::at(history.network.len(), 0..0),
            ];
            let mut calls = None;
            let standing = || {
                if with_files {
                    let count = count(&identity);
                    let after = Calls::after(earlier.as_ref(), count, identity.unique_id, sampled);
                    calls = Some(after);
                    if after.files_stand() {
                        return files;
                    }
                }
                &[]
            };
            let row = history.scan(target(&identity), sampled, lists, standing, |process| {
                if std::mem::take(&mut confirmed_before) {
                    return Ok(());
                }

                verifier.verify(&process)?;
                if std::mem::take(&mut check_start) {
                    observe_start(timebase, &process)?;
                }
                Ok(())
            });
            if let Some(mut row) = row {
                if self.rows.len() == PROCESSES_MAX {
                    return Err(io::ErrorKind::OutOfMemory.into());
                }
                row.identity = identity;
                row.calls = calls;
                self.rows.push(row);
            }
        }
        verifier.finish()
    }

    /// Has the interval of each row begin at its sample, since files that stand do so as of the
    /// recorder's count of calls, read before the scan.
    #[cfg(feature = "process-history")]
    fn begin_at_sample(&mut self) {
        for row in &mut self.rows {
            assert!(row.interval.first_ns >= row.sampled_ns);
            row.interval.first_ns = row.sampled_ns;
        }
    }

    fn exchange(&mut self, history: &mut History) {
        std::mem::swap(&mut self.files, &mut history.files);
        std::mem::swap(&mut self.network, &mut history.network);
    }

    fn clear(&mut self) {
        erase(&mut self.files);
        erase(&mut self.network);
        self.files.clear();
        self.network.clear();
        self.rows.clear();
        self.tick = None;
    }

    fn withdraw(&mut self, source: Source, reason: Gap) {
        let bytes = match source {
            Source::Files => &mut self.files,
            Source::Network => &mut self.network,
        };
        erase(bytes);
        bytes.clear();
        for row in &mut self.rows {
            let span = match source {
                Source::Files => &mut row.files,
                Source::Network => &mut row.network,
            };
            span.bytes = 0..0;
            span.count = 0;
            span.gap = Some(reason);
        }
    }
}

fn observe_start(timebase: Timebase, process: &ProcessIdentity) -> Result<(), Failure> {
    if crate::descriptors::start_time(timebase, process.pid)? == process.start_awake_ns {
        Ok(())
    } else {
        Err(Failure::Changed)
    }
}

// Selection binds the trial to one boot and run. The latest confirmed
// observations and the new candidates are both in strictly increasing PID
// order, so the two lists need only one pass even when processes exit.
fn observe_confirmed<'a>(
    confirmed: &'a [Snapshot],
    previous: &mut usize,
    identity: &ProcessIdentity,
) -> Option<&'a Snapshot> {
    while let Some(row) = confirmed.get(*previous) {
        if row.identity.pid >= identity.pid {
            return (row.identity == *identity && row.result.is_ok()).then_some(row);
        }
        *previous += 1;
    }
    None
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.clear();
    }
}

impl<const N: usize> PendingScans<N> {
    /// Bind to the boot and run of the appender. A rollover can change the part.
    pub fn new(trial: Trial<N>, run: AppendPosition, count: usize) -> io::Result<Self> {
        Self::start(trial, run, count)
    }

    /// Explicitly opt into the recording user's processes for these source grants.
    /// An empty child list on the controlled path never selects this mode.
    pub fn eligible(stores: [Store; N], run: AppendPosition, count: usize) -> io::Result<Self> {
        if !crate::descriptors::native::ordinary_user() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let lifetime = Lifetime::eligible(&stores);
        let trial = Trial::start(stores, Scope::Eligible, |choices| {
            History::allocate(
                Control::with_lifetime(choices, lifetime),
                &mut [],
                1,
                PROCESSES_MAX,
            )
        })?;
        Self::start(trial, run, count)
    }

    /// Narrow automatic selection to a single kernel lifetime on this boot.
    #[must_use]
    pub fn only(mut self, unique_id: std::num::NonZeroU64) -> Self {
        self.only = Some(unique_id);
        self
    }

    /// Has each save rest between its steps, and once more where it followed the other source's.
    /// Only for saves further apart than the six seconds that takes both.
    #[must_use]
    pub fn spread_saves(self) -> Self {
        for writer in &self.trial.stores {
            writer.spread_saves();
        }
        self
    }

    fn start(trial: Trial<N>, run: AppendPosition, count: usize) -> io::Result<Self> {
        let enabled = trial.history.control.acquiring();
        let capacity = match trial.scope {
            Scope::Enrolled(_) => TARGETS,
            Scope::Eligible => PROCESSES_MAX,
        };
        if !(1..=4).contains(&count) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            trial,
            only: None,
            boot: run.boot,
            run: run.run,
            free: (0..count).map(|_| Slot::new(enabled, capacity)).collect(),
            waiting: VecDeque::with_capacity(count),
            #[cfg(feature = "process-history")]
            scanned_ns: 0,
        })
    }

    #[must_use]
    pub fn confirmed(&self) -> &Trial<N> {
        &self.trial
    }

    /// Discard any samples that never reached the appender before flushing.
    #[must_use]
    pub fn finish(self) -> Trial<N> {
        self.trial
    }

    pub fn revoke(&mut self, source: Source) -> Result<(), super::Error> {
        for slot in &mut self.waiting {
            slot.withdraw(source, Gap::Off);
        }
        self.trial.revoke(source)
    }

    /// End the next save here and start it later. Later ticks belong to the save after it.
    pub fn cut_save(&mut self, source: Source) -> Result<(), super::SaveError> {
        self.maintain();
        self.trial.writer(source)?.cut_save()
    }

    pub fn start_save(
        &mut self,
        now: &super::ClockReading,
        source: Source,
    ) -> Result<(), super::SaveError> {
        self.maintain();
        self.trial.start_save(now, source)
    }

    /// Poll a previous save without waiting for the storage thread.
    pub fn poll_save(&mut self, source: Source) -> Result<bool, super::SaveError> {
        self.maintain();
        self.trial.writer(source)?.poll_save()
    }

    #[cfg(test)]
    pub(crate) fn pause_writer(&mut self, source: Source) -> std::sync::mpsc::SyncSender<()> {
        self.trial.pause_writer(source)
    }

    #[cfg(test)]
    pub(crate) fn expire(&mut self) {
        self.trial.expire();
        self.maintain();
    }

    /// Run between observations while idle and on wake.
    pub fn maintain(&mut self) {
        self.trial.maintain();
        let history = &self.trial.history;
        for writer in &self.trial.stores {
            let enabled = history.control.acquiring().enabled(writer.source);
            let floor = writer.floor();
            for slot in &mut self.waiting {
                // A tick with a partially expired interval is withheld as a unit.
                if !enabled {
                    slot.withdraw(writer.source, Gap::Off);
                } else if history.began.is_none()
                    || slot
                        .rows
                        .first()
                        .is_some_and(|row| row.interval.first_ns < floor)
                {
                    slot.withdraw(writer.source, Gap::Expired);
                }
            }
        }
    }

    /// Reserve a slot and scan while the measured process identities are fresh.
    pub fn observe(&mut self, second: &Second) -> io::Result<()> {
        self.maintain();
        let mut slot = self.free.pop().ok_or(io::ErrorKind::WouldBlock)?;
        let history = &mut self.trial.history;
        let sampled = second.tick.continuous_ns;
        if !history.selection.sample(self.boot, self.run, second) {
            self.free.push(slot);
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if let Some(only) = self.only {
            history
                .selection
                .processes
                .retain(|row| row.unique_id == only.get());
        }
        slot.tick = Some(second.tick);
        if history.began.is_some_and(|began| sampled >= began) {
            // A pending tick must own its lists. An earlier append can still fail.
            slot.exchange(history);
            let result = slot.observe(
                history,
                sampled,
                &self.trial.scope,
                |row| *row,
                |row| calls::read(row.pid),
            );
            if let Err(error) = result {
                slot.exchange(history);
                slot.clear();
                self.free.push(slot);
                return Err(error);
            }
            slot.exchange(history);
        }
        self.waiting.push_back(slot);
        self.maintain();
        Ok(())
    }

    /// Consume the oldest observation even if the append failed or mismatched.
    /// Pass the position returned by the appender after processing this second.
    pub fn confirm(&mut self, position: AppendPosition, second: &Second) -> io::Result<()> {
        self.maintain();
        let mut slot = self
            .waiting
            .pop_front()
            .ok_or(io::ErrorKind::InvalidInput)?;
        let result = self.publish(&mut slot, position, second);
        slot.clear();
        self.free.push(slot);
        result
    }

    fn publish(
        &mut self,
        slot: &mut Slot,
        position: AppendPosition,
        second: &Second,
    ) -> io::Result<()> {
        let history = &mut self.trial.history;
        if position.boot != self.boot
            || position.run != self.run
            || position.tick != second.tick.tick
            || slot.tick != Some(second.tick)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let Some(place) = place_of(position, second) else {
            return Ok(());
        };
        // An expired trial can clear the queue while its consumer is stalled.
        // Never enqueue a late acknowledgment into those cleared slots.
        if history.now().is_none() {
            return Ok(());
        }
        if !history.selection.identities(second) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Both passes run in PID order. Every captured lifetime must still appear
        // in the appended sample, including when a later row reuses its PID.
        let mut appended = history.selection.processes.iter();
        if !slot
            .rows
            .iter()
            .all(|row| appended.any(|identity| *identity == row.identity))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.offer(slot, place);
        Ok(())
    }

    /// The scanner helper receives lifetimes only after a successful ordinary append.
    /// The encoder has already removed exits and conflicts. The native identity and
    /// ownership checks still end every observation.
    #[cfg(feature = "process-history")]
    pub fn scan_appended(
        &mut self,
        tick: &Tick,
        part: u32,
        samples: &crate::descriptors::stream::Samples,
    ) -> io::Result<()> {
        self.maintain();
        if !self.waiting.is_empty() || !matches!(self.trial.scope, Scope::Eligible) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let history = &mut self.trial.history;
        // A withdrawal can restart the scanner with a sample still in transit.
        // Check the grants at the tick. Keep the per-process deadline in
        // History::scan so a late tick replaces the last scan with an empty one.
        let mut writers = self.trial.stores.iter();
        let granted = writers.all(|writer| writer.granted_ns <= tick.continuous_ns);
        let (Some(began), true) = (history.began, granted) else {
            return Ok(());
        };

        // A tick after a late one can be sampled before the scan of the late one ends. Its counts
        // then miss the calls made since, and the archive takes no two scans that overlap.
        let sampled_ns = tick.continuous_ns;
        let counted_since = sampled_ns > self.scanned_ns.max(began);
        let mut slot = self.free.pop().ok_or(io::ErrorKind::WouldBlock)?;
        let selected =
            |row: &&ProcessIdentity| self.only.is_none_or(|id| id.get() == row.unique_id);
        let appended = samples.rows().iter().filter(selected);
        history.selection.processes.clear();
        history.selection.processes.extend(appended);
        slot.exchange(history);
        #[cfg(feature = "incident-probe")]
        let target = |identity: &ProcessIdentity| samples.target(identity);
        #[cfg(not(feature = "incident-probe"))]
        let target = |identity: &ProcessIdentity| *identity;
        let count = |identity: &ProcessIdentity| {
            if counted_since {
                samples.calls(identity.pid)
            } else {
                Err(Failure::Unreadable)
            }
        };
        let result = slot.observe(history, sampled_ns, &self.trial.scope, target, count);
        if counted_since {
            slot.begin_at_sample();
        }
        for row in &slot.rows {
            self.scanned_ns = self.scanned_ns.max(row.interval.last_ns);
        }
        slot.exchange(history);
        if result.is_ok() && history.now().is_some() {
            self.offer(
                &mut slot,
                recording_files::read::Place {
                    boot: self.boot,
                    run: self.run,
                    part,
                    tick: tick.tick,
                    wall_ns: tick.wall_ns,
                },
            );
        }
        slot.clear();
        self.free.push(slot);
        result
    }

    fn offer(&mut self, slot: &mut Slot, place: recording_files::read::Place) {
        let history = &mut self.trial.history;
        // Only the latest confirmed tick is visible here. The archive worker
        // owns previous offers and shares identical lists across ticks.
        history.snapshots.clear();
        slot.exchange(history);
        history
            .snapshots
            .extend(slot.rows.drain(..).map(|row| row.locate(place)));
        if !history.snapshots.is_empty() {
            for writer in &mut self.trial.stores {
                let bytes = match writer.source {
                    Source::Files => &mut history.files,
                    Source::Network => &mut history.network,
                };
                writer.offer(&mut history.snapshots, bytes, 0);
            }
        }
    }
}
