//! Numeric per-process traffic for private recordings. A source reference lives only on
//! one kernel control socket. Compare its counters before adding bytes across sources.
use recording_files::bounds::SECOND_PROCESSES_MAX;
use recording_files::second::{NetworkBytes, NetworkRow, Second};

use crate::diagnostics;

mod control;

#[cfg(test)]
mod tests;

const SOURCES_MAX: usize = 16_384;
const RETRY_TICKS: u64 = 60;

pub struct Network {
    control: Option<control::Control>,
    retry: u64,
    previous: Vec<Reading>,
    current: Vec<Reading>,
    rows: Vec<(Owner, u32)>,
    packet: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Owner {
    pid: i32,
    unique_id: u64,
}

struct Reading {
    owner: Owner,
    reference: u64,
    provider: u32,
    interface: Interface,
    received: u64,
    sent: u64,
    closing: bool,
    changed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Interface {
    Loopback,
    Other,
    Unknown,
}

impl Network {
    #[must_use]
    pub fn new() -> Self {
        Self {
            control: None,
            retry: 0,
            previous: Vec::with_capacity(SOURCES_MAX),
            current: Vec::with_capacity(SOURCES_MAX),
            rows: Vec::with_capacity(SECOND_PROCESSES_MAX),
            packet: vec![0; control::PACKET_BYTES],
        }
    }

    /// On loss, discard both the partial answer and the old reference namespace. A fresh
    /// subscription must establish a new baseline even if the kernel reuses a reference.
    pub fn read(&mut self, tick: u64) {
        assert!(self.current.is_empty());
        if tick < self.retry {
            return;
        }
        let result = self.read_sources();
        if let Err(error) = result {
            self.previous.clear();
            self.current.clear();
            self.control = None;
            self.retry = tick.saturating_add(RETRY_TICKS);
            diagnostics::error(format_args!(
                "collector: process network unavailable: {:?}, errno {:?}",
                error.kind(),
                error.raw_os_error()
            ));
        }
    }

    fn read_sources(&mut self) -> std::io::Result<()> {
        if self.control.is_none() {
            self.control = Some(control::Control::open(&mut self.packet)?);
        }
        let Some(control) = &self.control else {
            unreachable!()
        };
        control.read(&mut self.packet, &mut self.current)
    }

    /// Match this tick's completed query once, after filling the process rows.
    pub fn record(&mut self, second: &mut Second) {
        assert!(second.network.is_empty());
        // A shared socket can move to another process and back between polls. Quarantine
        // that reference across all owners, including the final poll after the event.
        if self.current.iter().any(|reading| reading.changed) {
            self.current
                .sort_unstable_by_key(|reading| reading.reference);
            for group in self
                .current
                .chunk_by_mut(|left, right| left.reference == right.reference)
            {
                if group.iter().any(|reading| reading.changed) {
                    for reading in group {
                        reading.changed = true;
                    }
                }
            }
        }
        self.current
            .sort_unstable_by_key(|reading| (reading.owner, reading.reference));
        if second.tick.elapsed_ns.is_some_and(|elapsed| elapsed > 0) && !self.previous.is_empty() {
            self.record_rows(second);
        }
        self.current
            .retain(|reading| !reading.closing && !reading.changed);
        std::mem::swap(&mut self.previous, &mut self.current);
        self.current.clear();
    }

    fn record_rows(&mut self, second: &mut Second) {
        self.rows.clear();
        for (index, process) in second.processes.iter().enumerate() {
            let owner = Owner {
                pid: process.identity.pid,
                unique_id: process.identity.unique_id,
            };
            if owner.pid > 0 && owner.unique_id != 0 && !owned(&self.current, owner).is_empty() {
                let Ok(row) = u32::try_from(index) else {
                    unreachable!()
                };
                assert!(self.rows.len() < self.rows.capacity());
                self.rows.push((owner, row));
            }
        }
        // An exec between the sweep and exit can leave two images of one lifetime.
        // Socket counters have no image version with which to choose one of them.
        self.rows.sort_unstable();
        for rows in self.rows.chunk_by(|left, right| left.0 == right.0) {
            let &[(owner, row)] = rows else { continue };
            let previous = owned(&self.previous, owner);
            if let Some(bytes) = difference(previous, owned(&self.current, owner)) {
                assert!(second.network.len() < second.network.capacity());
                second.network.push(NetworkRow { row, bytes });
            }
        }
        second.network.sort_unstable_by_key(|row| row.row);
    }
}

impl Default for Network {
    fn default() -> Self {
        Self::new()
    }
}

fn owned(readings: &[Reading], owner: Owner) -> &[Reading] {
    let first = readings.partition_point(|reading| reading.owner < owner);
    let rest = &readings[first..];
    &rest[..rest.partition_point(|reading| reading.owner == owner)]
}

/// A new source may predate its first report. A missing one may have closed without
/// delivering final counts. Neither establishes a zero. Keep any independent deltas.
fn difference(previous: &[Reading], current: &[Reading]) -> Option<NetworkBytes> {
    let mut bytes = NetworkBytes::default();
    let mut measured = 0;
    for sources in current.chunk_by(|left, right| left.reference == right.reference) {
        let [reading] = sources else { continue };
        let first = previous.partition_point(|old| old.reference < reading.reference);
        let Some(old) = previous.get(first) else {
            continue;
        };
        if reading.changed
            || old.reference != reading.reference
            || old.provider != reading.provider
            || previous
                .get(first + 1)
                .is_some_and(|next| next.reference == reading.reference)
        {
            continue;
        }
        let Some(received) = reading.received.checked_sub(old.received) else {
            continue;
        };
        let Some(sent) = reading.sent.checked_sub(old.sent) else {
            continue;
        };
        let interface = if old.interface == reading.interface {
            reading.interface
        } else {
            Interface::Unknown
        };
        let (incoming, outgoing) = match interface {
            Interface::Loopback => (&mut bytes.loopback_rx, &mut bytes.loopback_tx),
            Interface::Other => (&mut bytes.other_rx, &mut bytes.other_tx),
            Interface::Unknown => (&mut bytes.unknown_rx, &mut bytes.unknown_tx),
        };
        *incoming = incoming.checked_add(received)?;
        *outgoing = outgoing.checked_add(sent)?;
        measured += 1;
    }
    bytes.partial = measured != current.len() || measured != previous.len();
    (measured > 0).then_some(bytes)
}
