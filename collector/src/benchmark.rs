//! Shared by the instrumented files recorder and its headless Settings driver.
//! No path, program name or private observation crosses this interface.
use crate::clock::Timebase;
use crate::processes::read_usage;
use crate::recording::observation_times;
use std::io;

mod listing;
pub use listing::ListingRead;

pub const TARGETS: [u64; 6] = [100_000, 200_000, 300_000, 300_000, 200_000, 100_000];
pub const REPORT: &str = "trial-cpu";
pub const TICKS_MAX: usize = 340;
pub const FIRST: u64 = 5;
/// The ticks over which the recorder saves a burst, first its tick's sample and then its pages.
pub const SAVING_TICKS: usize = 1 + crate::files::events::BURST_TICKS;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Workload {
    Smoke,
    Full,
}

impl Workload {
    #[must_use]
    pub fn target(self, tick: u64) -> Option<u64> {
        match self {
            Self::Smoke => (tick == 9).then_some(300_000),
            // No memory listing falls in the six seconds after one, since it takes more in its
            // second than a burst may. One starts about every 62 ticks.
            Self::Full => [68, 97, 129, 155, 178, 213]
                .iter()
                .position(|&at| at == tick)
                .map(|index| TARGETS[index]),
        }
    }

    /// Leave one final tick beyond the measurement interval.
    #[must_use]
    pub fn ticks(self) -> u64 {
        match self {
            Self::Smoke => 16,
            Self::Full => 330,
        }
    }
}

pub struct Meter {
    timebase: Timebase,
    pids: [i32; 2],
    starts: [u64; 2],
}

/// Awake bounds enclose both reads, including time lost to scheduling.
pub struct Reading {
    pub start: u64,
    pub end: u64,
    pub recorder: u64,
    pub helper: u64,
    pub cycles: u64,
}

pub struct Cut {
    pub before: Reading,
    pub after: Reading,
    pub children: Children,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Children {
    /// Nothing located the children's CPU here.
    Pending,
    /// A listing still runs, beyond the CPU `reaped`. Its last TIME, rounded down, is `listed`.
    /// One that is `resting` printed a whole list and is seconds from starting its next.
    Live {
        pid: i32,
        reaped: u64,
        listed: u64,
        resting: bool,
    },
    Reaped(u64),
}

/// Only the sampling thread starts and reaps footprint listings. The
/// descriptor worker is still live. A builder voids these readings.
pub fn children_at_cut(listing: Option<&crate::footprints::Footprints>) -> io::Result<Children> {
    let reaped = crate::processes::reaped_cpu_ns()?;
    let Some(listing) = listing else {
        return Ok(Children::Reaped(reaped));
    };
    if listing.wait_failed() {
        return Err(io::Error::other("footprint listing CPU incomplete"));
    }
    if listing.idle() {
        return Ok(Children::Reaped(reaped));
    }
    Ok(listing
        .child()
        .map_or(Children::Pending, |pid| Children::Live {
            pid,
            reaped,
            listed: listing.live_ns(),
            resting: listing.resting(),
        }))
}

impl Meter {
    pub fn new(recorder: i32, helper: i32) -> io::Result<Self> {
        if recorder <= 1 || helper <= 1 || recorder == helper {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut meter = Self {
            timebase: Timebase::read()?,
            pids: [recorder, helper],
            starts: [0; 2],
        };
        meter.read()?;
        Ok(meter)
    }

    pub fn read(&mut self) -> io::Result<Reading> {
        let start = observation_times(self.timebase)?.awake_ns;
        let mut cpu = [0; 2];
        let mut cycles = 0;
        for (index, pid) in self.pids.into_iter().enumerate() {
            let usage = read_usage(self.timebase, pid)?.map_err(|_| io::ErrorKind::NotFound)?;
            let previous = self.starts[index];
            if usage.awake_ns_at_start == 0
                || (previous != 0 && usage.awake_ns_at_start != previous)
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.starts[index] = usage.awake_ns_at_start;
            cpu[index] = usage.user_ns + usage.system_ns;
            cycles += usage.cycles;
        }
        let end = observation_times(self.timebase)?.awake_ns;
        Ok(Reading {
            start,
            end,
            recorder: cpu[0],
            helper: cpu[1],
            cycles,
        })
    }

    /// Reads the recorder's children other than the descriptor worker.
    pub fn listings(&self) -> io::Result<Vec<ListingRead>> {
        let [recorder, helper] = self.pids;
        listing::read(self.timebase, recorder, helper)
    }
}
