//! How the tracker finds the processes a fork started: macOS no longer names the child on a fork,
//! and hands pids out one past the last, so the new processes hold the pids past the newest one
//! the tracker knows. A walk asks each of those pids whether a process holds it, and stops after
//! a run of pids no process holds. A walk that accounts for fewer pids than the forks since the
//! last look has lost its place, as when more pids than that run went by unseen, and the tracker
//! lists every pid instead (docs/recording-research.md, How the collector finds new processes).

use std::io;

use super::{
    Discovery, Known, Meter, Source, Tracker, WatchDiagnostics, known_index, push_without_growing,
};
use crate::clock::Timebase;
use crate::processes::{self, Unreadable};

/// The last pid macOS hands out before it wraps to `PID_FIRST_AFTER_WRAP`: XNU's `forkproc`
/// moves to 100 once the next pid reaches `PID_MAX`, and a run of children here went 99,997,
/// 99,998, 100, 101.
pub(super) const PID_LAST_BEFORE_WRAP: i32 = processes::PID_MAX - 1;
pub(super) const PID_FIRST_AFTER_WRAP: i32 = 100;

/// The pids in a row no process holds after which a walk stops. Sixteen kept the misses of
/// today's rescan at every load measured, for a quarter of the probes of sixty-four, which cost
/// more than a listing (evidence/TASK-223/f12-rescan-experiment.md on the board).
pub(super) const WALK_EMPTY_PIDS_MAX: u64 = 16;

/// Half the pids macOS hands out in a lap: a pid less than this far past another was handed
/// out after it, and one further was handed out before it, a lap ago.
const PIDS_AHEAD_MAX: i32 = (PID_LAST_BEFORE_WRAP - PID_FIRST_AFTER_WRAP + 1) / 2;

const _: () = assert!(PID_FIRST_AFTER_WRAP < PID_LAST_BEFORE_WRAP);
const _: () = assert!(PIDS_AHEAD_MAX > 0);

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
pub(super) fn newest_after(newest: i32, pids: &[i32]) -> i32 {
    let mut furthest = newest;
    for &pid in pids {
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
    /// The old watch stays active until its exec and exit have used its identity.
    pub(super) fn discover(&mut self, meter: &mut Meter) -> io::Result<()> {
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
                self.newest,
            )?;
            self.newest = walked.newest;
            self.forks_looked = self.counts.forks;
            if walked.accounted_to_last_found < forks {
                self.counts.short_walk_rescans += 1;
                self.rescan()?;
            }
            Ok(())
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

/// Walks the pids past `newest` until `WALK_EMPTY_PIDS_MAX` in a row hold no process, queuing
/// each new process as a start and a watch. A pid a known process holds is one macOS skipped as
/// it handed pids out, so it accounts for none.
fn walk_pids(pids: Pids<'_>, mut newest: i32) -> io::Result<Walked> {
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
        if empty_in_a_row == WALK_EMPTY_PIDS_MAX {
            break;
        }
        pid = pid_after(pid);
        let index = known_index(pid, known.len())?;
        let found_now = known[index].found_in == scans;
        if found_now && !known[index].watch.exited {
            continue;
        }
        if !processes::pid_held(pid)? {
            empty_in_a_row += 1;
            accounted += 1;
            continue;
        }
        if found_now && !processes::is_alive(pid)? {
            // The process the tracker saw exit holds the pid until its parent reaps it.
            continue;
        }

        known[index].found_in = scans;
        let discovery = known[index].discover(pid, true, diagnostics);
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

        let walked = walk_pids(
            Pids {
                known: &mut tracker.known,
                scans: tracker.scans,
                discoveries: &mut tracker.discoveries,
                diagnostics: &mut tracker.watch_diagnostics,
                limit: 1,
            },
            pid - 1,
        )
        .unwrap();

        assert_eq!(0, walked.accounted_to_last_found);
        assert_eq!(pid - 1, walked.newest);
    }
}
