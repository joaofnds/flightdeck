use std::io;

use super::{Kevent, Known, Tracker, WatchDiagnostics, WatchFailure, known_index, pid_of};
use crate::identity::ProcessCreation;

/// A live knote keeps its registration until its exit notice is consumed. Re-adding an
/// existing knote changes udata but preserves queued flags, which would relabel old notices.
#[derive(Clone, Copy, Default)]
pub(super) struct Watch {
    generation: u64,
    unique_id: u64,
    verified: bool,
    pub(super) active: bool,
    /// The last watch reported an exit, including an already exited process at registration.
    pub(super) exited: bool,
}

// Keep the flags together so the replacement ID fits the existing per-pid budget.
const _: () = assert!(size_of::<Known>() == 40);

impl Tracker {
    pub(super) fn submit_watches_prepare(&mut self) -> io::Result<()> {
        self.changes
            .retain(|change| !self.known[change.ident].watch.active);
        for change in &mut self.changes {
            let pid = pid_of(change.ident)?;
            let generation = self.watch_generation.checked_add(1).ok_or_else(|| {
                io::Error::other("process watch registration generations exhausted")
            })?;
            self.watch_generation = generation;
            change.udata = usize::try_from(generation).map_err(io::Error::other)?;
            let known = &mut self.known[change.ident];
            // The start read it moments ago, and the read after the registration confirms it.
            let unique_id = match std::mem::take(&mut known.started_unique_id) {
                0 => read_watch_creation(pid, &mut self.watch_diagnostics)
                    .map(|creation| creation.unique_id),
                started => Some(started),
            };
            known.watch = match unique_id {
                Some(unique_id) => Watch {
                    generation,
                    unique_id,
                    verified: true,
                    active: true,
                    exited: false,
                },
                None => Watch::unverified(generation),
            };
        }

        Ok(())
    }

    pub(super) fn submit_watches_verify(&mut self, returned: usize) -> io::Result<()> {
        if returned != self.changes.len() {
            return Err(io::Error::other(
                "process watch registration omitted receipts",
            ));
        }

        for (change, receipt) in self.changes.iter().zip(&self.eventlist[..returned]) {
            if receipt.ident != change.ident {
                return Err(io::Error::other("process watch receipt changed its PID"));
            }

            if receipt.filter != change.filter {
                return Err(io::Error::other("process watch receipt changed its filter"));
            }

            if receipt.udata != change.udata {
                return Err(io::Error::other(
                    "process watch receipt changed its registration",
                ));
            }

            let watch = &mut self.known[change.ident].watch;
            assert!(watch.active);
            assert_eq!(
                watch.generation,
                u64::try_from(change.udata).map_err(io::Error::other)?
            );
            if receipt.data != 0 {
                watch.active = false;
                watch.verified = false;
                continue;
            }

            if watch.verified {
                let pid = pid_of(change.ident)?;
                watch.verify(read_watch_creation(pid, &mut self.watch_diagnostics));
            }
        }

        Ok(())
    }
}

impl Known {
    /// Whether the process at `pid`, read afresh, is the lifetime this pid's live, verified
    /// watch follows, or one a start already reported while an older owner's watch held the
    /// pid, so a start a listing or a walk queues for it again names no new process. An exec
    /// keeps the unique ID and changes the version, so only the unique ID is compared. A pid
    /// with neither costs no read, and an identity that cannot be read counts as new.
    pub(super) fn follows(&mut self, pid: i32, diagnostics: &mut WatchDiagnostics) -> bool {
        let watched = self.watch.active && self.watch.verified && !self.watch.exited;
        if watched || self.started_unique_id != 0 {
            let unique_id = match read_watch_creation(pid, diagnostics) {
                Some(creation) => creation.unique_id,
                None => 0,
            };
            let same_watched = watched && unique_id == self.watch.unique_id;
            if unique_id == 0 {
                false
            } else if same_watched || unique_id == self.started_unique_id {
                true
            } else {
                // An older owner's watch can keep the pid until its exit is read.
                self.started_unique_id = unique_id;
                false
            }
        } else {
            false
        }
    }

    /// Even if a listing missed the owner, its unreaped exit still holds the PID.
    /// Mark it before discovery, keeping its identity for the pending exec and exit.
    pub(super) fn note_exit(&mut self, notice: &Kevent, scans: u64) {
        if self.watch.active && usize::try_from(self.watch.generation) == Ok(notice.udata) {
            self.found_in = scans;
            self.watch.exited = true;
        }
    }

    pub(super) fn take_exit(&mut self, generation: u64) -> Option<u64> {
        if !self.watch.active || self.watch.generation != generation {
            return None;
        }

        self.watch.active = false;
        self.watch.exited = true;

        self.watch.verified.then_some(self.watch.unique_id)
    }
}

impl Watch {
    pub(super) fn unverified(generation: u64) -> Self {
        Self {
            generation,
            active: true,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn token(&self) -> usize {
        usize::try_from(self.generation).unwrap()
    }

    fn verify(&mut self, creation: Option<ProcessCreation>) {
        if self.verified {
            self.verified = match creation {
                Some(creation) => creation.unique_id != 0 && creation.unique_id == self.unique_id,
                None => false,
            };
        }
    }
}

fn read_watch_creation(pid: i32, diagnostics: &mut WatchDiagnostics) -> Option<ProcessCreation> {
    let mut creation = Err(crate::programs::CreationError::NotRead);
    crate::programs::read_creation(pid, false, &mut creation);
    diagnostics.reads += 1;
    match creation {
        Ok(creation) => Some(creation),
        Err(error) => {
            diagnostics.unavailable += 1;
            diagnostics.last_failure = Some(WatchFailure { pid, error });
            None
        }
    }
}

pub(super) fn notice_creation(known: &[Known], notice: &Kevent) -> io::Result<Option<u64>> {
    let index = known_index(pid_of(notice.ident)?, known.len())?;
    let watch = &known[index].watch;
    let generation = u64::try_from(notice.udata).map_err(io::Error::other)?;
    if watch.active {
        if watch.verified {
            if generation == watch.generation {
                return Ok(Some(watch.unique_id));
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::super::{Event, EventCreation, Meter, exec_identity, watch};
    use super::*;
    use crate::identity::{IdentityUnavailable, ProcessIdentity};

    #[test]
    fn a_stale_exit_leaves_the_newer_watch_in_place() {
        // Goal: a notice can retire only its own registration, exactly once.
        // Method: deliver an old generation before two copies of the current one.
        let mut known = Known {
            watch: verified_watch(),
            ..Known::default()
        };

        assert_eq!(known.take_exit(6), None);
        assert!(known.watch.active);
        assert!(!known.watch.exited);
        assert_eq!(known.take_exit(7), Some(11));
        assert!(known.watch.exited);
        assert!(!known.watch.active);
        assert_eq!(known.take_exit(7), None);
    }

    #[test]
    fn excludes_a_reused_pids_creation_from_an_older_exec_notice() {
        // Goal: a stable acquisition of a replacement PID never identifies an older notice.
        // Method: compare two distinct source creation IDs at the association boundary.
        let mut acquired = ProcessIdentity::Unavailable {
            creation: Some(ProcessCreation {
                unique_id: 22,
                pid_version: 3,
            }),
            reason: IdentityUnavailable::Exhausted,
        };

        exec_identity(Some(11), &mut acquired);

        assert_eq!(
            ProcessIdentity::Unavailable {
                creation: None,
                reason: IdentityUnavailable::Changed,
            },
            acquired
        );
    }

    #[test]
    fn refuses_a_watch_with_zero_ids_on_both_sides_of_registration() {
        // Bracket a successful registration with two unavailable unique IDs.
        let mut watch = Watch {
            unique_id: 0,
            ..verified_watch()
        };

        watch.verify(Some(ProcessCreation {
            unique_id: 0,
            pid_version: 3,
        }));

        assert!(!watch.verified);
    }

    #[test]
    fn refuses_zero_as_an_exec_watch_match() {
        // Two missing unique IDs cannot tie a newly read program to the old notice.
        let mut acquired = ProcessIdentity::Unavailable {
            creation: Some(ProcessCreation {
                unique_id: 0,
                pid_version: 3,
            }),
            reason: IdentityUnavailable::Exhausted,
        };

        exec_identity(Some(0), &mut acquired);

        assert_eq!(
            ProcessIdentity::Unavailable {
                creation: None,
                reason: IdentityUnavailable::Changed,
            },
            acquired
        );
    }

    #[test]
    fn excludes_a_readable_replacement_creation_through_actual_follow_and_drain() {
        // Goal: the production follow path cannot bypass rejection of a different watched creation.
        // Method: seed an older association, then exec a readable held child and drain its notice.
        let observation =
            super::super::tests::start_tests::captured_exec_after_watch_change(|tracker, pid| {
                let index = known_index(pid, tracker.known.len()).unwrap();
                let watch = &mut tracker.known[index].watch;
                assert!(watch.active);
                assert!(watch.verified);
                watch.unique_id ^= 1;
            });

        assert_eq!(
            Event::Exec {
                pid: observation.identity.pid
            },
            observation.event
        );
        assert_eq!(
            EventCreation::Program(
                ProcessIdentity::Unavailable {
                    creation: None,
                    reason: IdentityUnavailable::Changed,
                },
                None
            ),
            observation.identity.creation
        );
    }

    #[test]
    fn rejects_an_old_registration_after_a_new_one_occupies_the_pid_slot() {
        // Goal: an older queued token cannot borrow a newer registration's verified creation.
        // Method: look up an old udata generation against a replacement watch in the PID slot.
        let mut known = [Known::default(); 2];
        known[1].watch = verified_watch();
        let mut notice = watch(1);
        notice.udata = 6;

        assert_eq!(None, notice_creation(&known, &notice).unwrap());
        notice.udata = 7;
        assert_eq!(Some(11), notice_creation(&known, &notice).unwrap());
    }

    #[test]
    fn rejects_a_registration_that_changed_creation_during_installation() {
        // Goal: a successful receipt does not override a changed or missing identity bracket.
        // Method: verify a registration with a different post-install creation ID.
        let mut watch = verified_watch();

        watch.verify(Some(ProcessCreation {
            unique_id: 22,
            pid_version: 3,
        }));

        assert!(!watch.verified);
    }

    #[test]
    fn accepts_exec_version_change_within_the_same_process_creation() {
        // Goal: an exec changes the image epoch without invalidating the watched process.
        // Method: verify a stable unique ID with a new version and retain that acquired version.
        let mut watch = verified_watch();
        let creation = ProcessCreation {
            unique_id: 11,
            pid_version: 99,
        };
        watch.verify(Some(creation));
        let mut acquired = ProcessIdentity::Unavailable {
            creation: Some(creation),
            reason: IdentityUnavailable::Exhausted,
        };

        exec_identity(Some(watch.unique_id), &mut acquired);

        assert!(watch.verified);
        assert_eq!(
            ProcessIdentity::Unavailable {
                creation: Some(creation),
                reason: IdentityUnavailable::Exhausted,
            },
            acquired
        );
    }

    #[test]
    fn excludes_metadata_without_a_verified_source_registration() {
        // Goal: unavailable watch identity cannot retain a current PID's creation indirectly.
        // Method: provide readable acquisition metadata without a source creation association.
        let mut acquired = ProcessIdentity::Unavailable {
            creation: Some(ProcessCreation {
                unique_id: 22,
                pid_version: 3,
            }),
            reason: IdentityUnavailable::Exhausted,
        };

        exec_identity(None, &mut acquired);

        assert_eq!(
            ProcessIdentity::Unavailable {
                creation: None,
                reason: IdentityUnavailable::Changed
            },
            acquired
        );
    }

    #[test]
    fn excludes_inactive_and_unverified_registration_tokens() {
        // Goal: a matching token alone cannot prove installation or a live watch association.
        // Method: invalidate each independent registration precondition around the same token.
        let mut known = [Known::default(); 2];
        let mut notice = watch(1);
        notice.udata = 7;
        known[1].watch = verified_watch();
        known[1].watch.active = false;
        assert_eq!(None, notice_creation(&known, &notice).unwrap());

        known[1].watch.active = true;
        known[1].watch.verified = false;
        assert_eq!(None, notice_creation(&known, &notice).unwrap());
    }

    #[test]
    fn an_unreadable_installation_bracket_cannot_be_repaired_by_a_later_read() {
        // Goal: one readable endpoint cannot stand in for a two-sided installation bracket.
        // Method: fail the first or last identity read, then offer a matching creation afterward.
        let mut watch = verified_watch();
        watch.verify(None);
        assert!(!watch.verified);

        watch.verify(Some(ProcessCreation {
            unique_id: 11,
            pid_version: 99,
        }));
        assert!(!watch.verified);
    }

    #[test]
    fn retains_the_raw_creation_failure_in_bounded_watch_diagnostics() {
        // Goal: registration identity failure remains observable without an allocating message.
        // Method: read an impossible PID and inspect the fixed diagnostic storage.
        let mut diagnostics = WatchDiagnostics::default();

        assert_eq!(None, read_watch_creation(i32::MAX, &mut diagnostics));

        assert_eq!(1, diagnostics.reads);
        assert_eq!(1, diagnostics.unavailable);
        let failure = diagnostics.last_failure.unwrap();
        assert_eq!(i32::MAX, failure.pid);
        assert_eq!(crate::programs::CreationError::Gone(3), failure.error);
    }

    #[test]
    fn reports_a_relisted_pid_whose_lifetime_differs_from_its_watch_as_a_start() {
        // Goal: a pid omitted from one listing and back in the next is a new start when its
        // process is not the lifetime the live watch verified, as after pid reuse, and once the
        // old owner's queued exit is read, the next listing watches the new process without
        // starting it again.
        // Method: watch a held child, make its watch name another unique ID as an old owner's
        // would, relist it, read that owner's exit, and list it again.
        let relisted = super::super::tests::start_tests::starts_after_relisting_once_changed(
            |tracker, pid| {
                let index = known_index(pid, tracker.known.len()).unwrap();
                let watch = &mut tracker.known[index].watch;
                assert!(watch.active);
                assert!(watch.verified);
                watch.unique_id ^= 1;
            },
            |tracker, pid| {
                let index = known_index(pid, tracker.known.len()).unwrap();
                let generation = tracker.known[index].watch.generation;
                assert!(tracker.known[index].take_exit(generation).is_some());
            },
        );

        assert_eq!(
            super::super::tests::start_tests::Relisted {
                reintroduced: 1,
                listed_again: 0,
                watched: true,
            },
            relisted
        );
    }

    /// A known pid whose live, verified watch follows the process with `unique_id`.
    fn following(unique_id: u64) -> Known {
        Known {
            watch: Watch {
                unique_id,
                ..verified_watch()
            },
            ..Known::default()
        }
    }

    fn own_creation() -> (i32, ProcessCreation) {
        let pid = std::process::id().cast_signed();
        let mut creation = Err(crate::programs::CreationError::NotRead);
        crate::programs::read_creation(pid, false, &mut creation);
        (pid, creation.unwrap())
    }

    #[test]
    fn follows_no_process_whose_identity_cannot_be_read() {
        // Goal: an unreadable identity proves no lifetime, so the start stays.
        // Method: ask about a pid past any macOS hands out, which no process holds.
        let mut diagnostics = WatchDiagnostics::default();

        let followed = following(11).follows(crate::processes::PID_MAX, &mut diagnostics);

        assert!(!followed);
        assert_eq!(1, diagnostics.unavailable);
    }

    #[test]
    fn reads_no_identity_for_a_pid_without_a_live_verified_watch() {
        // Goal: a start at a pid no verified watch follows, the normal case, costs no read.
        // Method: ask through an inactive and an unverified watch naming this process.
        let (pid, creation) = own_creation();
        let mut diagnostics = WatchDiagnostics::default();
        let mut inactive = following(creation.unique_id);
        inactive.watch.active = false;
        let mut unverified = following(creation.unique_id);
        unverified.watch.verified = false;

        assert!(!inactive.follows(pid, &mut diagnostics));
        assert!(!unverified.follows(pid, &mut diagnostics));
        assert_eq!(0, diagnostics.reads);
    }

    #[test]
    fn the_identity_a_start_read_serves_one_watch() {
        // Goal: a process is never watched as the one whose start was read at its pid before it.
        // Method: leave another process's identity at our own pid, whose watch it fails, and watch
        // the pid again.
        let (pid, creation) = own_creation();
        let mut tracker = super::super::tests::tracker_with_event_capacity(1);
        let index = known_index(pid, tracker.known.len()).unwrap();
        tracker.known[index].started_unique_id = creation.unique_id ^ 1;

        let verified = [(); 2].map(|()| {
            tracker.known[index].watch.active = false;
            tracker.changes.clear();
            tracker.changes.push(watch(index));
            tracker.submit_watches(&mut Meter::default()).unwrap();
            tracker.known[index].watch.verified
        });

        assert_eq!(verified, [false, true]);
    }

    fn verified_watch() -> Watch {
        Watch {
            generation: 7,
            unique_id: 11,
            verified: true,
            active: true,
            exited: false,
        }
    }
}
