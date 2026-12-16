//! Reconcile directly measured connection bytes with a single process sample.
//! A descriptor snapshot, file name or interface counter supplies no such link.
use std::net::SocketAddr;

use super::{Observation, Record};
use crate::Refusal;
use crate::read::Place;
use crate::second::{Attribution, NetworkBytes, ProcessIdentity};

#[cfg(test)]
mod tests;

/// One connection's contribution in the same units as the process counters.
/// Keep in authorized memory only. Do not log, serialize or derive Debug.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Flow {
    pub place: Place,
    pub identity: ProcessIdentity,
    /// Unique within the tick, even across a close and reuse of a descriptor.
    pub token: u64,
    /// Continuous nanoseconds at the two boundaries of the measured interval.
    pub start_ns: u64,
    pub end_ns: u64,
    pub transport: Transport,
    pub peer: SocketAddr,
    pub interface: Interface,
    pub received: u64,
    pub sent: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Tcp,
    Udp,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Interface {
    Loopback,
    Other,
    Unknown,
}

pub struct Report {
    pub flows: Vec<Flow>,
    /// What remains of the measured counts. A partial zero still leaves unmeasured
    /// sockets. With no process total there is no remainder to calculate.
    pub residual: Option<NetworkBytes>,
}

pub const FLOWS_MAX: usize = 16_384;

/// Pass only authorized measurements that contribute to the observed counters.
/// A partial reading covers a subset of sockets. Never charge a flow outside
/// that subset against the bytes from the sockets that were read.
pub fn reconcile(observation: &Observation, flows: &[Flow]) -> Result<Report, Refusal> {
    if flows.len() > FLOWS_MAX {
        return Err(Refusal);
    }

    let mut tokens = Vec::new();
    let mut matched = Vec::new();
    let mut assigned = NetworkBytes::default();
    for flow in flows {
        if flow.place != observation.place {
            continue;
        }

        tokens.push(flow.token);
        if flow.identity != observation.identity {
            continue;
        }

        flow.check(observation)?;
        let (received, sent) = match flow.interface {
            Interface::Loopback => (&mut assigned.loopback_rx, &mut assigned.loopback_tx),
            Interface::Other => (&mut assigned.other_rx, &mut assigned.other_tx),
            Interface::Unknown => (&mut assigned.unknown_rx, &mut assigned.unknown_tx),
        };
        *received = received.checked_add(flow.received).ok_or(Refusal)?;
        *sent = sent.checked_add(flow.sent).ok_or(Refusal)?;
        matched.push(*flow);
    }

    // Check all owners from this tick. Selecting one PID must not hide a
    // contradictory observation of the same connection under another PID.
    tokens.sort_unstable();
    if tokens.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Refusal);
    }

    let residual = observation
        .network
        .as_ref()
        .map(|total| reconcile_residual(total, &assigned))
        .transpose()?;

    Ok(Report {
        flows: matched,
        residual,
    })
}

fn reconcile_residual(
    total: &NetworkBytes,
    assigned: &NetworkBytes,
) -> Result<NetworkBytes, Refusal> {
    let remaining = |bytes: u64, used| bytes.checked_sub(used).ok_or(Refusal);
    Ok(NetworkBytes {
        loopback_rx: remaining(total.loopback_rx, assigned.loopback_rx)?,
        loopback_tx: remaining(total.loopback_tx, assigned.loopback_tx)?,
        other_rx: remaining(total.other_rx, assigned.other_rx)?,
        other_tx: remaining(total.other_tx, assigned.other_tx)?,
        unknown_rx: remaining(total.unknown_rx, assigned.unknown_rx)?,
        unknown_tx: remaining(total.unknown_tx, assigned.unknown_tx)?,
        partial: total.partial,
    })
}

impl Flow {
    fn check(&self, observation: &Observation) -> Result<(), Refusal> {
        let elapsed = observation.elapsed_ns.ok_or(Refusal)?;
        let start = observation
            .continuous_ns
            .checked_sub(elapsed)
            .ok_or(Refusal)?;
        // Sleep advances only the continuous clock. The owner's awake age must
        // cover the entire span back to the earliest attributed byte.
        let age = observation
            .awake_ns
            .checked_sub(self.identity.start_awake_ns)
            .ok_or(Refusal)?;
        let span = observation
            .continuous_ns
            .checked_sub(self.start_ns)
            .ok_or(Refusal)?;
        if !matches!(
            observation.record,
            Record::Sample {
                attribution: Attribution::App,
                ..
            }
        ) || self.place.boot == 0
            || !self.identity.can_attribute_network()
            || self.identity.pid_version == 0
            || self.identity.start_awake_ns == 0
            || age < span
            || self.token == 0
            || self.peer.ip().is_unspecified()
            || self.peer.port() == 0
            || self.start_ns < start
            || self.start_ns >= self.end_ns
            || self.end_ns > observation.continuous_ns
        {
            return Err(Refusal);
        }

        Ok(())
    }
}
