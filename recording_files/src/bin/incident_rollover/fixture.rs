//! Two open parts in adjacent minutes, read again after the sealer publishes both.
use std::io;

use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::facts::{Facts, facts_encode};
use recording_files::lifecycle::{
    Appender, AppenderStart, InProcessBuild, Outcome, Recording, Run, Sealer, Shared, Step,
    no_steps,
};
use recording_files::machine::code;
use recording_files::retention::ClockReading;
use recording_files::second::{MachineValue, SOURCE_SYSTEM, Second, Series, Tick};

use super::{Comparison, Line, Probe, Reader, compare};

const SECOND_NS: u64 = 1_000_000_000;

pub(super) struct Trial {
    start: u64,
    ticks: u32,
    probe: Probe,
}

pub(super) const OPEN_FILES: Trial = Trial {
    start: 1_800_000_020,
    ticks: 44,
    probe: super::OPEN_FILES,
};

pub(super) const CPU: Trial = Trial {
    start: 1_800_000_000,
    ticks: 90,
    probe: Probe {
        line: Line::CpuBusy,
        exact_pixels: 568,
        summary_pixels: 360,
    },
};

impl Trial {
    pub(super) fn run(&self) -> io::Result<[Comparison; 4]> {
        let path = scratch::directory().join(format!("rollover-{}", self.ticks));
        let recording =
            Recording::open(&path).map_err(|error| io::Error::other(format!("open: {error:?}")))?;
        let run = Run {
            identity: [1; 16],
            boot: 1,
            shared: Shared::new(),
        };
        let mut sealer = Sealer::start(
            &recording,
            run.clone(),
            InProcessBuild,
            &self.clock(0),
            &mut no_steps,
        )
        .map_err(|error| io::Error::other(format!("start: {error:?}")))?;
        let mut facts = [0; FACTS_BYTES_MAX];
        let length = facts_encode(&Facts::default(), &mut facts)?;
        let start = AppenderStart {
            retention_offset_ns: sealer.clock().offset_ns(),
            facts: &facts[..length],
        };
        let mut appender = Appender::new(&recording, run, &start)?;
        self.run_append(&mut appender)?;
        let now = self.clock(self.ticks);
        let end = self.start + u64::from(self.ticks);
        let mut reader = Reader::new();
        let open = compare(&mut reader, &path, end, self.probe)?;
        let repeated = compare(&mut reader, &path, end, self.probe)?;

        let mut published = 0;
        let mut observe = |step| {
            if step == Step::MinuteRenamed {
                published += 1;
            }
            Ok(())
        };
        sealer
            .pass(&now, &mut observe)
            .map_err(|_| io::Error::other("pass stopped"))?;
        appender.end();
        sealer
            .pass_last(&now, &mut observe)
            .map_err(|_| io::Error::other("last pass stopped"))?;
        if published != 2 {
            sealer.notices(|notice| eprintln!("{notice:?}"));
            return Err(io::Error::other(format!(
                "published {published} of 2 minutes"
            )));
        }
        let after_seal = compare(&mut reader, &path, end, self.probe)?;
        drop(reader);
        let reopened = compare(&mut Reader::new(), &path, end, self.probe)?;
        Ok([open, repeated, after_seal, reopened])
    }

    fn clock(&self, tick: u32) -> ClockReading {
        ClockReading {
            boot: 1,
            continuous_ns: (60 + u64::from(tick)) * SECOND_NS,
            wall_ns: (self.start + u64::from(tick)) * SECOND_NS,
        }
    }

    fn run_append(&self, appender: &mut Appender) -> io::Result<()> {
        let mut second = Second::new();
        for tick in 0..self.ticks {
            second.clear();
            let now = self.clock(tick);
            second.tick = Tick {
                tick: u64::from(tick),
                wall_ns: now.wall_ns,
                continuous_ns: now.continuous_ns,
                awake_ns: now.continuous_ns,
                elapsed_ns: (tick > 0).then_some(SECOND_NS),
                sources: SOURCE_SYSTEM,
            };
            let mut add = |name, value| {
                second.machine.push(MachineValue {
                    series: Series {
                        reading: code(name),
                        instance: 0,
                    },
                    value: i64::from(value),
                });
            };
            match self.probe.line {
                Line::OpenFiles => add("open_files", tick + 1 + 100 * (tick % 2)),
                Line::CpuBusy => {
                    let busy = if tick % 10 == 3 { 100 } else { tick + 1 };
                    add("cpu_user_ticks", busy);
                    add("cpu_system_ticks", 0);
                    add("cpu_nice_ticks", 0);
                    add("cpu_idle_ticks", 100 - busy);
                }
                _ => unreachable!("the fixture writes open file counts or CPU ticks"),
            }
            let outcome = appender.append(&second, |_| unreachable!("no processes"));
            if outcome != Outcome::Written {
                return Err(io::Error::other(format!("tick {tick}: {outcome:?}")));
            }
        }
        Ok(())
    }
}
