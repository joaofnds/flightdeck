//! Numeric per-process traffic from reported sockets. A source reference lives only on
//! one kernel control socket. Compare its counters before adding bytes across sources.
use recording_files::bounds::SECOND_PROCESSES_MAX;
use recording_files::second::{NetworkBytes, NetworkRow, Second};

use crate::diagnostics;

mod control;

#[cfg(test)]
mod tests;

const SOURCES_MAX: usize = 16_384;
/// How long a source that keeps failing is left alone.
const RETRY_TICKS: u64 = 60;

pub struct Network {
    control: Option<control::Control>,
    #[cfg(any(test, feature = "incident-probe"))]
    completed: Option<u64>,
    retry: Retry,
    interval: Interval,
    previous: Vec<Reading>,
    current: Vec<Reading>,
    rows: Vec<(Owner, u32)>,
    packet: Vec<u8>,
}

/// When to subscribe again after a loss. One is often a second's burst of closed sockets, so the
/// next tick tries again. A loss soon after another costs a wait, so a source that keeps failing is
/// tried twice a minute.
#[derive(Default)]
struct Retry {
    lost: Option<u64>,
    due: u64,
}

impl Retry {
    fn lose(&mut self, tick: u64) {
        let soon = self
            .lost
            .is_some_and(|lost| tick.saturating_sub(lost) < RETRY_TICKS);
        self.due = tick.saturating_add(if soon { RETRY_TICKS } else { 1 });
        self.lost = Some(tick);
    }
}

/// Query completion times on the same continuous clock as the kernel descriptors.
#[derive(Clone, Copy, Default)]
struct Interval {
    after: u64,
    through: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Owner {
    pid: i32,
    unique_id: u64,
}

struct Reading {
    owner: Owner,
    reference: u64,
    started: u64,
    reported: u64,
    provider: u32,
    interface: Interface,
    received: u64,
    sent: u64,
    closing: bool,
    unusable: bool,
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
            #[cfg(any(test, feature = "incident-probe"))]
            completed: None,
            retry: Retry::default(),
            interval: Interval::default(),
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
        if tick < self.retry.due {
            return;
        }
        if let Err(error) = self.read_sources() {
            self.interval = Interval::default();
            self.previous.clear();
            self.current.clear();
            self.control = None;
            self.retry.lose(tick);
            diagnostics::error(format_args!(
                "collector: process network unavailable: {:?}, errno {:?}",
                error.kind(),
                error.raw_os_error()
            ));
        } else {
            self.query_finished(crate::clock::now());
            #[cfg(any(test, feature = "incident-probe"))]
            {
                self.completed = Some(tick);
            }
        }
    }

    /// An empty reply counts. A missing source, failure or retry delay does not.
    #[cfg(any(test, feature = "incident-probe"))]
    #[must_use]
    pub fn completed_at(network: Option<&Self>, tick: u64) -> bool {
        network.is_some_and(|source| source.completed == Some(tick))
    }

    fn query_finished(&mut self, now: u64) {
        self.interval.after = self.interval.through;
        self.interval.through = now;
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
        self.prepare_sources();
        if second.tick.elapsed_ns.is_some_and(|elapsed| elapsed > 0) && !self.current.is_empty() {
            self.record_rows(second);
        }
        self.current
            .retain(|reading| !reading.closing && !reading.unusable);
        std::mem::swap(&mut self.previous, &mut self.current);
        self.current.clear();
    }

    /// Check references before separating owners. A change notification can be
    /// missing even when two reports disagree about who owned the socket.
    fn prepare_sources(&mut self) {
        self.current
            .sort_unstable_by_key(|reading| (reading.reference, !reading.closing));
        for group in self
            .current
            .chunk_by_mut(|left, right| left.reference == right.reference)
        {
            if !self.interval.comparable(group) {
                for reading in group {
                    reading.unusable = true;
                }
            }
        }
        // Keep the close first. Rejected reports stay with every affected owner
        // until we have marked any otherwise measurable totals partial.
        self.current
            .dedup_by(|later, first| !first.unusable && later.reference == first.reference);
        self.current
            .sort_unstable_by_key(|reading| (reading.owner, reading.reference));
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
            if let Some(bytes) = difference(previous, owned(&self.current, owner), self.interval) {
                assert!(second.network.len() < second.network.capacity());
                second.network.push(NetworkRow { row, bytes });
            }
        }
        second.network.sort_unstable_by_key(|row| row.row);
    }
}

impl Interval {
    fn comparable(self, group: &mut [Reading]) -> bool {
        if group.iter().any(|reading| {
            reading.unusable
                || reading.started == 0
                || reading.started > reading.reported
                || reading.reported <= self.after
                || reading.reported > self.through
        }) {
            return false;
        }
        // A socket can close after its update but before the final query page.
        // Only a later, consistent close can stand for both reports.
        match group {
            [_] => true,
            [last, live]
                if last.closing
                    && !live.closing
                    && last.owner == live.owner
                    && last.reported > live.reported =>
            {
                let Some((_, _, interface)) = difference_pair(live, last) else {
                    return false;
                };
                last.interface = interface;
                true
            }
            _ => false,
        }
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

/// A new socket contributes its first counts only if it began inside this interval.
/// A missing old socket still makes the result partial, even if a new one replaced it.
fn difference(
    previous: &[Reading],
    current: &[Reading],
    interval: Interval,
) -> Option<NetworkBytes> {
    let mut bytes = NetworkBytes::default();
    let mut measured = 0;
    let mut paired = 0;
    for sources in current.chunk_by(|left, right| left.reference == right.reference) {
        let [reading] = sources else { continue };
        if reading.unusable {
            continue;
        }
        let first = previous.partition_point(|old| old.reference < reading.reference);
        let prior = previous
            .get(first)
            .filter(|old| old.reference == reading.reference);
        let (received, sent, interface) = if let Some(old) = prior {
            if previous
                .get(first + 1)
                .is_some_and(|next| next.reference == reading.reference)
            {
                continue;
            }
            let Some(delta) = difference_pair(old, reading) else {
                continue;
            };
            paired += 1;
            delta
        } else if control::started_in(reading, interval)
            && (reading.received != 0 || reading.sent != 0)
        {
            // A QUIC transfer can leave only an empty UDP close. Require
            // comparable readings before reporting an idle interval.
            (reading.received, reading.sent, reading.interface)
        } else {
            continue;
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
    bytes.partial = measured != current.len() || paired != previous.len();
    (measured > 0).then_some(bytes)
}

fn difference_pair(old: &Reading, reading: &Reading) -> Option<(u64, u64, Interface)> {
    if old.provider != reading.provider || old.started != reading.started {
        return None;
    }
    let interface = if old.interface == reading.interface {
        reading.interface
    } else {
        Interface::Unknown
    };

    Some((
        reading.received.checked_sub(old.received)?,
        reading.sent.checked_sub(old.sent)?,
        interface,
    ))
}
