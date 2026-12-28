//! A view over one conversion. The observation clocks date the batch. They cannot
//! date an exec, or replace a missing native start or exit clock.
use std::num::NonZeroU64;

use recording_files::lifecycle::AppendPosition;
use recording_files::second::{EventKind, Second, Tick};

use super::{EventCreation, EventIdentity, IdentityObservation, SecondFill, known, u32_of};
use crate::collector::Collector;
use crate::programs::Parent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Sweep(u32),
    Start(u64),
    Exec(u64),
    Exit(u64),
}

/// An exec changes the image alone. A missing start is distinct from a measured zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lifetime {
    pub boot: u128,
    pub unique_id: NonZeroU64,
    pub pid: i32,
    pub start_awake_ns: Option<u64>,
}

/// Inclusive bounds on observations of this name, never an inferred exec time.
/// The number refers to the current run dictionary until the next fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image {
    pub pid_version: i32,
    pub program: u32,
    pub first_tick: u64,
    pub last_tick: u64,
}

impl Image {
    pub(super) fn at(pid_version: i32, program: u32, tick: u64) -> Self {
        Self {
            pid_version,
            program,
            first_tick: tick,
            last_tick: tick,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub position: AppendPosition,
    pub source: Source,
    pub observed: Tick,
    pub pid: i32,
    pub lifetime: Option<Lifetime>,
    pub parent: Option<Parent>,
    pub version: Option<i32>,
    pub image: Option<Image>,
    pub exit_awake_ns: Option<u64>,
}

impl SecondFill {
    /// Finish the current conversion with the actual outcome of its append.
    pub fn locate(&mut self, position: AppendPosition) {
        if let Some(previous) = self.position {
            assert_eq!(previous.boot, position.boot);
            assert_eq!(previous.run, position.run);
            assert!(previous.tick < position.tick);
        }
        self.position = Some(position);
    }

    /// The current sweep, including refusals, followed by the drained notices.
    pub fn observations<'a>(
        &'a self,
        second: &'a Second,
        collector: &'a Collector,
    ) -> impl Iterator<Item = Observation> + 'a {
        self.evidence(
            second,
            collector.identities.observations(),
            collector.identities.parents(),
            collector.event_identities(),
        )
    }

    pub(crate) fn evidence<'a>(
        &'a self,
        second: &'a Second,
        sweep: &'a [IdentityObservation],
        parents: &'a [Option<Parent>],
        events: &'a [EventIdentity],
    ) -> impl Iterator<Item = Observation> + 'a {
        let Some(position) = self.position else {
            unreachable!("the append locates the tick before inspection");
        };
        let observed = second.tick;
        assert_eq!(position.tick, observed.tick);
        assert_eq!(sweep.len(), parents.len());
        assert_eq!(events.len(), second.events.len());
        let live = sweep
            .iter()
            .zip(parents)
            .enumerate()
            .map(move |(row, (read, parent))| {
                let item =
                    Observation::new(position, observed, Source::Sweep(u32_of(row)), read.pid);
                self.evidence_live(item, read, *parent)
            });
        let mut exits = self.exit_cpu.iter();
        live.chain(
            second
                .events
                .iter()
                .zip(events)
                .map(move |(event, witness)| {
                    let id = event.identity;
                    assert_eq!(id.pid, witness.pid);
                    let source = match event.kind {
                        EventKind::Start { .. } => Source::Start(event.number),
                        EventKind::Exec => Source::Exec(event.number),
                        EventKind::Exit(_) => Source::Exit(event.number),
                    };
                    let mut item = Observation::new(position, observed, source, id.pid);
                    match witness.creation {
                        EventCreation::Exit(_) => {
                            let Some(exit) = exits.next() else {
                                unreachable!("each exit has evidence")
                            };
                            assert_eq!(exit.event_number, event.number);
                            item.exited(exit);
                        }
                        EventCreation::Program(_, parent) => {
                            let start = self.processes.live_start(&id, position.tick);
                            item.identify(id.unique_id, id.pid_version, start, parent);
                            item.measured(known(event.program), position.tick);
                        }
                        EventCreation::NotApplicable => {}
                    }
                    item
                }),
        )
    }

    fn evidence_live(
        &self,
        mut item: Observation,
        read: &IdentityObservation,
        parent: Option<Parent>,
    ) -> Observation {
        let Some(id) = read.creation().filter(|id| id.unique_id != 0) else {
            return item;
        };
        let tables = &self.processes;
        let tick = item.position.tick;
        let entry = tables.slots[tables.slot_of(read.pid)]
            .checked_sub(1)
            .map(crate::usize_from_u32);
        let start = entry
            .filter(|&index| {
                tables.read_at[index] == tick + 1 && tables.unique_ids[index] == id.unique_id
            })
            .map(|index| tables.starts[index]);
        item.identify(id.unique_id, id.pid_version, start, parent);
        if let Some(program) = read.program().map(|program| program.number()) {
            let retained = |index| {
                tables
                    .image(index, *id)
                    .filter(|image| image.last_tick == tick)
                    .or_else(|| tables.swept_image(index, *id))
            };
            item.image = Some(
                entry
                    .and_then(retained)
                    .filter(|image| image.program == program)
                    .unwrap_or(Image::at(id.pid_version, program, tick)),
            );
        }
        item
    }
}

impl Observation {
    fn new(position: AppendPosition, observed: Tick, source: Source, pid: i32) -> Self {
        Self {
            position,
            source,
            observed,
            pid,
            lifetime: None,
            parent: None,
            version: None,
            image: None,
            exit_awake_ns: None,
        }
    }

    fn identify(
        &mut self,
        unique_id: u64,
        version: i32,
        start: Option<u64>,
        parent: Option<Parent>,
    ) {
        if let Some(unique_id) = NonZeroU64::new(unique_id) {
            self.identify_lifetime(unique_id, start);
            self.version = Some(version);
            self.parent = parent;
        }
    }

    fn identify_lifetime(&mut self, unique_id: NonZeroU64, start_awake_ns: Option<u64>) {
        self.lifetime = Some(Lifetime {
            boot: self.position.boot,
            unique_id,
            pid: self.pid,
            start_awake_ns,
        });
    }

    fn measured(&mut self, program: Option<u32>, tick: u64) {
        if let Some((pid_version, program)) = self.version.zip(program) {
            self.image = Some(Image::at(pid_version, program, tick));
        }
    }

    fn exited(&mut self, exit: &super::ExitCPU) {
        let Some(unique_id) = exit.source.watched_lifetime() else {
            return;
        };
        let start = exit.cpu().ok().and_then(|cpu| cpu.start_awake_ns.ok());
        self.identify_lifetime(unique_id, start);
        if let Ok(id) = exit.source.watched_creation() {
            self.version = Some(id.pid_version);
            self.parent = exit.source.parent;
            self.exit_awake_ns = exit.source.exit_awake_ns.ok();
            self.image = exit.image.ok();
        }
    }
}
