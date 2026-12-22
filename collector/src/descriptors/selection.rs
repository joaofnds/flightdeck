//! A final usage row can share its PID with a live replacement in the same tick.
use super::{AppendPosition, EventKind, Place, ProcessIdentity, Second, place_of};
use crate::processes::PID_MAX;
use recording_files::bounds::{SECOND_EVENTS_MAX, SECOND_PROCESSES_MAX};

pub(super) struct Selection {
    boot: u128,
    last: Option<Place>,
    exits: Vec<(i32, u64)>,
    pub(super) processes: Vec<ProcessIdentity>,
}

impl Selection {
    pub(super) fn new(boot: u128) -> Self {
        Self {
            boot,
            last: None,
            exits: Vec::with_capacity(2 * SECOND_EVENTS_MAX),
            processes: Vec::with_capacity(SECOND_PROCESSES_MAX),
        }
    }

    pub(super) fn select(&mut self, position: AppendPosition, second: &Second) -> Option<Place> {
        self.processes.clear();
        self.exits.clear();
        let place = place_of(position, second)?;
        if place.boot != self.boot
            || self
                .last
                .is_some_and(|last| last.run != place.run || place.tick <= last.tick)
        {
            return None;
        }

        self.last = Some(place);
        if second.events.len() > SECOND_EVENTS_MAX || second.processes.len() > SECOND_PROCESSES_MAX
        {
            return None;
        }

        for event in &second.events {
            if matches!(event.kind, EventKind::Exit(_)) {
                let identity = event.identity;
                if let Some(watch) = event.exit.and_then(|exit| exit.watched_unique_id) {
                    self.exits.push((identity.pid, watch.get()));
                }
                if identity.unique_id != 0 {
                    self.exits.push((identity.pid, identity.unique_id));
                }
            }
        }
        self.exits.sort_unstable();

        for row in &second.processes {
            let identity = row.identity;
            if (1..=PID_MAX).contains(&identity.pid)
                && identity.unique_id != 0
                && self
                    .exits
                    .binary_search(&(identity.pid, identity.unique_id))
                    .is_err()
            {
                self.processes.push(identity);
            }
        }

        // Mark both conflicts before removing either. Otherwise rejecting two
        // rows with one PID could hide a conflict on another process's ID.
        mark_conflicts(&mut self.processes, |row| row.unique_id);
        mark_conflicts(&mut self.processes, |row| row.pid);
        self.processes.retain(|row| row.unique_id != 0);

        Some(place)
    }
}

fn mark_conflicts<Key: Ord>(rows: &mut [ProcessIdentity], key: impl Fn(&ProcessIdentity) -> Key) {
    rows.sort_unstable_by_key(&key);
    for group in rows.chunk_by_mut(|left, right| key(left) == key(right)) {
        if group.len() > 1 {
            for row in group {
                row.unique_id = 0;
            }
        }
    }
}
