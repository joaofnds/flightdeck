//! The CPU a running footprint listing has used. It runs as root, so macOS refuses its counters
//! to the recorder and to the trial, and `/bin/ps` reads them for anyone.
use crate::clock::Timebase;
use crate::recording::observation_times;
use std::ffi::{c_int, c_void};
use std::io;
use std::process::Command;

/// Awake bounds enclose the whole run of `ps`, and CPU bounds what it rounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListingRead {
    pub pid: i32,
    pub start: u64,
    pub end: u64,
    pub cpu_min: u64,
    pub cpu_max: u64,
}

/// The recorder runs one listing at a time, beside its worker and at most a few builders.
const CHILDREN_MAX: usize = 16;

const HUNDREDTH_NS: u64 = 10_000_000;
/// `ps` rounds to the nearest hundredth.
const HALF_NS: u64 = HUNDREDTH_NS / 2;
/// It first drops up to a microsecond of each thread's user and system time.
const TRUNCATED_NS: u64 = 20_000;
/// It also counts up to half a millisecond that the process's own counters leave out.
const SURPLUS_NS: u64 = 1_000_000;

pub(super) fn read(timebase: Timebase, recorder: i32, helper: i32) -> io::Result<Vec<ListingRead>> {
    let mut children = children_of(recorder)?;
    children.retain(|&pid| pid != helper);
    if children.is_empty() {
        return Ok(Vec::new());
    }
    let pids: Vec<_> = children.iter().map(i32::to_string).collect();

    let start = observation_times(timebase)?.awake_ns;
    // An empty environment keeps the decimal point of the C locale.
    let output = Command::new("/bin/ps")
        .args(["-o", "pid=,ppid=,state=,time=", "-p", &pids.join(",")])
        .env_clear()
        .output()?;
    let end = observation_times(timebase)?.awake_ns;

    // It exits with 1 where every child is gone.
    if !output.stderr.is_empty() || !matches!(output.status.code(), Some(0 | 1)) {
        return Err(io::Error::other(format!("ps failed: {output:?}")));
    }
    let rows = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
    let mut reads = Vec::with_capacity(children.len());
    for row in rows.lines() {
        if let Some((pid, hundredths)) = running(row, recorder)? {
            let cpu = hundredths * HUNDREDTH_NS;
            reads.push(ListingRead {
                pid,
                start,
                end,
                cpu_min: cpu.saturating_sub(HALF_NS + SURPLUS_NS),
                cpu_max: cpu + HALF_NS + TRUNCATED_NS,
            });
        }
    }
    Ok(reads)
}

/// The pid and CPU of `row`. None for a child that ended, since `ps` gives a zombie, or a child
/// it lost while reading, a time of zero.
fn running(row: &str, recorder: i32) -> io::Result<Option<(i32, u64)>> {
    let invalid = || io::Error::other(format!("unexpected row from ps: {row:?}"));
    let words: Vec<_> = row.split_ascii_whitespace().collect();
    let [pid, parent, state, time] = words[..] else {
        return Err(invalid());
    };
    let pid = pid.parse().map_err(|_| invalid())?;
    let parent: i32 = parent.parse().map_err(|_| invalid())?;
    if parent != recorder || !state.starts_with(['R', 'S', 'I', 'U']) {
        return Ok(None);
    }
    Ok(Some((pid, hundredths_of(time).ok_or_else(invalid)?)))
}

/// `ps` keeps counting minutes past the hour.
fn hundredths_of(time: &str) -> Option<u64> {
    let (minutes, rest) = time.split_once(':')?;
    let (seconds, hundredths) = rest.split_once('.')?;
    if seconds.len() != 2 || hundredths.len() != 2 {
        return None;
    }
    let minutes: u64 = minutes.parse().ok()?;
    let seconds: u64 = seconds.parse().ok().filter(|&seconds| seconds < 60)?;
    let hundredths: u64 = hundredths.parse().ok()?;
    minutes
        .checked_mul(60)?
        .checked_add(seconds)?
        .checked_mul(100)?
        .checked_add(hundredths)
}

fn children_of(parent: i32) -> io::Result<Vec<i32>> {
    let mut children = [0_i32; CHILDREN_MAX];
    let size = c_int::try_from(size_of_val(&children)).map_err(io::Error::other)?;
    // SAFETY: the writable buffer has `size` bytes. The call returns how many pids it wrote.
    let count = unsafe { proc_listchildpids(parent, children.as_mut_ptr().cast(), size) };
    let count = usize::try_from(count).map_err(|_| io::Error::last_os_error())?;
    if count >= children.len() {
        return Err(io::Error::other("too many children of the recorder"));
    }
    Ok(children[..count].to_vec())
}

// <libproc.h> of the macOS 27.3 SDK.
unsafe extern "C" {
    fn proc_listchildpids(ppid: c_int, buffer: *mut c_void, buffersize: c_int) -> c_int;
}

#[cfg(test)]
mod tests;
