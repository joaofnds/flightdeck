//! The process table and the seconds each process or coalition has a row in
//! (docs/recording-format.md, The process table). The table is in the order of the kernel's
//! unique IDs, which it gives processes one after another, so each field of a process follows from
//! the one before. The processes nobody read before they exited have none, and come first, in the
//! order of their pids.
use std::io;

use super::change::{Before, Push};
use crate::Refusal;
use crate::bounds::SECONDS_MAX;
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u32};
use crate::open_file::{FileProcess, Rows};
use crate::second::ProcessIdentity;
use crate::sparse::Codes;

#[cfg(test)]
mod tests;

/// Puts in `order` the processes of a table in the order a minute file stores them, and in
/// `places` where each one then lies. Two entries the kernel's IDs do not tell apart, as of one
/// process before and after its start was read, keep the order the table has them in.
pub(super) fn processes_order(
    processes: &[FileProcess],
    order: &mut Vec<u32>,
    places: &mut Vec<u32>,
) {
    order.clear();
    order.extend((0..processes.len()).map(u32_from_usize));
    order.sort_unstable_by_key(|&process| {
        let identity = &processes[usize_from_u32(process)].identity;
        let ProcessIdentity {
            pid,
            unique_id,
            pid_version,
            start_awake_ns,
        } = *identity;
        (unique_id, pid_version, pid, start_awake_ns, process)
    });
    places.clear();
    places.resize(processes.len(), 0);
    for (place, &process) in order.iter().enumerate() {
        places[usize_from_u32(process)] = u32_from_usize(place);
    }
}

/// How much a process's version grows by from the process before it, whose unique ID is `ids` less:
/// the kernel counts a version for each new process and one for each exec, and most processes are
/// started by an exec.
fn version_growth(ids: u64) -> u64 {
    ids.wrapping_mul(2)
}

/// The process table: each process's unique ID, then each one's pid, version, start and program,
/// each as its change from the process before it, and a program as its number plus one. `program`
/// gives a process's program. An entry made before its process's start was read holds none, and
/// the next start is a change from the last one read.
pub(super) fn table_codes(
    processes: &[FileProcess],
    order: &[u32],
    program: impl Fn(usize) -> Option<u32>,
    push: &mut Push<'_>,
) -> io::Result<()> {
    let ordered = || {
        order
            .iter()
            .map(|&process| processes[usize_from_u32(process)].identity)
    };
    let mut before = Before::default();
    for identity in ordered() {
        push(before.code(identity.unique_id, 0))?;
    }
    let (mut before, mut ids) = (Before::default(), Grown::default());
    for identity in ordered() {
        push(before.code_i32(identity.pid, ids.growth(identity.unique_id)))?;
    }
    let (mut before, mut ids) = (Before::default(), Grown::default());
    for identity in ordered() {
        let growth = version_growth(ids.growth(identity.unique_id));
        push(before.code_i32(identity.pid_version, growth))?;
    }
    let mut before = Before::default();
    for identity in ordered() {
        push(match identity.start_awake_ns {
            0 => 0,
            // Two starts lie at most as far apart as the Mac has been up, far under what a code
            // holds.
            start => before.code(start, 0).checked_add(1).ok_or(Refusal)?,
        })?;
    }
    for &process in order {
        let program = program(usize_from_u32(process));
        push(program.map_or(0, |program| u64::from(program).strict_add(1)))?;
    }
    Ok(())
}

/// The growth of a table's unique IDs from one process to the next, none to the first.
#[derive(Default)]
struct Grown(Option<u64>);

impl Grown {
    fn growth(&mut self, unique_id: u64) -> u64 {
        let before = self.0.replace(unique_id);
        before.map_or(0, |before| unique_id.wrapping_sub(before))
    }
}

/// Adds the `count` processes `codes` hold, none of whose programs is past `programs`, to
/// `processes`.
pub(super) fn table_read(
    codes: &mut Codes<'_>,
    count: usize,
    programs: usize,
    processes: &mut Rows<FileProcess>,
) -> Result<(), Refusal> {
    assert!(processes.is_empty());
    let mut before = Before::default();
    for _ in 0..count {
        let unique_id = before.value(codes.next()?, 0);
        processes.push(FileProcess {
            identity: ProcessIdentity {
                pid: 0,
                unique_id,
                pid_version: 0,
                start_awake_ns: 0,
            },
            program: None,
        });
    }
    let (mut before, mut ids) = (Before::default(), Grown::default());
    for process in processes.iter_mut() {
        let identity = &mut process.identity;
        identity.pid = before.value_i32(codes.next()?, ids.growth(identity.unique_id))?;
    }
    let (mut before, mut ids) = (Before::default(), Grown::default());
    for process in processes.iter_mut() {
        let identity = &mut process.identity;
        let growth = version_growth(ids.growth(identity.unique_id));
        identity.pid_version = before.value_i32(codes.next()?, growth)?;
    }
    let mut before = Before::default();
    for process in processes.iter_mut() {
        if let Some(code) = codes.next()?.checked_sub(1) {
            process.identity.start_awake_ns = before.value(code, 0);
        }
    }
    for process in processes.iter_mut() {
        let reference = usize::try_from(codes.next()?).map_err(|_| Refusal)?;
        if reference > programs {
            return Err(Refusal);
        }
        process.program = reference.checked_sub(1).map(u32_from_usize);
    }
    Ok(())
}

/// The seconds each owner has a row in, of a file of `seconds` seconds, from their bitmaps
/// `presence`: how many seconds before its first and one more, or 0 for an owner with no row,
/// then for each with one how many come after its last, and then the seconds between them it has
/// none in, the low half of that bitmap and then the high.
pub(super) fn seconds_codes(
    presence: &[u128],
    seconds: usize,
    push: &mut Push<'_>,
) -> io::Result<()> {
    assert!(seconds <= SECONDS_MAX);
    for &bitmap in presence {
        push(match bitmap {
            0 => 0,
            _ => u64::from(bitmap.trailing_zeros()).strict_add(1),
        })?;
    }
    let held = || presence.iter().copied().filter(|&bitmap| bitmap != 0);
    for bitmap in held() {
        let after = usize_from_u32(bitmap.leading_zeros()).strict_sub(BITS.strict_sub(seconds));
        push(u64_from_usize(after))?;
    }
    for shift in [0, 64] {
        for bitmap in held() {
            let first = bitmap.trailing_zeros();
            let last = 127_u32.strict_sub(bitmap.leading_zeros());
            push(half(between(first, last) & !bitmap, shift))?;
        }
    }
    Ok(())
}

const BITS: usize = 128;

/// The 64 bits of `bitmap` from bit `shift` up.
fn half(bitmap: u128, shift: u32) -> u64 {
    match u64::try_from(bitmap.strict_shr(shift) & u128::from(u64::MAX)) {
        Ok(half) => half,
        Err(error) => unreachable!("the low 64 bits fit a u64: {error}"),
    }
}

/// The bits from `first` to `last`.
fn between(first: u32, last: u32) -> u128 {
    assert!(first <= last);
    (u128::MAX.strict_shr(127_u32.strict_sub(last))) & u128::MAX.strict_shl(first)
}

/// Adds to `presence` the bitmap of the seconds each of `owners` owners has a row in.
pub(super) fn seconds_read(
    codes: &mut Codes<'_>,
    owners: usize,
    seconds: usize,
    presence: &mut Vec<u128>,
) -> Result<(), Refusal> {
    presence.clear();
    for _ in 0..owners {
        let first = codes.next()?;
        let first = usize::try_from(first).map_err(|_| Refusal)?;
        if first > seconds {
            return Err(Refusal);
        }
        let first = first.checked_sub(1).map(u32_from_usize);
        presence.push(first.map_or(0, |first| 1_u128.strict_shl(first)));
    }
    let held = presence.iter_mut().filter(|bitmap| **bitmap != 0);
    for bitmap in held {
        let first = bitmap.trailing_zeros();
        let after = usize::try_from(codes.next()?).map_err(|_| Refusal)?;
        let last = seconds
            .checked_sub(after)
            .and_then(|end| end.checked_sub(1));
        let last = u32_from_usize(last.ok_or(Refusal)?);
        if last < first {
            return Err(Refusal);
        }
        *bitmap = between(first, last);
    }
    for shift in [0, 64] {
        let held = presence.iter_mut().filter(|bitmap| **bitmap != 0);
        for bitmap in held {
            let missing = u128::from(codes.next()?).strict_shl(shift);
            let ends = 1_u128.strict_shl(bitmap.trailing_zeros())
                | 1_u128.strict_shl(127_u32.strict_sub(bitmap.leading_zeros()));
            if missing & !*bitmap != 0 || missing & ends != 0 {
                return Err(Refusal);
            }
            *bitmap &= !missing;
        }
    }
    Ok(())
}
