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

use super::{Comparison, compare};

const START: u64 = 1_800_000_020;
const TICKS: u32 = 44;
const SECOND_NS: u64 = 1_000_000_000;
const _: () = assert!(START % 60 == 20);

pub(super) fn run() -> io::Result<[Comparison; 2]> {
    let path = scratch::directory().join("rollover");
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
        &clock(0),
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
    run_append(&mut appender)?;
    let now = clock(TICKS);
    let end = START + u64::from(TICKS);
    let open = compare(&path, end)?;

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
    Ok([open, compare(&path, end)?])
}

fn clock(tick: u32) -> ClockReading {
    ClockReading {
        boot: 1,
        continuous_ns: (60 + u64::from(tick)) * SECOND_NS,
        wall_ns: (START + u64::from(tick)) * SECOND_NS,
    }
}

fn run_append(appender: &mut Appender) -> io::Result<()> {
    let mut second = Second::new();
    for tick in 0..TICKS {
        second.clear();
        let now = clock(tick);
        second.tick = Tick {
            tick: u64::from(tick),
            wall_ns: now.wall_ns,
            continuous_ns: now.continuous_ns,
            awake_ns: now.continuous_ns,
            elapsed_ns: (tick > 0).then_some(SECOND_NS),
            sources: SOURCE_SYSTEM,
        };
        second.machine.push(MachineValue {
            series: Series {
                reading: code("open_files"),
                instance: 0,
            },
            value: i64::from(tick + 1 + 100 * (tick % 2)),
        });
        let outcome = appender.append(&second, |_| unreachable!("no processes"));
        if outcome != Outcome::Written {
            return Err(io::Error::other(format!("tick {tick}: {outcome:?}")));
        }
    }
    Ok(())
}
