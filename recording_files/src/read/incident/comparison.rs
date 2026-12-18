//! Exact process samples at two named ticks and events observed between them.
use std::path::Path;

use super::search::{Group, Member};
use super::{
    AppKey, Attribution, DecodedFile, KeyKind, OpenFileReader, Parts, Place, Previous, ReadError,
    ReadingName, Refusal, SYSTEM_NS, Tick, USER_NS, f64_from_u64, program_of, stamp_of,
    usize_from_u32,
};
use crate::bounds::SECOND_PROCESSES_MAX;
use crate::machine::code;
use crate::second::{DISK_WRITTEN_BYTES, FOOTPRINT_BYTES};

#[derive(Clone, Debug, PartialEq)]
pub struct Comparison {
    pub first: Place,
    pub last: Place,
    pub before: Vec<Sample>,
    pub after: Vec<Sample>,
    pub starts: Vec<Change>,
    pub exits: Vec<Change>,
    /// Event coverage was unknown or partial. The samples still name both exact ticks.
    pub incomplete: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub member: Member,
    /// Percent of one core.
    pub cpu: Option<f64>,
    /// Bytes at this tick.
    pub footprint: Option<u64>,
    /// Disk bytes written per second.
    pub writes: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The tick which observed this event, possibly after the process exited.
    pub second: u64,
    pub pid: i32,
    pub executable: Option<Vec<u8>>,
}

// A single long executable path can occur on every row of a tick. Count
// the copies as well as bounding the number of rows.
const NAMES_BYTES_MAX: usize = 8 * 1_024 * 1_024;
const CHANGES_MAX: usize = 50;
const EVENTS_SECONDS_MAX: u64 = 60;
const _: () = assert!(
    2 * (NAMES_BYTES_MAX
        + SECOND_PROCESSES_MAX * size_of::<Sample>()
        + CHANGES_MAX * (size_of::<Change>() + super::NAME_BYTES_MAX))
        <= 32 * 1_024 * 1_024
);

struct Snapshot {
    place: Place,
    tick: Tick,
    samples: Vec<Sample>,
}

/// Read both ticks from one stable listing, discarding the result on cancellation.
/// Within one run and up to a minute apart, include the first 50 starts and
/// exits after the first tick through the last. Longer reads only decode the
/// endpoint parts and their predecessors.
///
/// # Errors
///
/// Refuses missing, reversed or cross-boot ticks, spans over one hour inclusive,
/// excessive name storage, and recordings which cannot be read consistently.
pub fn compare(
    path: &Path,
    before: ReadingName,
    after: ReadingName,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Option<Comparison>, ReadError> {
    if cancelled() {
        return Ok(None);
    }

    let seconds = before.wall_second..after.wall_second.checked_add(1).ok_or(Refusal)?;
    Parts::scan(path, &seconds, None, |parts| {
        compare_parts(path, parts, &before, &after, &mut cancelled)
    })
}

fn compare_parts(
    path: &Path,
    parts: &Parts,
    before: &ReadingName,
    after: &ReadingName,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<Option<Comparison>, ReadError> {
    let mut reader = OpenFileReader::new();
    let mut file = DecodedFile::for_detail();
    let mut previous = Baseline::default();
    let mut first: Option<Snapshot> = None;
    let mut last: Option<Snapshot> = None;
    let include = before.run == after.run
        && after.wall_second.strict_sub(before.wall_second) <= EVENTS_SECONDS_MAX;
    let mut events = Events::new(include);
    for part in 0..parts.len() {
        if cancelled() {
            return Ok(None);
        }

        if !compare_includes(parts.identity(part), before, after, include) {
            continue;
        }

        parts.decode(path, part, &mut reader, &mut file)?;
        let tables = &file.tables;
        for (index, tick) in tables.ticks.iter().enumerate() {
            if cancelled() {
                return Ok(None);
            }

            if stamp_of(tables.retention_offset_ns, tick.continuous_ns) < parts.kept_from() {
                continue;
            }

            let place = super::place_of(tables, tick);
            if include
                && last.is_none()
                && let Some(start) = &first
            {
                events.observe(&file, index, start, &place)?;
            }
            let target = match place.name() {
                name if name == *before => &mut first,
                name if name == *after => &mut last,
                _ => continue,
            };
            if target.is_some() {
                return Err(ReadError::Refused);
            }

            if let Some(prior) = index.checked_sub(1) {
                previous.remember(&file, prior)?;
            }
            *target = Some(Snapshot::read(&file, index, &place, &previous)?);
        }
        if (first.is_none() || last.is_none())
            && let Some(prior) = file.seconds.len().checked_sub(1)
        {
            previous.remember(&file, prior)?;
        }
    }

    if cancelled() {
        return Ok(None);
    }

    Comparison::new(first.ok_or(Refusal)?, last.ok_or(Refusal)?, events).map(Some)
}

fn compare_includes(
    (run, part): ([u8; 16], u32),
    before: &ReadingName,
    after: &ReadingName,
    events: bool,
) -> bool {
    let near = |name: &ReadingName| {
        run == name.run && (name.part.saturating_sub(1)..=name.part).contains(&part)
    };
    near(before)
        || near(after)
        || events && run == before.run && (before.part..=after.part).contains(&part)
}

impl Comparison {
    fn new(first: Snapshot, last: Snapshot, events: Events) -> Result<Self, ReadError> {
        if first.place.boot == 0
            || first.place.boot != last.place.boot
            || first.tick.continuous_ns >= last.tick.continuous_ns
            || first.place.run == last.place.run
                && (first.tick.tick >= last.tick.tick || first.place.part > last.place.part)
        {
            return Err(ReadError::Refused);
        }

        Ok(Self {
            first: first.place,
            last: last.place,
            before: first.samples,
            after: last.samples,
            starts: events.starts,
            exits: events.exits,
            incomplete: events.incomplete,
        })
    }
}

struct Events {
    starts: Vec<Change>,
    exits: Vec<Change>,
    previous: Option<Tick>,
    incomplete: bool,
}

impl Events {
    fn new(include: bool) -> Self {
        Self {
            starts: Vec::with_capacity(CHANGES_MAX),
            exits: Vec::with_capacity(CHANGES_MAX),
            previous: None,
            incomplete: !include,
        }
    }

    fn observe(
        &mut self,
        file: &DecodedFile,
        index: usize,
        first: &Snapshot,
        place: &Place,
    ) -> Result<(), Refusal> {
        let tick = &file.tables.ticks[index];
        let prior = self.previous.as_ref().unwrap_or(&first.tick);
        if first.place.boot != place.boot
            || prior.tick >= tick.tick
            || prior.continuous_ns >= tick.continuous_ns
        {
            return Err(Refusal);
        }

        let second = &file.seconds[index];
        // The sealed process decoder omits machine counts. Only positive
        // evidence of zero drops can establish coverage.
        let measured = |reading| {
            second.machine.clone().any(|offset| {
                let count = &file.machine[usize_from_u32(offset)];
                count.series.reading == reading && count.series.instance == 0 && count.value == 0
            })
        };
        self.incomplete |= !super::lifetime::adjacent(prior, tick)
            || !measured(code("dropped_starts"))
            || !measured(code("dropped_exits"));
        self.previous = Some(*tick);

        for offset in second.events.clone() {
            let event = &file.events[usize_from_u32(offset)];
            let changes = match event.kind {
                1 => &mut self.starts,
                3 => &mut self.exits,
                _ => continue,
            };
            if changes.len() == CHANGES_MAX {
                self.incomplete = true;
                continue;
            }

            let tables = &file.tables;
            let process = &tables.processes[usize_from_u32(event.process)];
            let executable = process.program.map(|program| {
                let entry = &tables.programs[usize_from_u32(program)];
                program_of(&tables.program_text, entry)
                    .executable_name
                    .to_vec()
            });
            changes.push(Change {
                second: place.name().wall_second,
                pid: process.identity.pid,
                executable,
            });
        }

        Ok(())
    }
}

// Program numbers are local to one file. Keep its bounded dictionary until
// the first tick of the next file can verify the App and executable names.
#[derive(Default)]
struct Baseline {
    rows: Previous,
    programs: Vec<Group>,
}

impl Baseline {
    fn remember(&mut self, file: &DecodedFile, index: usize) -> Result<(), Refusal> {
        let mut remaining = NAMES_BYTES_MAX;
        self.programs.clear();
        for program in 0..super::u32_from_usize(file.tables.programs.len()) {
            self.programs
                .push(read_group(file, Some(program), &mut remaining)?);
        }

        self.rows.remember_matching(file, index, |_| true);
        Ok(())
    }
}

impl Snapshot {
    fn read(
        file: &DecodedFile,
        index: usize,
        place: &Place,
        previous: &Baseline,
    ) -> Result<Self, Refusal> {
        let tables = &file.tables;
        let tick = &tables.ticks[index];
        let rows = &file.seconds[index].processes;
        if rows.len() > SECOND_PROCESSES_MAX {
            return Err(Refusal);
        }

        let mut samples = Vec::with_capacity(rows.len());
        let mut remaining = NAMES_BYTES_MAX;
        for row in rows.clone() {
            let sample = &file.process_rows[usize_from_u32(row)];
            let process = &tables.processes[usize_from_u32(sample.process)];
            let group = read_group(file, process.program, &mut remaining)?;
            let identity = process.identity;
            let invalid = previous
                .rows
                .invalid_changes(place, tick, &identity, |program| {
                    previous.programs.get(usize_from_u32(program)) == Some(&group)
                });
            let member = Member {
                group,
                identity,
                boot: place.boot,
            };

            samples.push(Sample::read(member, tick, sample, invalid)?);
        }

        Ok(Self {
            place: *place,
            tick: *tick,
            samples,
        })
    }
}

fn read_group(
    file: &DecodedFile,
    program: Option<u32>,
    remaining: &mut usize,
) -> Result<Group, Refusal> {
    let Some(index) = program else {
        return Ok(Group {
            kind: KeyKind::Ungrouped,
            app: Vec::new(),
            executable: Vec::new(),
        });
    };

    let tables = &file.tables;
    let program = program_of(
        &tables.program_text,
        &tables.programs[usize_from_u32(index)],
    );
    let key = program.key();
    let kind = match key {
        AppKey::Bundle(_) => KeyKind::Bundle,
        AppKey::Executable(_) => KeyKind::Executable,
    };
    let bytes = key.bytes().len().strict_add(program.executable_name.len());
    *remaining = remaining.checked_sub(bytes).ok_or(Refusal)?;

    Ok(Group {
        kind,
        app: key.bytes().to_vec(),
        executable: program.executable_name.to_vec(),
    })
}

impl Sample {
    fn read(
        member: Member,
        tick: &Tick,
        row: &crate::open_file::DecodedProcess,
        invalid: [bool; 3],
    ) -> Result<Self, Refusal> {
        let reading = |field: usize| {
            row.usage
                .has(field)
                .then(|| u64::try_from(row.usage.values[field]).map_err(|_| Refusal))
                .transpose()
        };
        let elapsed = tick
            .elapsed_ns
            .filter(|&value| value > 0 && row.attribution == Attribution::App);
        let [user, system, disk] = invalid;
        let cpu = match (elapsed, reading(USER_NS)?, reading(SYSTEM_NS)?) {
            (Some(duration), Some(left), Some(right)) if !user && !system => {
                Some(f64_from_u64(left.strict_add(right)) * 100.0 / f64_from_u64(duration))
            }
            _ => None,
        };
        let writes = match (elapsed, reading(DISK_WRITTEN_BYTES)?) {
            (Some(duration), Some(bytes)) if !disk => {
                Some(f64_from_u64(bytes) * 1_000_000_000.0 / f64_from_u64(duration))
            }
            _ => None,
        };

        Ok(Self {
            member,
            cpu,
            footprint: reading(FOOTPRINT_BYTES)?,
            writes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, KeyKind, compare};
    use crate::directory::tests::Scratch;
    use crate::lifecycle::harness::{Mac, Process, recording_path, second_at};
    use crate::lifecycle::{Outcome, no_steps};
    use crate::read::ReadingName;
    use crate::second::{
        Absence, Attribution, DISK_WRITTEN_BYTES, EventKind, ExitNoticed, FOOTPRINT_BYTES,
        PROGRAM_UNREAD, ProgramUnavailable, Second, SecondEvent, USER_NS,
    };

    const START: u64 = 1_796_119_260;
    const FIRST: ReadingName = ReadingName {
        wall_second: START,
        run: [1; 16],
        part: 0,
        tick: 1,
    };

    #[test]
    fn two_ticks_in_one_wall_second_keep_their_own_gauges_and_rates() {
        // Move only the wall clock back after two elapsed seconds. The first
        // tick lacks a baseline, the second has measured changes over both seconds.
        let scratch = Scratch::new("compare-clock");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(START - 60);
        let mut process = Process::start(&path, &mac, FIRST.run, &mut no_steps).unwrap();
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 1);
        second.processes[0].usage.values[FOOTPRINT_BYTES] = 900;
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(2);
        mac.step_wall(-2);
        second_at(&mut second, &mac, 2, 1);
        second.tick.elapsed_ns = Some(2_000_000_000);
        let values = &mut second.processes[0].usage.values;
        values[FOOTPRINT_BYTES] = 0;
        values[USER_NS] = 3_000_000_000;
        values[DISK_WRITTEN_BYTES] = 800;
        assert_eq!(process.append(&second), Outcome::Written);
        let last = ReadingName { tick: 2, ..FIRST };

        let result = compare(&path, FIRST, last, || false).unwrap().unwrap();

        assert_eq!(result.first.name(), FIRST);
        assert_eq!(result.last.name(), last);
        assert_eq!(result.before.len(), 1);
        assert_eq!(result.after.len(), 1);
        assert_eq!(result.before[0].footprint, Some(900));
        assert_eq!(result.before[0].cpu, None);
        assert_eq!(result.before[0].writes, None);
        assert_eq!(result.after[0].footprint, Some(0));
        assert_eq!(result.after[0].cpu, Some(150.0));
        assert_eq!(result.after[0].writes, Some(400.0));
    }

    #[test]
    fn lists_only_starts_and_exits_observed_after_the_first_tick_through_the_last() {
        // A job starts and exits within the interval without a sample. Another
        // start at the first tick and an exec in between are outside the question.
        let scratch = Scratch::new("compare-events");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(START - 60);
        let mut process = Process::start(&path, &mac, FIRST.run, &mut no_steps).unwrap();
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 2);
        let first = SecondEvent {
            number: 1,
            identity: second.processes[0].identity,
            program: 0,
            kind: EventKind::Start { coalition: 0 },
            exit: None,
        };
        let job = SecondEvent {
            number: 2,
            identity: second.processes[1].identity,
            ..first
        };
        second.processes.clear();
        second.events.push(first);
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
        second_at(&mut second, &mac, 2, 0);
        second.events.push(job);
        second.events.push(SecondEvent {
            number: 3,
            kind: EventKind::Exec,
            ..job
        });
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
        second_at(&mut second, &mac, 3, 0);
        second.events.push(SecondEvent {
            number: 4,
            kind: EventKind::Exit(ExitNoticed::OnExit),
            ..job
        });
        assert_eq!(process.append(&second), Outcome::Written);
        let last = ReadingName {
            wall_second: START + 2,
            tick: 3,
            ..FIRST
        };

        let result = compare(&path, FIRST, last, || false).unwrap().unwrap();

        let start = Change {
            second: START + 1,
            pid: 2,
            executable: Some(b"tool".to_vec()),
        };
        let exit = Change {
            second: START + 2,
            ..start.clone()
        };
        assert_eq!(result.starts, [start]);
        assert_eq!(result.exits, [exit]);
        assert!(result.incomplete);
    }

    #[test]
    fn keeps_unknown_rows_but_withholds_changes_without_a_named_baseline() {
        // The first process lacks a program at the previous tick, the second
        // overflowed just its disk counter. Carry both over a part boundary.
        let scratch = Scratch::new("compare-absent");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(START - 60);
        let mut process = Process::start(&path, &mac, FIRST.run, &mut no_steps).unwrap();
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 2);
        second.processes[0].program = PROGRAM_UNREAD;
        second.processes[0].attribution = Attribution::ProgramUnread(ProgramUnavailable::Refused);
        second.processes[1]
            .usage
            .withhold(DISK_WRITTEN_BYTES, Absence::Overflow);
        assert_eq!(process.append(&second), Outcome::Written);
        process.appender.close();
        mac.wait(1);
        second_at(&mut second, &mac, 2, 2);
        second.processes[1]
            .usage
            .withhold(FOOTPRINT_BYTES, Absence::Gone);
        assert_eq!(process.append(&second), Outcome::Written);
        let last = ReadingName {
            wall_second: START + 1,
            tick: 2,
            part: 1,
            ..FIRST
        };

        let result = compare(&path, FIRST, last, || false).unwrap().unwrap();

        assert_eq!(result.before[0].member.group.kind, KeyKind::Ungrouped);
        assert_eq!(result.after[0].cpu, None);
        assert_eq!(result.after[0].writes, None);
        assert_eq!(result.after[1].cpu, Some(0.2));
        assert_eq!(result.after[1].writes, None);
        assert_eq!(result.after[1].footprint, None);
    }

    #[test]
    fn two_rows_for_one_lifetime_cannot_supply_a_baseline() {
        // Duplicate a process before the comparison. Neither copy is a unique baseline.
        let scratch = Scratch::new("compare-duplicate");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(START - 60);
        let mut process = Process::start(&path, &mac, FIRST.run, &mut no_steps).unwrap();
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 2);
        second.processes[1] = second.processes[0];
        assert_eq!(process.append(&second), Outcome::Written);
        for tick in 2..=3 {
            mac.wait(1);
            second_at(&mut second, &mac, tick, 1);
            assert_eq!(process.append(&second), Outcome::Written);
        }
        let first = ReadingName {
            wall_second: START + 1,
            tick: 2,
            ..FIRST
        };
        let last = ReadingName {
            wall_second: START + 2,
            tick: 3,
            ..FIRST
        };

        let result = compare(&path, first, last, || false).unwrap().unwrap();

        assert_eq!(result.before[0].cpu, None);
        assert_eq!(result.before[0].writes, None);
        assert_eq!(result.after[0].cpu, Some(0.3));
    }

    #[test]
    fn another_executable_cannot_supply_a_baseline_across_parts() {
        // Keep the entire process identity and local program number unchanged,
        // but give the second file a different executable for that number.
        let scratch = Scratch::new("compare-image");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(START - 60);
        let mut process = Process::start(&path, &mac, FIRST.run, &mut no_steps).unwrap();
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 1);
        assert_eq!(process.append(&second), Outcome::Written);
        process.appender.close();
        mac.wait(1);
        second_at(&mut second, &mac, 2, 1);
        let written = process
            .appender
            .append(&second, |_| model::programs::Program {
                executable_name: b"other",
                app_path: Some(b"/Applications/Tool.app"),
            });
        assert_eq!(written, Outcome::Written);
        let last = ReadingName {
            wall_second: START + 1,
            tick: 2,
            part: 1,
            ..FIRST
        };

        let result = compare(&path, FIRST, last, || false).unwrap().unwrap();

        assert_eq!(result.after[0].member.group.executable, b"other");
        assert_eq!(result.after[0].cpu, None);
        assert_eq!(result.after[0].writes, None);
    }
}
