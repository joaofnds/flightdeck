//! Sources opened while the recorder follows process notices in the background.
use std::io;

use super::{Follower, new_battery, new_disks, new_footprints, new_source};
use crate::battery::Battery;
use crate::clock::Timebase;
use crate::disks::Disks;
use crate::files::FilesDictionary;
use crate::footprints::Footprints;
use crate::interfaces::Interfaces;
use crate::ioreport::IOReport;
use crate::machine::Machine;
use crate::smc::Smc;
use crate::system::System;
use crate::tracker::Tracker;

#[cfg(test)]
mod tests;

/// Start following before opening any slow source. A failed opening drops and joins the
/// follower. On success, check for a discovery failure and keep following into the run.
pub(super) fn follow_while<T>(
    tracker: Tracker,
    dictionary: Option<FilesDictionary>,
    open: impl FnOnce(&Follower) -> io::Result<T>,
) -> io::Result<(Follower, T)> {
    let follower = Follower::new(tracker, dictionary)?;
    let opened = open(&follower)?;
    drop(follower.acquire()?);
    Ok((follower, opened))
}

/// The sources the collector opens after the tracker's first listing, the slowest of its start.
pub(super) struct Sources {
    pub machine: Machine,
    pub interfaces: Interfaces,
    pub ioreport: Option<IOReport>,
    pub smc: Option<Smc>,
    pub battery: Option<Battery>,
    pub disks: Option<Disks>,
    pub footprints: Option<Footprints>,
    pub system: System,
}

impl Sources {
    /// Opens the sources in the order the collector always has, for `cpu_limit` CPUs and
    /// `process_limit` processes.
    pub(super) fn open(
        timebase: Timebase,
        cpu_limit: usize,
        process_limit: usize,
    ) -> io::Result<Self> {
        Ok(Self {
            machine: Machine::new(cpu_limit)?,
            interfaces: Interfaces::default(),
            ioreport: new_source("IOReport", IOReport::open(timebase, cpu_limit)),
            smc: Some(Smc::open_retrying()),
            battery: new_battery(),
            disks: new_disks(),
            footprints: new_footprints(process_limit),
            system: System::open(),
        })
    }
}
