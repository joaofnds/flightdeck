//! The starts, execs and exits of a minute, by process (docs/recording-format.md, The events). A
//! process starts once and exits once, so most have one of a few lists of events, and a file says
//! which and in what seconds.
use std::io;

use super::change::{Before, Push};
use crate::Refusal;
use crate::bounds::{EVENTS_MAX, SECOND_EVENTS_MAX, SECONDS_MAX};
use crate::convert::{u16_from_usize, u32_from_usize, u64_from_usize, usize_from_u32};
use crate::sparse::Codes;

#[cfg(test)]
mod tests;

const START: u8 = 1;
const EXEC: u8 = 2;
const EXIT: u8 = 3;
/// How an exit was noticed: as it happened, or after.
const ON_EXIT: u8 = 1;
const ALREADY_EXITED: u8 = 2;

/// The bits of a process's list of events: a start, then an exec, then an exit, and whether that
/// exit was noticed after it happened.
const HAS_START: u64 = 1;
const HAS_EXEC: u64 = 2;
const HAS_EXIT: u64 = 4;
const EXIT_LATE: u64 = 8;
/// The code a list no bits say starts from, one more for each of its events.
const LISTED: u64 = 16;

/// An event of the process numbered `process` in the order the file stores them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ProcessEvent {
    pub(super) process: u32,
    /// Its place among the events a seal staged, which came in the order they happened. A reader
    /// leaves it zero.
    pub(super) place: u32,
    pub(super) second: u16,
    pub(super) kind: u8,
    pub(super) noticed: u8,
    pub(super) coalition: u64,
}

/// The code of the list `events` of one process: its bits, or how many it has where no bits say
/// what they are.
fn list_code(events: &[ProcessEvent]) -> u64 {
    let mut bits = 0;
    for event in events {
        let bit = match (event.kind, event.noticed) {
            (START, 0) => HAS_START,
            (EXEC, 0) if event.coalition == 0 => HAS_EXEC,
            (EXIT, ON_EXIT) if event.coalition == 0 => HAS_EXIT,
            (EXIT, ALREADY_EXITED) if event.coalition == 0 => HAS_EXIT | EXIT_LATE,
            _ => 0,
        };
        // Each bit is of a later kind than the last, so an event out of its order has a lower one.
        if bit <= bits {
            return LISTED.strict_add(u64_from_usize(events.len()));
        }
        bits |= bit;
    }
    bits
}

/// How many events the list of code `list` has, refused past what a file holds.
fn list_count(list: u64) -> Result<usize, Refusal> {
    match list.checked_sub(LISTED) {
        Some(count) => usize::try_from(count)
            .ok()
            .filter(|count| (1..=EVENTS_MAX).contains(count))
            .ok_or(Refusal),
        None if list & (EXIT_LATE | HAS_EXIT) == EXIT_LATE => Err(Refusal),
        None => Ok(usize_from_u32(
            (list & (HAS_START | HAS_EXEC | HAS_EXIT)).count_ones(),
        )),
    }
}

/// Writes `events`, sorted by process and each process's by when they came, of `processes`
/// processes: each process's list, then the second of each one's first event as its change from
/// the one before, how long after the one before each other event came, each start's coalition as
/// its change from the one before, and last each event of the lists no bits say.
pub(super) fn events_codes(
    events: &[ProcessEvent],
    processes: usize,
    push: &mut Push<'_>,
) -> io::Result<()> {
    let lists = || events.chunk_by(|left, right| left.process == right.process);
    let mut own = lists().peekable();
    for process in 0..processes {
        let list = own.next_if(|list| usize_from_u32(list[0].process) == process);
        push(list.map_or(0, list_code))?;
    }
    if own.next().is_some() {
        return Err(Refusal.into());
    }
    let mut before = Before::default();
    for list in lists() {
        push(before.code(u64::from(list[0].second), 0))?;
    }
    for list in lists() {
        for pair in list.windows(2) {
            push(u64::from(pair[1].second.strict_sub(pair[0].second)))?;
        }
    }
    let said = |list: &&[ProcessEvent]| list_code(list) < LISTED;
    let mut before = Before::default();
    for start in lists().filter(said).map(|list| list[0]) {
        if start.kind == START {
            push(before.code(start.coalition, 0))?;
        }
    }
    for event in lists().filter(|list| !said(list)).flatten() {
        push(u64::from(event.kind))?;
        push(u64::from(event.noticed))?;
        push(event.coalition)?;
    }
    Ok(())
}

/// Adds the events of `processes` processes to `events`, sorted as they were written.
pub(super) fn events_read(
    codes: &mut Codes<'_>,
    processes: usize,
    seconds: usize,
    events: &mut Vec<ProcessEvent>,
) -> Result<(), Refusal> {
    assert!(seconds <= SECONDS_MAX);
    events.clear();
    for process in 0..processes {
        let list = codes.next()?;
        if events.len().strict_add(list_count(list)?) > EVENTS_MAX {
            return Err(Refusal);
        }
        list_events(list, u32_from_usize(process), events)?;
    }
    let mut before = Before::default();
    for list in events.chunk_by_mut(|left, right| left.process == right.process) {
        list[0].second = u16_from_usize(before.index(codes.next()?, seconds)?);
    }
    for list in events.chunk_by_mut(|left, right| left.process == right.process) {
        let mut second = u64::from(list[0].second);
        for event in &mut list[1..] {
            second = second.checked_add(codes.next()?).ok_or(Refusal)?;
            let index = usize::try_from(second).map_err(|_| Refusal)?;
            if index >= seconds {
                return Err(Refusal);
            }
            event.second = u16_from_usize(index);
        }
    }
    let mut before = Before::default();
    for start in events.iter_mut().filter(|event| event.kind == START) {
        start.coalition = before.value(codes.next()?, 0);
    }
    for event in events.iter_mut().filter(|event| event.kind == 0) {
        let kind = u8::try_from(codes.next()?).map_err(|_| Refusal)?;
        event.noticed = u8::try_from(codes.next()?).map_err(|_| Refusal)?;
        event.coalition = codes.next()?;
        if !matches!(kind, START | EXEC | EXIT) {
            return Err(Refusal);
        }
        event.kind = kind;
    }
    Ok(())
}

/// Adds the events the list of code `list` says process `process` had, those of a list no bits
/// say with no kind yet.
fn list_events(list: u64, process: u32, events: &mut Vec<ProcessEvent>) -> Result<(), Refusal> {
    let none = ProcessEvent {
        process,
        ..ProcessEvent::default()
    };
    if list >= LISTED {
        events.extend(std::iter::repeat_n(none, list_count(list)?));
        return Ok(());
    }
    let late = if list & EXIT_LATE == 0 {
        ON_EXIT
    } else {
        ALREADY_EXITED
    };
    for (bit, kind, noticed) in [
        (HAS_START, START, 0),
        (HAS_EXEC, EXEC, 0),
        (HAS_EXIT, EXIT, late),
    ] {
        if list & bit != 0 {
            events.push(ProcessEvent {
                kind,
                noticed,
                ..none
            });
        }
    }
    Ok(())
}

/// The number of the first event of each second in the run, where the second holds one, as its
/// change from the number after the last second's.
pub(super) fn numbers_codes(firsts: &[(u64, u32)], push: &mut Push<'_>) -> io::Result<()> {
    let (mut before, mut last) = (Before::default(), 0);
    for &(first, count) in firsts {
        if count > 0 {
            push(before.code(first, u64::from(last)))?;
            last = count;
        }
    }
    Ok(())
}

/// Reads the number of the first event of each second that holds one, `counts` giving how many
/// each does, into `firsts`.
pub(super) fn numbers_read(
    codes: &mut Codes<'_>,
    counts: &[usize],
    firsts: &mut [u64; SECONDS_MAX],
) -> Result<(), Refusal> {
    let (mut before, mut last) = (Before::default(), 0);
    for (&count, first) in counts.iter().zip(firsts) {
        if count > SECOND_EVENTS_MAX {
            return Err(Refusal);
        }
        if count > 0 {
            *first = before.value(codes.next()?, last);
            last = u64_from_usize(count);
        }
    }
    Ok(())
}
