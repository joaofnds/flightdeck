//! How the tracker finds the processes a fork started: macOS no longer names the child on a fork,
//! and hands pids out one past the last, so the new processes hold the pids past the newest one
//! the tracker knows. A walk reads which process holds each of those pids, and stops after a run
//! of pids no process holds. A walk that accounts for fewer pids than the forks since the
//! last look has lost its place, as when more pids than that run went by unseen, and the tracker
//! lists every pid instead (docs/recording-research.md, How the collector finds new processes).

use std::io;

use super::{
    Discovery, Known, Meter, Source, Tracker, WatchDiagnostics, known_index, push_without_growing,
};
use crate::clock::Timebase;
use crate::processes::{self, Unreadable};
use crate::programs::{self, Sighting};

/// The last pid macOS hands out before it wraps to `PID_FIRST_AFTER_WRAP`: XNU's `forkproc`
/// moves to 100 once the next pid reaches `PID_MAX`, and a run of children here went 99,997,
/// 99,998, 100, 101.
pub(super) const PID_LAST_BEFORE_WRAP: i32 = processes::PID_MAX - 1;
pub(super) const PID_FIRST_AFTER_WRAP: i32 = 100;

/// The pids in a row no process holds after which a walk stops. Sixteen kept the misses of
/// today's rescan at every load measured, for a quarter of the probes of sixty-four, which cost
/// more than a listing (evidence/TASK-223/f12-rescan-experiment.md on the board).
pub(super) const WALK_EMPTY_PIDS_MAX: u64 = 16;

/// The same once the processes a walk found account for every fork, since the next fork gets a
/// walk of its own. One more pid is asked for, since macOS can report two forks of one parent as
/// one, and their children hold pids in a row.
const WALK_EMPTY_PIDS_SETTLED_MAX: u64 = 1;

/// Half the pids macOS hands out in a lap: a pid less than this far past another was handed
/// out after it, and one further was handed out before it, a lap ago.
const PIDS_AHEAD_MAX: i32 = (PID_LAST_BEFORE_WRAP - PID_FIRST_AFTER_WRAP + 1) / 2;

const _: () = assert!(PID_FIRST_AFTER_WRAP < PID_LAST_BEFORE_WRAP);
const _: () = assert!(PIDS_AHEAD_MAX > 0);
const _: () = assert!(WALK_EMPTY_PIDS_SETTLED_MAX < WALK_EMPTY_PIDS_MAX);

/// The pid macOS hands out after `pid`. A pid at or past the last it hands out in a lap, which a
/// listing may hold though macOS has not been seen to hand it out, is followed by the first
/// after a wrap, as is any pid no process can hold.
pub(super) fn pid_after(pid: i32) -> i32 {
    if (0..PID_LAST_BEFORE_WRAP).contains(&pid) {
        pid + 1
    } else {
        PID_FIRST_AFTER_WRAP
    }
}

/// How many pids macOS hands out from `from` to `to`, counting across a wrap.
fn pids_ahead(from: i32, to: i32) -> i32 {
    let lap = PID_LAST_BEFORE_WRAP - PID_FIRST_AFTER_WRAP + 1;
    (to - from).rem_euclid(lap)
}

/// The newest pid known once `pids`, new processes, are known too: the one furthest past
/// `newest` of those handed out after it, or `newest` where none was.
pub(super) fn newest_after(newest: i32, pids: impl Iterator<Item = i32>) -> i32 {
    let mut furthest = newest;
    for pid in pids {
        let ahead = pids_ahead(newest, pid);
        if ahead < PIDS_AHEAD_MAX && ahead > pids_ahead(newest, furthest) {
            furthest = pid;
        }
    }
    furthest
}

/// The newest pid a first `listing` knows: that of the process that started last among those
/// whose start it can read, or this process's own, which macOS handed out as it started.
pub(super) fn newest_listed(timebase: Timebase, listing: &[i32]) -> io::Result<i32> {
    let mut newest = processes::own_pid()?;
    let mut newest_start_ns = 0;
    for &pid in listing {
        match processes::read_usage(timebase, pid)? {
            Ok(usage) if usage.awake_ns_at_start > newest_start_ns && pid > 0 => {
                newest = pid;
                newest_start_ns = usage.awake_ns_at_start;
            }
            Ok(_) | Err(Unreadable::Refused | Unreadable::Gone) => {}
        }
    }
    Ok(newest)
}

impl Tracker {
    /// Resolve PID presence and reuse before slower reads can outlive a child.
    /// A short walk needs a listing before the old watches give up their identities.
    pub(super) fn walk_fell_short(&mut self, meter: &mut Meter) -> io::Result<bool> {
        assert!(self.discoveries.is_empty());
        assert!(self.forks_looked <= self.counts.forks);
        let forks = self.counts.forks - self.forks_looked;
        meter.measure(Source::Scans, || {
            let walked = walk_pids(
                Pids {
                    known: &mut self.known,
                    scans: self.scans,
                    discoveries: &mut self.discoveries,
                    diagnostics: &mut self.watch_diagnostics,
                    limit: self.changes.capacity(),
                },
                (self.newest, forks),
                programs::read_sighting,
            )?;
            self.newest = walked.newest;
            self.forks_looked = self.counts.forks;
            Ok(walked.accounted_to_last_found < forks)
        })
    }
}

struct Pids<'a> {
    known: &'a mut [Known],
    scans: u64,
    discoveries: &'a mut Vec<Discovery>,
    diagnostics: &'a mut WatchDiagnostics,
    limit: usize,
}

/// Where a walk ended: the newest pid it found, or the one it started past, and the pids it
/// accounted for up to that one.
struct Walked {
    newest: i32,
    accounted_to_last_found: u64,
}

/// Walks the pids past `newest` until enough in a row hold no process, queuing each new process as
/// a start and a watch. A pid a known process holds is one macOS skipped as it handed pids out, so
/// it accounts for none of the `forks`.
fn walk_pids(
    pids: Pids<'_>,
    (mut newest, forks): (i32, u64),
    mut sight: impl FnMut(i32) -> io::Result<Result<Sighting, Unreadable>>,
) -> io::Result<Walked> {
    let Pids {
        known,
        scans,
        discoveries,
        diagnostics,
        limit,
    } = pids;
    let mut pid = newest;
    let mut empty_in_a_row = 0;
    let mut accounted = 0;
    let mut accounted_to_last_found = 0;
    // Leave room for a full listing even when every probe succeeds.
    assert!(2 * limit <= discoveries.capacity());
    for _step in 0..limit {
        let empty_max = if accounted_to_last_found < forks {
            WALK_EMPTY_PIDS_MAX
        } else {
            WALK_EMPTY_PIDS_SETTLED_MAX
        };
        if empty_in_a_row == empty_max {
            break;
        }
        pid = pid_after(pid);
        let index = known_index(pid, known.len())?;
        let found_now = known[index].found_in == scans;
        if found_now && !known[index].watch.exited {
            continue;
        }
        let seen = match sight(pid)? {
            Ok(seen) => Some(seen),
            Err(Unreadable::Refused) => None,
            Err(Unreadable::Gone) => {
                empty_in_a_row += 1;
                accounted += 1;
                continue;
            }
        };
        if found_now && !processes::is_alive(pid)? {
            // The process the tracker saw exit holds the pid until its parent reaps it.
            continue;
        }

        known[index].found_in = scans;
        let discovery = known[index].discover((pid, seen), true, diagnostics);
        if discovery.report {
            empty_in_a_row = 0;
            accounted += 1;
            accounted_to_last_found = accounted;
            newest = pid;
        }
        push_without_growing(discoveries, discovery);
    }

    Ok(Walked {
        newest,
        accounted_to_last_found,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finding_a_known_owner_again_does_not_account_for_a_fork() {
        // Limit the walk to our own PID after a listing omitted it. Counting that
        // PID would suppress the fallback listing for the actual child.
        let mut tracker = super::super::tests::tracker_with_event_capacity(1);
        let pid = processes::own_pid().unwrap();
        let mut meter = Meter::default();
        tracker.observe(&[], &mut meter).unwrap();
        tracker.observe(&[pid], &mut meter).unwrap();
        tracker.observe(&[], &mut meter).unwrap();

        let from = (pid - 1, 1);
        let walked = walk_pids(pids(&mut tracker, 1), from, programs::read_sighting).unwrap();

        assert_eq!(0, walked.accounted_to_last_found);
        assert_eq!(pid - 1, walked.newest);
    }

    #[test]
    fn a_walk_stops_soon_after_it_accounts_for_every_fork() {
        // Goal: a walk that found the child of every fork costs few reads of pids nothing holds.
        // Method: have it find one process after one fork, and count the reads of other pids.
        assert_eq!(probes_past_our_own_pid(1), WALK_EMPTY_PIDS_SETTLED_MAX);
    }

    #[test]
    fn a_walk_that_misses_a_fork_looks_further_for_it() {
        // Goal: a child whose pid follows those of children already gone is still found.
        // Method: have a walk find one process after two forks, and count the reads of other pids.
        assert_eq!(probes_past_our_own_pid(2), WALK_EMPTY_PIDS_MAX);
    }

    #[test]
    fn a_process_that_macos_will_not_identify_is_found_all_the_same() {
        // Goal: a refused identity is no empty pid, so the process there still gets a start.
        // Method: refuse the identity of our own pid, after one fork.
        let mut tracker = super::super::tests::tracker_with_event_capacity(1);
        tracker.observe(&[], &mut Meter::default()).unwrap();
        let own = processes::own_pid().unwrap();

        let walked = walk_pids(pids(&mut tracker, 1), (own - 1, 1), |_| {
            Ok(Err(Unreadable::Refused))
        })
        .unwrap();

        assert_eq!(own, walked.newest);
        assert_eq!(1, walked.accounted_to_last_found);
        assert_eq!(1, tracker.discoveries.len());
        assert!(tracker.discoveries[0].report);
        assert_eq!(None, tracker.discoveries[0].seen);
    }

    /// The pids a walk after `forks` probes past our own, the only process it finds.
    fn probes_past_our_own_pid(forks: u64) -> u64 {
        let mut tracker = super::super::tests::tracker_with_event_capacity(1);
        tracker.observe(&[], &mut Meter::default()).unwrap();
        let own = processes::own_pid().unwrap();
        let limit = tracker.changes.capacity();
        let mut probes = 0;

        let walked = walk_pids(pids(&mut tracker, limit), (own - 1, forks), |pid| {
            if pid == own {
                return programs::read_sighting(pid);
            }
            probes += 1;
            Ok(Err(Unreadable::Gone))
        })
        .unwrap();

        assert_eq!(own, walked.newest);
        probes
    }

    fn pids(tracker: &mut Tracker, limit: usize) -> Pids<'_> {
        Pids {
            known: &mut tracker.known,
            scans: tracker.scans,
            discoveries: &mut tracker.discoveries,
            diagnostics: &mut tracker.watch_diagnostics,
            limit,
        }
    }
}
