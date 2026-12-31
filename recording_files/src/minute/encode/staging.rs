//! What a seal's passes keep of a minute's rows: which second each owner has a row in, what each
//! row withholds, the events, the whole-Mac values, and as many columns of readings as the
//! staging holds at once (docs/recording-format.md, How a seal transposes).
use std::io;
use std::ops::Range;

use super::passes::MinuteRows;
use crate::Refusal;
use crate::apps::AppGrouping;
use crate::bounds::{MACHINE_SERIES_MAX, SECOND_EVENTS_MAX, SECONDS_MAX};
use crate::convert::{u16_from_usize, u32_from_usize, usize_from_u32};
use crate::exit::ExitEvidence;
use crate::minute::events::ProcessEvent;
use crate::minute::machine::MachineStaged;
use crate::minute::status::RowStatus;
use crate::minute::{RowKind, coalition_add, ids, member_add};
use crate::open_file::{DecodedCoalition, DecodedEvent, DecodedProcess, Rows, Visit};
use crate::second::{
    Absence, COALITION_FOOTPRINT_BYTES, COALITION_READINGS, MachineValue, PROCESS_READINGS, Series,
    Tick,
};
use crate::summary::{AppSecond, MEASURES};

/// The values a seal stages in one pass for the columns of readings: 4 MiB, so a minute of the
/// most rows a file holds, 131,072, stages four readings a pass. Each pass costs a read of the
/// open file, and each value staged a page the process keeps touched.
pub(super) const STAGED_VALUES_MAX: usize = 1 << 19;

/// The rows of one kind, process or coalition, by owner: each owner's bitmap of the seconds it
/// has a row in, and where its rows start in the owner order, with one more for the end.
pub(super) struct Owners {
    pub(super) presence: Rows<u128>,
    starts: Vec<u32>,
}

impl Owners {
    pub(super) fn with_room(presence: Rows<u128>) -> Self {
        let owners_max = presence.capacity();
        Self {
            presence,
            starts: Vec::with_capacity(owners_max.strict_add(1)),
        }
    }

    pub(super) fn clear(&mut self, owners: usize) {
        self.presence.clear();
        self.presence.resize(owners, 0);
        self.starts.clear();
    }

    /// Counts `owner`'s row of `second`, or refuses an owner the tables do not name.
    fn row_add(&mut self, owner: u32, second: usize) -> Result<(), Refusal> {
        let bit = 1_u128.strict_shl(u32_from_usize(second));
        let presence = self
            .presence
            .get_mut(usize_from_u32(owner))
            .ok_or(Refusal)?;
        *presence |= bit;
        Ok(())
    }

    /// Numbers each owner's rows from where the owner before it ends.
    pub(super) fn starts_count(&mut self) {
        let mut start = 0_u32;
        self.starts.push(0);
        for &bitmap in &self.presence {
            start = start.strict_add(bitmap.count_ones());
            self.starts.push(start);
        }
    }

    /// The rows the census counted, which `starts_count` numbered.
    pub(super) fn rows(&self) -> usize {
        let Some(&end) = self.starts.last() else {
            unreachable!("the census numbers the rows before any pass places one");
        };
        usize_from_u32(end)
    }

    /// The place of `owner`'s row of `second` in the owner order, or a refusal where the census
    /// counted no such row.
    pub(super) fn place(&self, owner: u32, second: usize) -> Result<usize, Refusal> {
        let owner = usize_from_u32(owner);
        let bit = 1_u128.strict_shl(u32_from_usize(second));
        let presence = *self.presence.get(owner).ok_or(Refusal)?;
        if presence & bit == 0 {
            return Err(Refusal);
        }
        let before = presence & bit.strict_sub(1);
        Ok(usize_from_u32(
            self.starts[owner].strict_add(before.count_ones()),
        ))
    }

    /// The places of `owner`'s rows.
    pub(super) fn places(&self, owner: usize) -> Range<usize> {
        usize_from_u32(self.starts[owner])..usize_from_u32(self.starts[owner.strict_add(1)])
    }
}

/// The exits whose evidence a seal keeps from its first pass, and the most of one second. A minute
/// holds fewer below some 345 exits a second, and one of more is read again for them.
pub(super) const EXITS_STAGED_MAX: usize = SECOND_EVENTS_MAX;

/// The evidence of an exit in the second numbered `second`, `place` events into it, of the process
/// at `process` in the order the file stores processes in.
#[derive(Clone, Copy)]
pub(super) struct ExitStaged {
    pub(super) second: u16,
    pub(super) place: u16,
    pub(super) process: u32,
    pub(super) evidence: ExitEvidence,
}

const _: () = assert!(SECOND_EVENTS_MAX < 1 << u16::BITS);

impl ExitStaged {
    /// Sorts exits into the order the file stores them in.
    pub(super) fn key(&self) -> (u16, u32, u16) {
        (self.second, self.process, self.place)
    }
}

/// What the first pass counted that the columns a file takes depend on.
#[derive(Clone, Copy, Default)]
pub(super) struct Counted {
    /// How many of the events hold evidence of an exit.
    pub(super) exits: usize,
    /// Whether the minute was recorded by a version that reads the memory of coalitions, which
    /// gives one it could not read a reason of its own.
    pub(super) footprints: bool,
}

/// The first pass's visitor: each process's and coalition's seconds, the whole-Mac series and the
/// events.
pub(super) struct Census<'pass> {
    pub(super) second: Option<usize>,
    /// Each process's place in the order the file stores processes in.
    pub(super) places: &'pass [u32],
    pub(super) series: &'pass mut Vec<Series>,
    pub(super) processes: &'pass mut Owners,
    pub(super) coalitions: &'pass mut Owners,
    pub(super) events: &'pass mut Rows<ProcessEvent>,
    /// The number of the first event of each second, and how many it holds.
    pub(super) numbers: &'pass mut Vec<(u64, u32)>,
    /// The evidence of the minute's exits, or of its first ones where it holds more than fit.
    pub(super) exits: &'pass mut Vec<ExitStaged>,
    pub(super) counted: Counted,
    /// Why the list of events took no more of them.
    pub(super) failed: Option<io::Error>,
}

impl Visit for Census<'_> {
    fn second(&mut self, _tick: Tick) -> Result<(), Refusal> {
        self.second = Some(second_next(self.second));
        self.numbers.push((0, 0));
        Ok(())
    }

    fn machine(&mut self, value: MachineValue) -> Result<(), Refusal> {
        // The list holds a file's series and a second's values, which a read checks as the
        // second ends, so only a file that changed since that read fills it.
        if self.series.len() == self.series.capacity() {
            return Err(Refusal);
        }
        self.series.push(value.series);
        Ok(())
    }

    fn process_row(&mut self, row: &DecodedProcess) -> Result<(), Refusal> {
        let process = place_of(self.places, row.process)?;
        self.processes.row_add(process, second_of(self.second))
    }

    fn coalition_row(&mut self, row: &DecodedCoalition) -> Result<(), Refusal> {
        let absence = row.usage.absences[COALITION_FOOTPRINT_BYTES];
        self.counted.footprints |= absence != Some(Absence::NoBaseline);
        self.coalitions
            .row_add(row.coalition, second_of(self.second))
    }

    fn event(&mut self, event: &DecodedEvent) -> Result<(), Refusal> {
        if self.events.len() == self.events.capacity() {
            return Err(Refusal);
        }
        let place = u32_from_usize(self.events.len());
        if let Err(error) = self.events.prepare(self.events.len().strict_add(1)) {
            self.failed = Some(error);
            return Err(Refusal);
        }
        let process = place_of(self.places, event.process)?;
        let second = u16_from_usize(second_of(self.second));
        self.events.push(ProcessEvent {
            process,
            place,
            second,
            kind: event.kind,
            noticed: event.noticed,
            coalition: event.coalition,
        });
        let Some((first, count)) = self.numbers.last_mut() else {
            unreachable!("a pass hands out an event only inside a second");
        };
        if let Some(evidence) = event.exit {
            self.counted.exits = self.counted.exits.strict_add(1);
            if self.exits.len() < EXITS_STAGED_MAX {
                self.exits.push(ExitStaged {
                    second,
                    place: u16_from_usize(usize_from_u32(*count)),
                    process,
                    evidence,
                });
            }
        }
        *first = if *count == 0 {
            event.number
        } else {
            event.number.min(*first)
        };
        *count = count.strict_add(1);
        Ok(())
    }

    fn second_end(&mut self) -> Result<(), Refusal> {
        self.series.sort_unstable();
        self.series.dedup();
        if self.series.len() > MACHINE_SERIES_MAX {
            return Err(Refusal);
        }
        Ok(())
    }
}

/// The second a pass is in once the next opens, from `second`, the one it was in, or none.
pub(super) fn second_next(second: Option<usize>) -> usize {
    second.map_or(0, |second| second.strict_add(1))
}

/// The second a pass is in, which a row comes only after.
pub(super) fn second_of(second: Option<usize>) -> usize {
    match second {
        Some(second) => second,
        None => unreachable!("a pass hands out a row only inside a second"),
    }
}

/// The place of process `process` of the tables in the order the file stores processes in, or a
/// refusal of one the tables do not name.
pub(super) fn place_of(places: &[u32], process: u32) -> Result<u32, Refusal> {
    places.get(usize_from_u32(process)).copied().ok_or(Refusal)
}

/// The values of one column of readings, or of as much of one as the staging holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Item {
    /// The sums of a measure of the process groups named, each group's seconds together.
    Sums {
        measure: usize,
        groups: Range<usize>,
    },
    /// A reading of every process row, in the order the file stores the rows.
    Process(usize),
    Coalition(usize),
}

/// The rows whose columns a seal stages: how many there are of each kind.
#[derive(Clone, Copy)]
pub(super) struct ItemRows {
    pub(super) groups: usize,
    pub(super) seconds: usize,
    pub(super) processes: usize,
    pub(super) coalitions: usize,
}

impl ItemRows {
    /// The process groups one item's sums cover: as many as the whole staging holds.
    pub(super) fn chunk(self) -> usize {
        STAGED_VALUES_MAX.strict_div(self.seconds) // floors
    }

    fn chunks(self) -> usize {
        self.groups.div_ceil(self.chunk())
    }

    fn count(self) -> usize {
        MEASURES
            .len()
            .strict_mul(self.chunks())
            .strict_add(PROCESS_READINGS + COALITION_READINGS)
    }

    /// The item of number `index`, in the order the file holds their columns.
    fn item(self, index: usize) -> Item {
        let sums = MEASURES.len().strict_mul(self.chunks());
        if index < sums {
            let start = index.strict_rem(self.chunks()).strict_mul(self.chunk());
            return Item::Sums {
                measure: index.strict_div(self.chunks()),
                groups: start..self.groups.min(start.strict_add(self.chunk())),
            };
        }
        let place = index.strict_sub(sums);
        let mut processes = ids::readings_in_order(RowKind::Process).map(Item::Process);
        let coalitions = ids::readings_in_order(RowKind::Coalition).map(Item::Coalition);
        let Some(item) = processes.by_ref().chain(coalitions).nth(place) else {
            unreachable!("a seal counts the readings of a row as it goes over them");
        };
        item
    }

    /// How many values `item` holds.
    fn values(self, item: &Item) -> usize {
        match item {
            Item::Sums { groups, .. } => groups.len().strict_mul(self.seconds),
            Item::Process(_) => self.processes,
            Item::Coalition(_) => self.coalitions,
        }
    }
}

/// The staging of the columns of readings: the items a pass staged, one after another, and what
/// the next passes place their rows by.
pub(super) struct Staging<'seal, Passes: MinuteRows> {
    pub(super) passes: &'seal mut Passes,
    pub(super) rows: ItemRows,
    pub(super) values: &'seal mut Vec<i64>,
    /// The items staged, by number.
    pub(super) staged: Range<usize>,
    pub(super) places: &'seal [u32],
    pub(super) grouping: &'seal AppGrouping,
    pub(super) processes: &'seal Owners,
    pub(super) coalitions: &'seal Owners,
}

impl<Passes: MinuteRows> Staging<'_, Passes> {
    /// The values of `item`, staged by a pass of it and as many items after it as fit where no
    /// pass before staged it.
    pub(super) fn values(&mut self, item: &Item) -> io::Result<&[i64]> {
        let index = (0..self.rows.count()).find(|&index| self.rows.item(index) == *item);
        let Some(index) = index else {
            unreachable!("a seal asks only for items of the minute");
        };
        if !self.staged.contains(&index) {
            self.stage(index, None)?;
        }
        let start = (self.staged.start..index)
            .map(|before| self.rows.values(&self.rows.item(before)))
            .sum::<usize>();
        let end = start.strict_add(self.rows.values(item));
        Ok(&self.values[start..end])
    }

    /// Stages the items from number `first` on that fit, and, on the pass that gives them, what
    /// `once` keeps of every row.
    pub(super) fn stage(&mut self, first: usize, once: Option<Once<'_>>) -> io::Result<()> {
        let mut staged = Staged {
            sums: [const { None }; MEASURES.len()],
            processes: [None; PROCESS_READINGS],
            coalitions: [None; COALITION_READINGS],
        };
        let mut end = first;
        let mut room = 0_usize;
        for index in first..self.rows.count() {
            let item = self.rows.item(index);
            let after = room.strict_add(self.rows.values(&item));
            if after > STAGED_VALUES_MAX {
                break;
            }
            match item {
                Item::Sums { measure, groups } => {
                    // A second part of one measure waits for a pass of its own, which only a
                    // minute of more groups than one part holds needs.
                    if staged.sums[measure].is_some() {
                        break;
                    }
                    staged.sums[measure] = Some((groups, room));
                }
                Item::Process(reading) => staged.processes[reading] = Some(room),
                Item::Coalition(reading) => staged.coalitions[reading] = Some(room),
            }
            room = after;
            end = index.strict_add(1);
        }
        assert!(end > first, "every item fits the staging alone");
        self.values.clear();
        self.values.resize(room, 0);
        self.staged = first..end;
        self.passes.pass(&mut Stage {
            second: None,
            seconds: self.rows.seconds,
            staged: &staged,
            once,
            places: self.places,
            grouping: self.grouping,
            processes: self.processes,
            coalitions: self.coalitions,
            values: self.values,
        })
    }
}

/// Where a pass stages each item it stages, by measure and by reading.
struct Staged {
    sums: [Option<(Range<usize>, usize)>; MEASURES.len()],
    processes: [Option<usize>; PROCESS_READINGS],
    coalitions: [Option<usize>; COALITION_READINGS],
}

/// What one pass keeps for every pass after it: every whole-Mac value and what each row withholds.
pub(super) struct Once<'pass> {
    pub(super) series: &'pass [Series],
    pub(super) machine: &'pass mut Vec<MachineStaged>,
    pub(super) process_statuses: &'pass mut [RowStatus],
    pub(super) coalition_statuses: &'pass mut [RowStatus],
}

/// A staging pass's visitor.
struct Stage<'pass> {
    second: Option<usize>,
    seconds: usize,
    staged: &'pass Staged,
    once: Option<Once<'pass>>,
    places: &'pass [u32],
    grouping: &'pass AppGrouping,
    processes: &'pass Owners,
    coalitions: &'pass Owners,
    values: &'pass mut [i64],
}

impl Stage<'_> {
    /// Adds what a member of group `group` read this second to each measure staged of the group.
    fn sums_add(
        &mut self,
        group: u32,
        add: impl Fn(&mut AppSecond, usize) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let group = usize_from_u32(group);
        for (measure, staged) in self.staged.sums.iter().enumerate() {
            let Some((groups, start)) = staged else {
                continue;
            };
            if !groups.contains(&group) {
                continue;
            }
            let mut member = AppSecond::default();
            add(&mut member, measure)?;
            let row = group.strict_sub(groups.start).strict_mul(self.seconds);
            let at = start.strict_add(row).strict_add(second_of(self.second));
            let sum = &mut self.values[at];
            *sum = sum.checked_add(member.known_sum).ok_or(Refusal)?;
        }
        Ok(())
    }
}

impl Visit for Stage<'_> {
    fn second(&mut self, _tick: Tick) -> Result<(), Refusal> {
        self.second = Some(second_next(self.second));
        assert!(second_of(self.second) < SECONDS_MAX);
        Ok(())
    }

    fn machine(&mut self, value: MachineValue) -> Result<(), Refusal> {
        let Some(Once {
            series, machine, ..
        }) = &mut self.once
        else {
            return Ok(());
        };
        // The census listed every series of the minute, and a file holds at most the values
        // the staging does, so a pass that meets another series or more values read a file
        // that changed since.
        let index = series.binary_search(&value.series).map_err(|_| Refusal)?;
        if machine.len() == machine.capacity() {
            return Err(Refusal);
        }
        let place = machine.len();
        machine.push(MachineStaged::new(
            (index, place, second_of(self.second)),
            value.value,
        ));
        Ok(())
    }

    fn process_row(&mut self, row: &DecodedProcess) -> Result<(), Refusal> {
        // A row the census did not count means the file changed since, which fails the seal.
        let process = place_of(self.places, row.process)?;
        let place = self.processes.place(process, second_of(self.second))?;
        let group = self.grouping.process_group[usize_from_u32(row.process)];
        self.sums_add(group, |second, measure| {
            member_add(second, &row.usage, row.attribution, MEASURES[measure])
        })?;
        for (staged, &value) in self.staged.processes.iter().zip(&row.usage.values) {
            if let Some(start) = staged {
                self.values[start.strict_add(place)] = value;
            }
        }
        if let Some(once) = &mut self.once {
            once.process_statuses[place] = RowStatus::of(&row.usage, row.attribution)?;
        }
        Ok(())
    }

    fn coalition_row(&mut self, row: &DecodedCoalition) -> Result<(), Refusal> {
        let place = self
            .coalitions
            .place(row.coalition, second_of(self.second))?;
        if let Some(group) = self.grouping.coalition_group[usize_from_u32(row.coalition)] {
            self.sums_add(group, |second, measure| {
                coalition_add(second, &row.usage, &MEASURES[measure])
            })?;
        }
        for (staged, &value) in self.staged.coalitions.iter().zip(&row.usage.values) {
            if let Some(start) = staged {
                self.values[start.strict_add(place)] = value;
            }
        }
        if let Some(once) = &mut self.once {
            once.coalition_statuses[place] = RowStatus::of_coalition(&row.usage)?;
        }
        Ok(())
    }
}
