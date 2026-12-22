//! Keep the latest verified list per enrolled identity and source. An unsuccessful
//! attempt can explain a gap, but cannot supply bytes for the next comparison.

use super::{Gap, History, Place, ProcessIdentity, Source};
use crate::descriptors::{BYTES, TARGETS, erase};
use std::collections::HashMap;

#[derive(Default)]
struct Seen {
    files: bool,
    network: bool,
}

pub(super) struct Latest {
    seen: HashMap<i32, Seen>,
    spare: Vec<u8>,
    // Distinguish expiry from a missed scan for the previous handoff on
    // short grants. No descriptor bytes are retained for these keys.
    retired: Vec<(Place, ProcessIdentity, Source, u64)>,
}

impl Latest {
    pub(super) fn new() -> Self {
        Self {
            seen: HashMap::with_capacity(TARGETS),
            spare: Vec::with_capacity(BYTES),
            retired: Vec::with_capacity(2 * TARGETS),
        }
    }

    pub(super) fn expired(
        &self,
        place: &Place,
        identity: &ProcessIdentity,
        source: Source,
        floor: u64,
    ) -> bool {
        self.retired.iter().any(|(at, owner, choice, time)| {
            at == place && owner == identity && *choice == source && *time < floor
        })
    }

    pub(super) fn keep(&mut self, history: &mut History, first: usize) {
        self.seen.clear();
        self.retired.clear();
        // Keep the incoming attempts even on failure. Walk backwards to
        // find the newest usable comparison for each source independently.
        let mut remaining = history.snapshots.len();
        history.snapshots.reverse();
        history.snapshots.retain_mut(|row| {
            remaining -= 1;
            let seen = self.seen.entry(row.identity.pid).or_default();
            let mut keep = remaining >= first;
            for (source, retained) in [
                (Source::Files, &mut seen.files),
                (Source::Network, &mut seen.network),
            ] {
                if row.result.is_err() || row.span(source).gap.is_some() {
                    continue;
                }
                if *retained {
                    if history.separate.enabled(source) {
                        self.retired
                            .push((row.place, row.identity, source, row.interval.first_ns));
                    }
                    let span = row.span_mut(source);
                    span.bytes = 0..0;
                    span.gap = Some(Gap::Missed);
                } else {
                    keep = true;
                    *retained = true;
                }
            }
            keep
        });
        history.snapshots.reverse();
        for source in [Source::Files, Source::Network] {
            let bytes = match source {
                Source::Files => &mut history.files,
                Source::Network => &mut history.network,
            };
            if bytes.is_empty() {
                continue;
            }
            for row in &mut history.snapshots {
                let span = row.span_mut(source);
                let start = self.spare.len();
                if span.gap.is_none() {
                    self.spare.extend_from_slice(&bytes[span.bytes.clone()]);
                }
                span.bytes = start..self.spare.len();
            }
            erase(bytes);
            bytes.clear();
            std::mem::swap(bytes, &mut self.spare);
        }
    }
}
