//! Following the tracker while the collector opens its slow sources, so a process that starts
//! after the tracker's first listing and ends before the first tick still reaches that tick
//! with its program (docs/process-discovery.md, Startup).
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{new_battery, new_disks, new_source};
use crate::battery::Battery;
use crate::clock::{self, Timebase};
use crate::cost::Meter;
use crate::disks::Disks;
use crate::interfaces::Interfaces;
use crate::ioreport::IOReport;
use crate::machine::Machine;
use crate::programs::ProgramDictionary;
use crate::programs::sweep::Sweep;
use crate::smc::Smc;
use crate::system::System;
use crate::tracker::Tracker;

#[cfg(test)]
mod tests;

/// The timer interval between checks for completion. Processing a batch of notices
/// and registering watches can delay the join beyond the timer deadline.
const SLICE_NS: u64 = 5_000_000;
/// The most waits the follower takes, ten seconds of them. Sources that take longer to open
/// leave the rest of the start unfollowed, as every start was before.
const SLICES_MAX: u64 = 2_000;

const _: () = assert!(SLICE_NS > 0);
const _: () = assert!(SLICES_MAX > 0);

/// What `Collector::new_with_identity` lends its start: where the follower charges its work and
/// names programs, and where the start keeps the tracker's first listing.
pub(super) struct Capture<'borrow> {
    pub meter: &'borrow mut Meter,
    pub dictionary: &'borrow mut (dyn ProgramDictionary + Send),
    pub first_listing: &'borrow mut Vec<i32>,
}

/// What the follower borrows while the sources open.
pub(super) struct Following<'borrow> {
    pub timebase: Timebase,
    pub tracker: &'borrow mut Tracker,
    pub event_capture: &'borrow mut Sweep,
    pub meter: &'borrow mut Meter,
    pub dictionary: &'borrow mut (dyn ProgramDictionary + Send),
}

/// Runs `open` on this thread while a scoped thread follows the tracker of `following` in
/// waits of `SLICE_NS`, and gives what `open` gave once the follower has ended. An error of
/// `open` comes first, since the sources failing ends the start whatever the tracker did.
pub(super) fn follow_while<T>(
    following: Following<'_>,
    open: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let opening = AtomicBool::new(true);

    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .name("startup follower".to_owned())
            .spawn_scoped(scope, || follow_until_open(following, &opening))?;
        let sources = {
            // Clears `opening` on a return or a panic, so the scope never waits on a follower
            // that would follow for SLICES_MAX waits.
            let _opened = Opened(&opening);
            open()
        };
        let tracker = match thread.join() {
            Ok(tracker) => tracker,
            Err(panic) => std::panic::resume_unwind(panic),
        };

        let sources = sources?;
        tracker?;
        Ok(sources)
    })
}

/// Follows until `opening` clears or `SLICES_MAX` waits pass, as each tick's wait does.
fn follow_until_open(following: Following<'_>, opening: &AtomicBool) -> io::Result<()> {
    let Following {
        timebase,
        tracker,
        event_capture,
        meter,
        dictionary,
    } = following;
    let slice_ticks = timebase.ticks(SLICE_NS)?;

    for _slice in 0..SLICES_MAX {
        if !opening.load(Ordering::Acquire) {
            return Ok(());
        }
        event_capture.clear();
        let deadline = clock::now().strict_add(slice_ticks);
        match tracker.follow_until_with_identity(deadline, meter, event_capture, dictionary) {
            // A signal ended the wait and the tracker can still follow. A stop it asked for
            // takes effect after the first tick, as it did before the start was followed.
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            followed => followed?,
        }
    }
    Ok(())
}

/// Clears the flag it holds when the sources have opened, or failed to.
struct Opened<'flag>(&'flag AtomicBool);

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The sources the collector opens after the tracker's first listing, the slowest of its start.
pub(super) struct Sources {
    pub machine: Machine,
    pub interfaces: Interfaces,
    pub ioreport: Option<IOReport>,
    pub smc: Option<Smc>,
    pub battery: Option<Battery>,
    pub disks: Option<Disks>,
    pub system: System,
}

impl Sources {
    /// Opens the sources in the order the collector always has, for `cpu_limit` CPUs.
    pub(super) fn open(timebase: Timebase, cpu_limit: usize) -> io::Result<Self> {
        Ok(Self {
            machine: Machine::new(cpu_limit)?,
            interfaces: Interfaces::default(),
            ioreport: new_source("IOReport", IOReport::open(timebase, cpu_limit)),
            smc: new_source("SMC", Smc::open()),
            battery: new_battery(),
            disks: new_disks(),
            system: System::open(),
        })
    }
}
