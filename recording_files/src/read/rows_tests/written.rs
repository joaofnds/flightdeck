//! What the recording's runs wrote of each process, added up without the reader, so a test knows
//! what a question about processes must answer.
use std::collections::BTreeMap;
use std::ops::Range;

use super::recording::{programs, starter_of, written};
use crate::machine::Kind;
use crate::read::SECOND_NS;
use crate::second::{Absence, Attribution, PROGRAM_UNREAD, SecondCoalition, SecondProcess, Usage};
use crate::summary::measure;

/// What a line of a chart by process stands for: a process while it ran one program, or what
/// macOS gives of the processes it refuses, by the name of the program they count for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Owner {
    Process(i32, String),
    Refused(String),
}

/// The sum of an owner's measured readings, and how many there were.
pub(super) type Total = (i64, u64);

/// Each process's total under measure `index` over `seconds`, of the rows `kept` keeps, which is
/// given the pid and the program of each.
pub(super) fn processes_written(
    index: usize,
    seconds: &Range<u64>,
    kept: impl Fn(i32, u32) -> bool,
) -> BTreeMap<Owner, Total> {
    let mut totals = BTreeMap::<Owner, Total>::new();
    each_written(index, seconds, |second| {
        for row in &second.processes {
            if kept(row.identity.pid, row.program) {
                add(&mut totals, process_owner(row), process_value(row, index));
            }
        }
    });
    totals
}

/// The total under measure `index` over `seconds` of every process that `app` started, none where
/// it started none. An exec does not change what started a process, so what it did across one
/// counts.
pub(super) fn started_written(index: usize, seconds: &Range<u64>, app: u32) -> Option<Total> {
    let mut totals = BTreeMap::<Owner, Total>::new();
    each_written(index, seconds, |second| {
        for row in &second.processes {
            if starter_of(row.identity.pid) == app {
                let owner = Owner::Refused(name_of(app));
                add(&mut totals, owner, process_reading(row, index));
            }
        }
    });
    totals.into_values().next()
}

/// The totals macOS gives of refused processes, as `processes_written` adds up its processes. A
/// measure they have no total of holds none of them.
pub(super) fn coalitions_written(
    index: usize,
    seconds: &Range<u64>,
    kept: impl Fn(u32) -> bool,
) -> BTreeMap<Owner, Total> {
    let mut totals = BTreeMap::<Owner, Total>::new();
    if measure(index).coalition_readings.is_empty() {
        return totals;
    }
    each_written(index, seconds, |second| {
        for row in &second.coalitions {
            if row.program != PROGRAM_UNREAD && kept(row.program) {
                let owner = Owner::Refused(name_of(row.program));
                add(&mut totals, owner, coalition_value(row, index));
            }
        }
    });
    totals
}

/// Every second of `seconds` whose readings under measure `index` have the tick before them, if
/// they need it.
fn each_written(index: usize, seconds: &Range<u64>, mut each: impl FnMut(&crate::second::Second)) {
    let counter = measure(index).kind == Kind::Counter;
    written(|second| {
        let measured = !counter || second.tick.elapsed_ns.is_some();
        if measured && seconds.contains(&(second.tick.wall_ns / SECOND_NS)) {
            each(second);
        }
    });
}

fn process_owner(row: &SecondProcess) -> Owner {
    Owner::Process(row.identity.pid, name_of(row.program))
}

pub(super) fn name_of(program: u32) -> String {
    if program == PROGRAM_UNREAD {
        return String::new();
    }
    String::from_utf8(programs(program).executable_name.to_vec()).unwrap()
}

/// A change across an exec belongs to neither of the two programs.
fn process_value(row: &SecondProcess, index: usize) -> Option<i64> {
    let measure = measure(index);
    if measure.kind == Kind::Counter && row.attribution == Attribution::WithheldAcrossExec {
        return None;
    }
    process_reading(row, index)
}

/// A process gone at the tick held nothing then.
fn process_reading(row: &SecondProcess, index: usize) -> Option<i64> {
    let measure = measure(index);
    let gone = |&reading: &usize| row.usage.absences[reading] == Some(Absence::Gone);
    if measure.kind == Kind::Gauge && measure.readings.iter().all(gone) {
        return Some(0);
    }
    sum_of(&row.usage, measure.readings, measure.without_last)
}

fn coalition_value(row: &SecondCoalition, index: usize) -> Option<i64> {
    let measure = measure(index);
    sum_of(&row.usage, measure.coalition_readings, measure.without_last)
}

fn sum_of<const READINGS: usize>(
    usage: &Usage<READINGS>,
    readings: &[usize],
    without_last: bool,
) -> Option<i64> {
    let value = |&reading: &usize| usage.has(reading).then_some(usage.values[reading]);
    let sum: i64 = readings.iter().map(value).sum::<Option<i64>>()?;
    let last = readings.last().and_then(value).filter(|_| without_last);
    // The last is counted once in the sum, which leaves it out.
    Some(last.map_or(sum, |last| (sum - 2 * last).max(0)))
}

fn add(totals: &mut BTreeMap<Owner, Total>, owner: Owner, value: Option<i64>) {
    let total = totals.entry(owner).or_default();
    if let Some(value) = value {
        total.0 += value;
        total.1 += 1;
    }
}
