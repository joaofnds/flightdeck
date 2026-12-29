//! What a decoded minute says, apart from the order its file keeps it in, so a test can compare a
//! minute file with the open file it was sealed from.
use crate::convert::usize_from_u32;
use crate::exit::ExitEvidence;
use crate::open_file::DecodedFile;
use crate::second::{
    Attribution, COALITION_READINGS, MachineValue, NetworkBytes, PROCESS_READINGS, ProcessIdentity,
    Series, Tick, Usage,
};

/// An executable's name and its App's path.
type ProgramHeld = (Vec<u8>, Option<Vec<u8>>);

/// The header's fields: run, part, wall minute, boot, retention offset and facts.
type HeaderHeld = ([u8; 16], u32, u64, u128, i64, Vec<u8>);

#[derive(Debug, PartialEq)]
pub(crate) struct HeldMinute {
    pub(crate) header: HeaderHeld,
    pub(crate) labels: Vec<(Series, u64, Vec<u8>)>,
    /// In the order of their identities, which the seconds name them by their places in.
    pub(crate) processes: Vec<(ProcessIdentity, Option<ProgramHeld>)>,
    /// The program that started each process, in their order.
    pub(crate) starters: Vec<Option<ProgramHeld>>,
    pub(crate) coalitions: Vec<(u64, Option<ProgramHeld>)>,
    pub(crate) seconds: Vec<HeldSecond>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct HeldSecond {
    pub(crate) tick: Tick,
    pub(crate) machine: Vec<MachineValue>,
    pub(crate) processes: Vec<HeldRow>,
    pub(crate) coalitions: Vec<(u32, Usage<COALITION_READINGS>)>,
    pub(crate) events: Vec<HeldEvent>,
    /// The number in its run of the second's first event.
    pub(crate) event_first: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct HeldRow {
    pub(crate) process: usize,
    pub(crate) usage: Usage<PROCESS_READINGS>,
    pub(crate) attribution: Attribution,
    pub(crate) network: Option<NetworkBytes>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct HeldEvent {
    pub(crate) process: usize,
    pub(crate) kind: u8,
    pub(crate) coalition: u64,
    pub(crate) noticed: u8,
    pub(crate) exit: Option<ExitEvidence>,
}

impl HeldMinute {
    pub(crate) fn of(file: &DecodedFile) -> Self {
        let tables = &file.tables;
        let text = |range: &std::ops::Range<u32>| {
            tables.program_text[usize_from_u32(range.start)..usize_from_u32(range.end)].to_vec()
        };
        let program = |program: Option<u32>| {
            let program = &tables.programs[usize_from_u32(program?)];
            Some((
                text(&program.executable_name),
                program.app_path.as_ref().map(text),
            ))
        };
        let mut order: Vec<_> = (tables.processes.iter().enumerate())
            .map(|(index, process)| {
                let identity = process.identity;
                let key = (
                    identity.unique_id,
                    identity.pid_version,
                    identity.pid,
                    identity.start_awake_ns,
                );
                (key, program(process.program), index, identity)
            })
            .collect();
        order.sort_by(|left, right| (left.0, &left.1, left.2).cmp(&(right.0, &right.1, right.2)));
        let mut places = vec![0; order.len()];
        for (place, &(_, _, index, _)) in order.iter().enumerate() {
            places[index] = place;
        }
        let mut starters = vec![None; order.len()];
        for starter in &tables.starters {
            starters[places[usize_from_u32(starter.process)]] = program(Some(starter.program));
        }
        Self {
            header: (
                tables.run,
                tables.part,
                tables.wall_minute,
                tables.boot,
                tables.retention_offset_ns,
                tables.facts.clone(),
            ),
            labels: (tables.labels.iter())
                .map(|label| {
                    let text = DecodedFile::text(&tables.label_text, &label.text);
                    (label.series, label.number, text.to_vec())
                })
                .collect(),
            processes: (order.into_iter())
                .map(|(_, program, _, identity)| (identity, program))
                .collect(),
            starters,
            coalitions: (tables.coalitions.iter())
                .map(|coalition| (coalition.id, program(coalition.program)))
                .collect(),
            seconds: (0..file.seconds.len())
                .map(|second| HeldSecond::of(file, second, &places))
                .collect(),
        }
    }
}

impl HeldSecond {
    fn of(file: &DecodedFile, index: usize, places: &[usize]) -> Self {
        let second = &file.seconds[index];
        let range =
            |range: &std::ops::Range<u32>| usize_from_u32(range.start)..usize_from_u32(range.end);
        let mut machine = file.machine[range(&second.machine)].to_vec();
        machine.sort_by_key(|value| value.series);
        // A file keeps the first value of a series a second holds twice.
        machine.dedup_by_key(|value| value.series);
        let mut processes: Vec<_> = (second.processes.clone())
            .map(|row| {
                let process = &file.process_rows[usize_from_u32(row)];
                let network = file.network.iter().find(|network| network.row == row);
                HeldRow {
                    process: places[usize_from_u32(process.process)],
                    usage: process.usage,
                    attribution: process.attribution,
                    network: network.map(|network| network.bytes),
                }
            })
            .collect();
        processes.sort_by_key(|row| row.process);
        let events = &file.events[range(&second.events)];
        let mut held: Vec<_> = (events.iter())
            .map(|event| HeldEvent {
                process: places[usize_from_u32(event.process)],
                kind: event.kind,
                coalition: event.coalition,
                noticed: event.noticed,
                exit: event.exit,
            })
            .collect();
        held.sort_by_key(|event| event.process);
        let mut coalitions: Vec<_> = (file.coalition_rows[range(&second.coalitions)].iter())
            .map(|row| (row.coalition, row.usage))
            .collect();
        coalitions.sort_by_key(|&(coalition, _)| coalition);
        Self {
            tick: file.tables.ticks[index],
            machine,
            processes,
            coalitions,
            events: held,
            event_first: events.iter().map(|event| event.number).min(),
        }
    }
}
