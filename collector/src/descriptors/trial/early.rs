//! Observations have no recording position until the corresponding append succeeds.
//! The acquisition thread owns these slots in the order of the ordinary sample queue.

use super::{AppendPosition, Choices, History, Second, Snapshot, Source, Trial};
use crate::descriptors::{BYTES, Gap, Pending, TARGETS, erase, place_of, verify};
use recording_files::second::Tick;
use std::collections::VecDeque;
use std::io;

/// Scan controlled processes before storage, then confirm ordinary appends in order.
/// Only the newest confirmed tick is available for live inspection.
pub struct PendingScans<const N: usize> {
    trial: Trial<N>,
    boot: u128,
    run: [u8; 16],
    free: Vec<Slot>,
    waiting: VecDeque<Slot>,
}

struct Slot {
    tick: Option<Tick>,
    rows: Vec<Snapshot<()>>,
    files: Vec<u8>,
    network: Vec<u8>,
}

impl Slot {
    fn new(enabled: Choices) -> Self {
        Self {
            tick: None,
            rows: Vec::with_capacity(TARGETS),
            files: Vec::with_capacity(if enabled.files { BYTES } else { 0 }),
            network: Vec::with_capacity(if enabled.network { BYTES } else { 0 }),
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

impl Drop for Slot {
    fn drop(&mut self) {
        self.clear();
    }
}

impl<const N: usize> PendingScans<N> {
    /// Bind to the boot and run of the appender. A rollover can change the part.
    pub fn new(trial: Trial<N>, run: AppendPosition, count: usize) -> io::Result<Self> {
        let enabled = trial.history.control.acquiring();
        if !(1..=4).contains(&count) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            trial,
            boot: run.boot,
            run: run.run,
            free: (0..count).map(|_| Slot::new(enabled)).collect(),
            waiting: VecDeque::with_capacity(count),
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
        slot.tick = Some(second.tick);
        if history.began.is_some_and(|began| sampled >= began) {
            // A pending tick must own its lists. An earlier append can still fail.
            slot.exchange(history);
            for index in 0..history.selection.processes.len() {
                let identity = history.selection.processes[index];
                if history.targets.contains(&Ok(identity)) {
                    let lists = [
                        Pending::at(history.files.len(), 0..0),
                        Pending::at(history.network.len(), 0..0),
                    ];
                    if let Some(row) = history.scan(identity, sampled, lists, verify) {
                        slot.rows.push(row);
                    }
                }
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
        if !history.selection.identities(second)
            || slot
                .rows
                .iter()
                .any(|row| !history.selection.processes.contains(&row.identity))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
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
        Ok(())
    }
}
