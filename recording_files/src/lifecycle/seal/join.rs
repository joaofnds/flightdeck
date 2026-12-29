//! Joins what is left of an open file with the longer minute sealed from it, as startup finds the
//! two after a crash (docs/recording-format.md, Recovery). A minute keeps its processes in the
//! order of the kernel's IDs and its programs in that of their Apps, so each row of the seconds
//! only the minute holds finds its process, coalition and program among the open file's by what
//! names them.
use std::ops::Range;

use crate::Refusal;
use crate::bounds::{
    COALITION_ROWS_MAX, EVENTS_MAX, LABEL_TEXT_BYTES_MAX, LABELS_MAX, PROCESS_ROWS_MAX,
    PROGRAM_TEXT_BYTES_MAX, PROGRAMS_MAX,
};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::open_file::{
    DecodedCoalition, DecodedEvent, DecodedFile, DecodedProcess, DecodedSecond, FileCoalition,
    FileProcess, FileProgram, FileStarter,
};
use crate::second::{Label, NetworkRow, ProcessIdentity};

/// Adds to `file`, the seconds of an open file, those after them that `minute` holds. Refuses two
/// files that are not of one part, a minute whose first ticks are not the open file's, and more
/// than one file holds, leaving `file` of no use. The open file's seconds win where the two
/// disagree.
pub(super) fn join(file: &mut DecodedFile, minute: &DecodedFile) -> Result<(), Refusal> {
    let (held, whole) = (&file.tables, &minute.tables);
    if held.run != whole.run
        || held.part != whole.part
        || held.wall_minute != whole.wall_minute
        || held.boot != whole.boot
        || held.facts != whole.facts
        || held.retention_offset_ns != whole.retention_offset_ns
        || !whole.ticks.starts_with(&held.ticks)
    {
        return Err(Refusal);
    }
    labels_add(file, minute)?;
    let mut names = Names::new(file, minute);
    let first = file.seconds.len();
    for (second, &tick) in minute.seconds[first..].iter().zip(&whole.ticks[first..]) {
        file.tables.ticks.push(tick);
        let added = second_add(file, minute, second, &mut names)?;
        file.seconds.push(added);
    }
    starters_add(file, minute, &mut names)
}

/// Adds the starters of the processes of the seconds only the minute holds, which take the place of
/// those the seconds before gave them.
fn starters_add(
    file: &mut DecodedFile,
    minute: &DecodedFile,
    names: &mut Names,
) -> Result<(), Refusal> {
    for starter in &minute.tables.starters {
        let process = names.processes[usize_from_u32(starter.process)];
        let Some(process) = process else {
            continue;
        };
        let program = names.program(file, minute, starter.program)?;
        if file.tables.starters.len() == PROCESS_ROWS_MAX {
            return Err(Refusal);
        }
        file.tables.starters.push(FileStarter { process, program });
    }
    Ok(())
}

/// Adds the labels of `minute` that `file` lacks.
fn labels_add(file: &mut DecodedFile, minute: &DecodedFile) -> Result<(), Refusal> {
    for label in &minute.tables.labels {
        let tables = &mut file.tables;
        let named = |held: &Label| (held.series, held.number) == (label.series, label.number);
        if tables.labels.iter().any(named) {
            continue;
        }
        let text = DecodedFile::text(&minute.tables.label_text, &label.text);
        let start = tables.label_text.len();
        let end = start.strict_add(text.len());
        if tables.labels.len() == LABELS_MAX || end > LABEL_TEXT_BYTES_MAX {
            return Err(Refusal);
        }
        tables.label_text.extend_from_slice(text);
        tables.labels.push(Label {
            text: u32_from_usize(start)..u32_from_usize(end),
            ..label.clone()
        });
    }
    Ok(())
}

/// Where each name of the minute lies among the open file's, for those found or added so far, and
/// the open file's processes in an order they are looked up in.
struct Names {
    programs: Vec<Option<u32>>,
    processes: Vec<Option<u32>>,
    coalitions: Vec<Option<u32>>,
    by_identity: Vec<u32>,
}

/// A process's place in the order processes are looked up in.
fn key_of(process: &FileProcess) -> (u64, i32, i32, u64, Option<u32>) {
    let ProcessIdentity {
        pid,
        unique_id,
        pid_version,
        start_awake_ns,
    } = process.identity;
    (unique_id, pid_version, pid, start_awake_ns, process.program)
}

impl Names {
    fn new(file: &DecodedFile, minute: &DecodedFile) -> Self {
        let processes = &file.tables.processes;
        let mut by_identity: Vec<u32> = (0..u32_from_usize(processes.len())).collect();
        by_identity.sort_unstable_by_key(|&process| key_of(&processes[usize_from_u32(process)]));
        Self {
            programs: vec![None; minute.tables.programs.len()],
            processes: vec![None; minute.tables.processes.len()],
            coalitions: vec![None; minute.tables.coalitions.len()],
            by_identity,
        }
    }

    /// The number in `file` of the minute's program `program`, which it adds where the file has
    /// none of its name.
    fn program(
        &mut self,
        file: &mut DecodedFile,
        minute: &DecodedFile,
        program: u32,
    ) -> Result<u32, Refusal> {
        let index = usize_from_u32(program);
        if let Some(found) = self.programs[index] {
            return Ok(found);
        }
        let named = &minute.tables.programs[index];
        let text = |range: &Range<u32>| DecodedFile::text(&minute.tables.program_text, range);
        let tables = &mut file.tables;
        let same = |held: &FileProgram| {
            let held_text = |range: &Range<u32>| DecodedFile::text(&tables.program_text, range);
            held_text(&held.executable_name) == text(&named.executable_name)
                && held.app_path.as_ref().map(held_text) == named.app_path.as_ref().map(text)
        };
        let found = if let Some(found) = tables.programs.iter().position(same) {
            found
        } else {
            let mut added = |range: &Range<u32>| {
                let start = tables.program_text.len();
                let end = start.strict_add(text(range).len());
                if end > PROGRAM_TEXT_BYTES_MAX {
                    return Err(Refusal);
                }
                tables.program_text.extend_from_slice(text(range));
                Ok(u32_from_usize(start)..u32_from_usize(end))
            };
            let executable_name = added(&named.executable_name)?;
            let app_path = named.app_path.as_ref().map(added).transpose()?;
            if tables.programs.len() == PROGRAMS_MAX {
                return Err(Refusal);
            }
            tables.programs.push(FileProgram {
                executable_name,
                app_path,
            });
            tables.programs.len().strict_sub(1)
        };
        let found = u32_from_usize(found);
        self.programs[index] = Some(found);
        Ok(found)
    }

    /// The same of the minute's process `process`. The kernel's IDs tell a process from another,
    /// and one nobody read them of is its own each time, as the recorder writes it.
    fn process(
        &mut self,
        file: &mut DecodedFile,
        minute: &DecodedFile,
        process: u32,
    ) -> Result<u32, Refusal> {
        let index = usize_from_u32(process);
        if let Some(found) = self.processes[index] {
            return Ok(found);
        }
        let FileProcess { identity, program } = minute.tables.processes[index];
        let program = match program {
            Some(program) => Some(self.program(file, minute, program)?),
            None => None,
        };
        let named = FileProcess { identity, program };
        let processes = &mut file.tables.processes;
        let known = (self.by_identity)
            .binary_search_by_key(&key_of(&named), |&held| {
                key_of(&processes[usize_from_u32(held)])
            })
            .ok()
            .filter(|_| identity.unique_id != 0);
        let found = if let Some(place) = known {
            self.by_identity[place]
        } else {
            if processes.len() == PROCESS_ROWS_MAX {
                return Err(Refusal);
            }
            processes.push(named);
            u32_from_usize(processes.len().strict_sub(1))
        };
        self.processes[index] = Some(found);
        Ok(found)
    }

    /// The same of the minute's coalition `coalition`.
    fn coalition(
        &mut self,
        file: &mut DecodedFile,
        minute: &DecodedFile,
        coalition: u32,
    ) -> Result<u32, Refusal> {
        let index = usize_from_u32(coalition);
        if let Some(found) = self.coalitions[index] {
            return Ok(found);
        }
        let FileCoalition { id, program } = minute.tables.coalitions[index];
        let program = match program {
            Some(program) => Some(self.program(file, minute, program)?),
            None => None,
        };
        let named = FileCoalition { id, program };
        let coalitions = &mut file.tables.coalitions;
        let found = if let Some(found) = coalitions.iter().position(|held| *held == named) {
            found
        } else {
            if coalitions.len() == COALITION_ROWS_MAX {
                return Err(Refusal);
            }
            coalitions.push(named);
            coalitions.len().strict_sub(1)
        };
        let found = u32_from_usize(found);
        self.coalitions[index] = Some(found);
        Ok(found)
    }
}

/// The items of `range`.
fn of<'file, Item>(items: &'file [Item], range: &Range<u32>) -> &'file [Item] {
    &items[usize_from_u32(range.start)..usize_from_u32(range.end)]
}

/// Adds the rows of `minute`'s second `second` to `file`.
fn second_add(
    file: &mut DecodedFile,
    minute: &DecodedFile,
    second: &DecodedSecond,
    names: &mut Names,
) -> Result<DecodedSecond, Refusal> {
    let machine = u32_from_usize(file.machine.len());
    file.machine
        .extend_from_slice(of(&minute.machine, &second.machine));

    let processes = u32_from_usize(file.process_rows.len());
    for row in of(&minute.process_rows, &second.processes) {
        let process = names.process(file, minute, row.process)?;
        if file.process_rows.len() == PROCESS_ROWS_MAX {
            return Err(Refusal);
        }
        file.process_rows.push(DecodedProcess { process, ..*row });
    }
    let first = minute
        .network
        .partition_point(|network| network.row < second.processes.start);
    let own = minute.network[first..]
        .iter()
        .take_while(|network| network.row < second.processes.end);
    for network in own {
        let place = network.row.strict_sub(second.processes.start);
        file.push_network(&NetworkRow {
            row: processes.strict_add(place),
            bytes: network.bytes,
        });
    }

    let coalitions = u32_from_usize(file.coalition_rows.len());
    for row in of(&minute.coalition_rows, &second.coalitions) {
        let coalition = names.coalition(file, minute, row.coalition)?;
        if file.coalition_rows.len() == COALITION_ROWS_MAX {
            return Err(Refusal);
        }
        file.coalition_rows
            .push(DecodedCoalition { coalition, ..*row });
    }

    let events = u32_from_usize(file.events.len());
    for event in of(&minute.events, &second.events) {
        let process = names.process(file, minute, event.process)?;
        if file.events.len() == EVENTS_MAX {
            return Err(Refusal);
        }
        file.events.push(DecodedEvent { process, ..*event });
    }
    Ok(DecodedSecond {
        machine: machine..u32_from_usize(file.machine.len()),
        processes: processes..u32_from_usize(file.process_rows.len()),
        coalitions: coalitions..u32_from_usize(file.coalition_rows.len()),
        events: events..u32_from_usize(file.events.len()),
    })
}
