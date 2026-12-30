//! Reads the Mac between two ticks of the recorder, which reads it once a second, so the app can
//! show what the Mac does more often than the recording keeps it. The desktop app alone calls this,
//! never the `collector` binary, so it may allocate.
use std::io;

use model::programs::Program;
use recording_files::open_file::Programs;
use recording_files::second::{Second, Tick};

use crate::clock::{ObservationTimes, Timebase};
use crate::disks::Disks;
use crate::files::fill::machine::{MachineFill, MachineRead, MachineValues};
use crate::interfaces::Interfaces;
use crate::ioreport::IOReport;
use crate::machine::{self, Machine};
use crate::recording::observation_times;
use crate::system::System;

mod processes;
use processes::Processes;

/// The sources of a second that answer fast enough to be read several times in it. The sensors of
/// the SMC take 46 ms to answer on an M5 Pro, the battery changes once a minute, and macOS gives
/// the totals of a coalition to the recorder's tracker, so the recorder alone reads those.
pub struct Between {
    timebase: Timebase,
    machine: Machine,
    interfaces: Interfaces,
    /// None where the source failed to open, as on a Mac with none of its channels.
    ioreport: Option<IOReport>,
    disks: Option<Disks>,
    system: System,
    turns: Vec<Turn>,
}

/// One of the moments of a second the Mac is read at, and what it was read as then. Each counts
/// from the same moment of the second before, so every reading tells of a whole second, as the
/// recorder's does, however many a second there are.
pub struct Turn {
    fill: MachineFill,
    processes: Processes,
    second: Second,
}

impl Between {
    /// Opens the sources and reads each once for each of `turns` readings a second, so the first
    /// reading of a turn gives what the Mac did since.
    pub fn open(turns: usize) -> io::Result<Self> {
        assert!(turns > 0);
        let timebase = Timebase::read()?;
        let cpu_limit = machine::cpu_limit()?;
        let mut between = Self {
            timebase,
            machine: Machine::new(cpu_limit)?,
            interfaces: Interfaces::default(),
            ioreport: opened("IOReport", IOReport::open(timebase, cpu_limit)),
            disks: opened("disk", Disks::open()),
            system: System::open(),
            turns: Vec::with_capacity(turns),
        };
        for turn in 0..turns {
            between.turns.push(Turn {
                fill: MachineFill::with_room(cpu_limit),
                processes: Processes::new()?,
                second: Second::new(),
            });
            between.read(turn, |_| true)?;
        }
        Ok(between)
    }

    /// Reads the Mac for turn `turn`, and gives what each counter grew by since that turn's last
    /// reading and what each gauge reads now. It holds the processes of the programs `asked` picks
    /// and those that started since, and few others, so a Mac whose processes mostly rest costs
    /// little to read. One the turn's last reading passed over has no change yet.
    pub fn read(&mut self, turn: usize, asked: impl Fn(Program<'_>) -> bool) -> io::Result<&Turn> {
        let times = observation_times(self.timebase)?;
        self.read_sources(times.continuous_ns)?;

        let turn = &mut self.turns[turn];
        let before = turn.second.tick;
        turn.second.clear();
        turn.second.tick = tick_after(&before, &times);
        let read = MachineRead {
            machine: &self.machine,
            interfaces: &self.interfaces,
            ioreport: self.ioreport.as_ref(),
            smc: None,
            battery: None,
            disks: self.disks.as_ref(),
            system: &self.system,
            continuous_ns: times.continuous_ns,
        };
        turn.read(&read, (self.timebase, &times), asked)?;
        Ok(turn)
    }

    /// Reads each source of the whole Mac's readings. One that fails says so and has no reading,
    /// and the others go on.
    fn read_sources(&mut self, continuous_ns: u64) -> io::Result<()> {
        self.machine.read()?;
        reported("interfaces", self.interfaces.read());
        if let Some(ioreport) = &mut self.ioreport {
            reported("IOReport", ioreport.read());
        }
        if let Some(disks) = &mut self.disks {
            reported("disks", disks.refresh(continuous_ns));
        }
        self.system.read();
        Ok(())
    }
}

impl Turn {
    fn read(
        &mut self,
        read: &MachineRead<'_>,
        (timebase, times): (Timebase, &ObservationTimes),
        asked: impl Fn(Program<'_>) -> bool,
    ) -> io::Result<()> {
        let tick = self.second.tick.tick;
        let mut machine = MachineValues::new(&mut self.second, tick);
        self.fill.fill(&mut machine, read);
        machine.finish(None);
        self.second.machine.sort_by_key(|value| value.series);
        self.second.labels.sort_by_key(|label| label.series);

        self.processes.read((timebase, times.awake_ns), asked)?;
        self.second.processes.extend(self.processes.rows());
        Ok(())
    }

    /// What the last reading gave, its values and labels in order of their series, as a second of
    /// the recording holds them.
    #[must_use]
    pub fn second(&self) -> &Second {
        &self.second
    }
}

impl Programs for Turn {
    /// The program of a process of the last reading, whose `program` is its place among them.
    fn with_program<T>(&self, entry: u32, read: impl FnOnce(Program<'_>) -> T) -> T {
        self.processes.with_program(entry, read)
    }
}

/// The tick of a reading at `times`, after the one of `before`, whose number is zero before the
/// first reading.
fn tick_after(before: &Tick, times: &ObservationTimes) -> Tick {
    let since = (before.tick > 0).then_some(before.continuous_ns);
    Tick {
        tick: before.tick.strict_add(1),
        wall_ns: times.wall_ns,
        continuous_ns: times.continuous_ns,
        awake_ns: times.awake_ns,
        elapsed_ns: since.and_then(|since| times.continuous_ns.checked_sub(since)),
        sources: 0,
    }
}

fn opened<T>(name: &str, source: Result<T, impl std::fmt::Debug>) -> Option<T> {
    match source {
        Ok(source) => Some(source),
        Err(error) => {
            crate::diagnostics::error(format_args!(
                "flightdeck: reading no {name} between ticks, since it failed to open: {error:?}"
            ));
            None
        }
    }
}

fn reported(name: &str, read: Result<(), impl std::fmt::Debug>) {
    if let Err(error) = read {
        crate::diagnostics::error(format_args!(
            "flightdeck: {name} read between ticks failed: {error:?}"
        ));
    }
}

#[cfg(test)]
mod tests;
