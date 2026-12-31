//! An old run can fail alongside the same part number in the current run. Keep both
//! on a bounded schedule, and let summary builds proceed after the initial attempts.
use super::{
    Build, Cleanup, Crash, Failure, Notice, OpenListed, SEALS_PER_PASS_MAX, SealEnd, Sealer, Steps,
    TRIES_MAX,
};

type Part = ([u8; 16], u32);

pub(super) struct Retry {
    key: Part,
    since: u64,
    newest: Option<u64>,
    attempts: u8,
    next: u64,
}

impl OpenListed {
    fn key(self) -> Part {
        (self.run, self.part)
    }
}

impl<Builder: Build> Sealer<Builder> {
    /// Whether a failed seal still waits for a retry after its initial attempts.
    /// A misnamed copy is left alone and never represents an unsaved minute.
    #[must_use]
    pub fn has_deferred_seals(&self) -> bool {
        self.seal_tries
            .iter()
            .any(|retry| retry.attempts >= TRIES_MAX && retry.next != u64::MAX)
    }

    /// Walk from the successor of the last attempt. A full batch of permanent
    /// failures must leave later parts a turn even when run identities sort first.
    pub(super) fn seal_closed(&mut self, steps: Steps<'_>) -> Result<(), Crash> {
        let closed_below = self.shared.closed_below();
        let mut sealed = 0;
        let entries = &self.opens.entries;
        let count = entries.len();
        let start = self
            .last_attempt
            .map_or(0, |key| entries.partition_point(|open| open.key() <= key));
        for index in (start..count).chain(0..start) {
            if sealed == SEALS_PER_PASS_MAX || self.shared.ended() {
                break;
            }
            let listed = self.opens.entries[index];
            if listed.run == self.run && listed.part >= closed_below {
                continue;
            }
            if self.due(listed) {
                sealed = sealed.strict_add(1);
                self.last_attempt = Some(listed.key());
                self.seal_listed(listed, steps)?;
            }
        }
        Ok(())
    }

    pub(super) fn due(&self, listed: OpenListed) -> bool {
        self.retry(listed).map_or(listed.run == self.run, |retry| {
            retry.next <= self.pass_number
        })
    }

    fn retry(&self, listed: OpenListed) -> Option<&Retry> {
        self.seal_tries
            .binary_search_by_key(&listed.key(), |r| r.key)
            .ok()
            .map(|index| &self.seal_tries[index])
    }

    pub(super) fn deferred(&self, listed: OpenListed) -> bool {
        self.retry(listed)
            .is_some_and(|retry| retry.attempts >= TRIES_MAX)
    }

    pub(super) fn seal_listed(
        &mut self,
        listed: OpenListed,
        steps: Steps<'_>,
    ) -> Result<(), Crash> {
        let key = listed.key();
        let position = self.seal_tries.binary_search_by_key(&key, |r| r.key);
        let part = listed.part;
        self.attempt_stamp = None;
        let misnamed = match self.seal(&listed.name, steps) {
            Ok(SealEnd::Done) => {
                if let Ok(index) = position {
                    self.seal_tries.remove(index);
                }
                return Ok(());
            }
            Ok(SealEnd::LeftAlone) => true,
            Err(Failure::Crash) => return Err(Crash),
            Err(Failure::Io(error)) => {
                self.notice(Notice::SealFailed {
                    part,
                    error: error.kind(),
                });
                false
            }
        };
        self.defer(key, position, misnamed);
        Ok(())
    }

    fn defer(&mut self, key: Part, position: Result<usize, usize>, misnamed: bool) {
        let index = match position {
            Ok(index) => index,
            Err(index) if self.seal_tries.len() < self.seal_tries.capacity() => {
                self.seal_tries.insert(
                    index,
                    Retry {
                        key,
                        since: self.clock.stamp(),
                        newest: None,
                        attempts: 0,
                        next: 0,
                    },
                );
                index
            }
            Err(_) => {
                self.notice(Notice::ListingPastBound);
                return;
            }
        };
        let retry = &mut self.seal_tries[index];
        retry.newest = self.attempt_stamp;
        if misnamed {
            retry.next = u64::MAX;
            retry.attempts = TRIES_MAX;
            return;
        }
        // A failed startup repair has already consumed its immediate try. After
        // deferral wait 2, 4, 8, then at most 16 passes between attempts.
        retry.attempts = if self.recovered_at.is_none() {
            TRIES_MAX
        } else {
            retry.attempts.saturating_add(1)
        };
        let exponent = retry
            .attempts
            .saturating_sub(TRIES_MAX.strict_sub(1))
            .min(4);
        retry.next = self.pass_number.saturating_add(1_u64 << exponent);
        if retry.attempts == TRIES_MAX {
            self.seals_dropped = self.seals_dropped.strict_add(1);
            self.notice(Notice::SealDropped { part: key.1 });
        }
    }

    pub(super) fn backlog_report(&mut self) {
        if self.opens.complete {
            self.seal_tries.retain(|retry| {
                self.opens
                    .entries
                    .binary_search_by_key(&retry.key, |open| open.key())
                    .is_ok()
            });
        }
        let mut count = 0_usize;
        let mut oldest = self.clock.stamp();
        let mut untried = None;
        for &listed in &self.opens.entries {
            // A part that closed while the pass rested is the next pass's to seal.
            if listed.run == self.run && listed.part >= self.closed_at_pass {
                continue;
            }
            if let Some(retry) = self.retry(listed) {
                if retry.next == u64::MAX {
                    continue;
                }
                oldest = oldest.min(retry.newest.unwrap_or(retry.since));
            } else if untried.is_none() {
                untried = Some(listed);
            }
            count = count.strict_add(1);
        }
        // Only this run can have unattempted parts. Its part numbers increase
        // with continuous time, so one input is sufficient even after a long sleep.
        if let Some(listed) = untried
            && let Ok(file) = self.open.open_regular(&listed.name)
        {
            // An operating error can leave a valid prefix whose last tick is too old.
            // Try the same open file once more before falling back to the failure time.
            let mut read = self.reader.read_tables(&file, &mut self.tables);
            if let Some(error) = read.unreadable {
                self.notice(Notice::Failed {
                    step: super::PassStep::BacklogRead,
                    error,
                });
                read = self.reader.read_tables(&file, &mut self.tables);
            }
            if read.unreadable.is_none()
                && read.header
                && let Ok(stamp) = self.newest_place(&self.tables)
            {
                oldest = oldest.min(stamp);
            }
        }
        self.backlog_count_pending = count;
        self.backlog_age_seconds = (count > 0).then(|| self.clock.stamp().saturating_sub(oldest));
    }

    /// The cached time may postpone a scan, never authorize an unlink. Deletion
    /// rechecks the entire input. Unreadable sources wait for their scheduled retry.
    pub(super) fn check_expiry(
        &self,
        listed: OpenListed,
        cutoff: u64,
        cleanup: &mut Cleanup,
    ) -> bool {
        let Some(retry) = self.retry(listed) else {
            return self.recovered_at.is_some_and(|start| start < cutoff);
        };
        // A misnamed copy is foreign to the recording, just as in backlog_report.
        if retry.next == u64::MAX {
            return false;
        }
        let Some(stamp) = retry.newest else {
            cleanup.deferred();
            return false;
        };
        stamp < cutoff
    }
}
