use super::*;
use crate::clock::Timebase;
use crate::cost::{Meter, Snapshot};
use crate::descriptors::replay as histories;
use crate::tracker::{EVENTS_PER_TICK_MAX, Tracker, tests::replay};
use input::{Input, Workload};
use model::programs::Program;
use recording_files::lifecycle::{Appender, Outcome, Run, Shared};
use std::path::Path;

mod input;
mod readback;

const TICKS: u64 = 62;
const SECOND_NS: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Descriptors {
    Off,
    Observe,
    Save,
}

#[test]
fn the_same_activity_survives_each_recording_mode() {
    // Replay a quiet interval and a burst that overflows the ordinary list.
    // Reopen each recording and check the same ticks on both sides of rollover.
    compare(Workload::Small);
}

#[test]
#[ignore = "run alone in release to measure process CPU including the workers"]
fn a_busy_minute_replays_all_three_burst_sizes() {
    // Run each writer combination against the same three consecutive bursts.
    // Reverse the order on the second pass to expose warm-up effects.
    compare(Workload::Busy);
}

fn compare(work: Workload) {
    use Descriptors::{Observe, Off, Save};
    let mut modes = [
        (Off, false),
        (Off, true),
        (Observe, false),
        (Observe, true),
        (Save, false),
        (Save, true),
    ];
    let passes = match work {
        Workload::Small => 1,
        Workload::Busy => 2,
    };
    for pass in 1..=passes {
        for (descriptors, journal) in modes {
            let name = format!("{work:?}-{pass}-{descriptors:?}-{journal}");
            let recording = trial(&name);
            let root = recording.path().parent().unwrap().to_owned();
            let mut pipeline = Pipeline::new(&recording, work, descriptors, journal);
            let mut positions = Vec::with_capacity(usize::try_from(TICKS).unwrap());
            let meter = Meter::default();
            let timebase = Timebase::read().unwrap();
            let before = Snapshot::take(&meter, timebase).unwrap();
            for tick in 1..=TICKS {
                positions.push(pipeline.append(work, tick));
            }
            let omitted = pipeline.finish();
            let cpu = Snapshot::take(&meter, timebase).unwrap().cpu_ns() - before.cpu_ns();
            drop(recording);

            let total = readback::check(&root, work, &positions, descriptors, journal, omitted);
            if matches!(work, Workload::Busy) {
                let persisted = if journal { total } else { total - omitted };
                println!(
                    "pass={pass} descriptors={descriptors:?} journal={journal} cpu_ns={cpu} \
                     ticks={TICKS} live={} events={total} prefix_omissions={omitted} \
                     persisted={persisted}",
                    work.live()
                );
            }
        }
        modes.reverse();
    }
}

struct Pipeline {
    tracker: Tracker,
    input: Input,
    fill: SecondFill,
    sample: Second,
    appender: Appender,
    last_part: Option<u32>,
    writer: Option<Writer>,
    histories: Option<histories::Histories>,
}

impl Pipeline {
    fn new(
        recording: &Arc<Recording>,
        work: Workload,
        descriptors: Descriptors,
        journal: bool,
    ) -> Self {
        let mut facts = [0; 64];
        let length = facts_encode(&Facts::default(), &mut facts).unwrap();
        let start = AppenderStart {
            facts: &facts[..length],
            retention_offset_ns: 0,
        };
        let run = Run {
            identity: [3; 16],
            boot: 1,
            shared: Shared::new(),
        };
        let appender = Appender::new(recording, run, &start).unwrap();
        let (capture, writer) = if journal {
            let (capture, blocks) = stream::journal();
            (
                Some(capture),
                Some(Writer::spawn(recording, &start, 12_000, program, blocks, None).unwrap()),
            )
        } else {
            (None, None)
        };
        let histories = (descriptors != Descriptors::Off).then(|| {
            histories::Histories::new(
                recording.path().parent().unwrap(),
                descriptors == Descriptors::Save,
            )
        });
        Self {
            tracker: replay::isolated(capture),
            input: Input::new(work),
            fill: SecondFill::with_room(
                Room {
                    cpus: 1,
                    coalitions: 1,
                    processes: 12_000,
                },
                0,
            ),
            sample: Second::new(),
            appender,
            last_part: None,
            writer,
            histories,
        }
    }

    fn append(&mut self, work: Workload, tick: u64) -> AppendPosition {
        let read = self.input.replay(work, tick, &mut self.tracker);
        let interval = self.tracker.end_interval().unwrap();
        let sample = &mut self.sample;
        sample.clear();
        let time = tick * SECOND_NS;
        sample.tick = Tick {
            tick,
            wall_ns: time,
            continuous_ns: time,
            awake_ns: time,
            elapsed_ns: (tick > 1).then_some(SECOND_NS),
            sources: 0,
        };
        self.fill
            .fill_processes(sample, &read, tick, &ProgramReference::number);
        assert_eq!(
            sample.events.len(),
            work.events(tick).min(EVENTS_PER_TICK_MAX)
        );
        if let Some(histories) = &mut self.histories {
            histories.observe(sample, work.live());
        }
        let prepared = self
            .writer
            .as_mut()
            .map(|writer| prepare(writer, &read, interval.unwrap(), self.last_part));
        // Keep the exit evidence for selection. Only the journal owns the
        // persisted events in this mode.
        let inline = prepared
            .as_ref()
            .map(|_| std::mem::take(&mut sample.events));
        assert_eq!(self.appender.append(sample, program), Outcome::Written);
        let position = self.appender.position(tick);
        self.last_part = position.part;
        if let Some(events) = inline {
            sample.events = events;
        }
        if let Some(histories) = &mut self.histories {
            histories.confirm(position, sample);
        }
        if let Some(mut prepared) = prepared {
            prepared.sweep.boundary = Some(Boundary {
                sample: None,
                position,
                interval: prepared.interval,
                tick: sample.tick,
            });
            let writer = self.writer.as_ref().unwrap();
            writer.send(prepared.sweep).unwrap();
            wait_for_tick(writer, tick).unwrap();
        }
        position
    }

    fn finish(mut self) -> u64 {
        self.appender.end();
        if let Some(writer) = self.writer {
            writer.finish().unwrap();
        }
        if let Some(histories) = self.histories {
            histories.finish();
        }
        let counts = self.tracker.counts();
        counts.dropped_starts + counts.dropped_execs + counts.dropped_exits
    }
}

fn prepare(
    writer: &mut Writer,
    read: &ProcessesRead<'_>,
    interval: Interval,
    last_part: Option<u32>,
) -> Prepared {
    writer.reserve(&interval, last_part).unwrap();
    let swept = [(read.swept[0].last_pid, interval.through)];
    let sweep = writer
        .pool
        .capture(
            read.processes,
            read.identities,
            read.listing,
            &swept,
            &interval,
        )
        .unwrap();
    Prepared {
        sweep,
        interval,
        sample: None,
    }
}

fn program(number: u32) -> Program<'static> {
    assert_eq!(number, 0);
    Program {
        executable_name: b"fixture",
        app_path: None,
    }
}
