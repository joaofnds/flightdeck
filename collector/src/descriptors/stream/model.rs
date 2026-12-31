//! Scale the controlled child workload after the real handoff. The extra
//! identities exist only in the archive. Every lookup still names a real child.
use super::{NonZeroU64, ProcessIdentity, Samples, io};
use crate::benchmark::{FIRST, TICKS_MAX};
use crate::processes::PID_MAX;
use crate::u64_from_usize;
use recording_files::directory::Directory;
use recording_files::lifecycle::sensitive::descriptors::Source;
use recording_files::lifecycle::sensitive::descriptors::minutes::{PROCESSES_MAX, check_counts};
use recording_files::read::Place;
use recording_files::retention::ClockReading;

pub const MODEL_COUNT: usize = 915;
pub const MODEL_ROTATION: usize = 14;
const MODEL_ID: u64 = 1 << 59;
/// Ten modeled processes in a row call the kernel at every tick, and the next ten never do.
const MODEL_BUSY_RUN: usize = 10;
const _: () = assert!(MODEL_ROTATION > 0 && MODEL_ROTATION < MODEL_COUNT);
const _: () = assert!(MODEL_COUNT < PROCESSES_MAX);

/// Keep all real PIDs in order and reserve a disjoint range for the benchmark.
fn first_free(pids: &(impl Iterator<Item = i32> + Clone)) -> Option<i32> {
    let width = i32::try_from(MODEL_COUNT).ok()?;
    (50_000..=PID_MAX + 1 - width)
        .step_by(MODEL_COUNT)
        .find(|&first| {
            !pids
                .clone()
                .any(|pid| (first..first + width).contains(&pid))
        })
}

/// The holder sleeps, and no count of its own could stand for 915 processes, so half of them have
/// the count of a busy process.
fn modeled_calls(tick: u64, index: usize) -> i32 {
    let busy = (index / MODEL_BUSY_RUN).is_multiple_of(2); // Floors to the run it is in.
    if busy {
        i32::try_from(tick).unwrap_or_else(|_| unreachable!())
    } else {
        0
    }
}

/// At each tick after the first replace fourteen consecutive lifetimes,
/// wrapping at the last slot. Skipped ticks still advance the rotation.
fn modeled_identity(tick: u64, index: usize, first_pid: i32) -> ProcessIdentity {
    assert!((1..=u64::from(u32::MAX)).contains(&tick));
    assert!(index < MODEL_COUNT);
    let replaced = (tick - 1) * u64_from_usize(MODEL_ROTATION);
    let generation =
        (replaced + u64_from_usize(MODEL_COUNT - 1 - index)) / u64_from_usize(MODEL_COUNT);
    ProcessIdentity {
        pid: first_pid + i32::try_from(index).unwrap_or_else(|_| unreachable!()),
        pid_version: i32::try_from(generation + 1).unwrap_or_else(|_| unreachable!()),
        unique_id: MODEL_ID + generation * u64_from_usize(MODEL_COUNT) + u64_from_usize(index),
        start_awake_ns: generation + 1,
    }
}

impl Samples {
    /// Require the holder in this very sample. Never carry it over an exit
    /// or use the PID of a replacement to fill a missing observation.
    pub fn model(&mut self, holder: NonZeroU64) -> io::Result<()> {
        let Self { rows, calls, .. } = self;
        if self.last > u64::from(i32::MAX.cast_unsigned())
            || rows.len() > PROCESSES_MAX - MODEL_COUNT
            || rows.iter().any(|row| row.unique_id >= MODEL_ID)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let Some(&target) = rows.iter().find(|row| row.unique_id == holder.get()) else {
            return Ok(());
        };
        let first =
            first_free(&rows.iter().map(|row| row.pid)).ok_or(io::ErrorKind::InvalidData)?;
        let start = rows.partition_point(|row| row.pid < first);
        let end = rows.len();
        rows.resize(end + MODEL_COUNT, target);
        rows.copy_within(start..end, start + MODEL_COUNT);
        calls.resize(end + MODEL_COUNT, 0);
        calls.copy_within(start..end, start + MODEL_COUNT);
        for index in 0..MODEL_COUNT {
            rows[start + index] = modeled_identity(self.last, index, first);
            calls[start + index] = modeled_calls(self.last, index);
        }
        self.holder = Some(target);
        Ok(())
    }

    pub(in crate::descriptors) fn target(&self, identity: &ProcessIdentity) -> ProcessIdentity {
        match self.holder {
            Some(holder) if identity.unique_id >= MODEL_ID => holder,
            _ => *identity,
        }
    }
}

/// After startup, require every modeled lifetime on every tick in both
/// archives. Every tick must cover the same ordinary recording position.
pub fn check_models(
    parent: &Directory,
    now: &ClockReading,
    ticks: u64,
    pids: &[i32],
    counts: [u32; 2],
) -> io::Result<Vec<(Place, u64)>> {
    if !(FIRST..=u64_from_usize(TICKS_MAX)).contains(&ticks) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let first = first_free(&pids.iter().copied()).ok_or(io::ErrorKind::InvalidInput)?;
    let mut places = Vec::with_capacity(TICKS_MAX);
    for (source, count) in [Source::Files, Source::Network].into_iter().zip(counts) {
        let mut next = FIRST;
        check_counts(parent, source, now, |place, sampled, rows| {
            if place.tick < FIRST {
                return true;
            }
            if place.tick != next || next > ticks {
                return false;
            }
            if source == Source::Files {
                places.push((place, sampled));
            } else if usize::try_from(next - FIRST)
                .ok()
                .and_then(|i| places.get(i))
                != Some(&(place, sampled))
            {
                return false;
            }
            let actual = rows
                .iter()
                .filter(|(row, _)| row.unique_id >= MODEL_ID)
                .copied();
            let expected = (0..MODEL_COUNT).map(|i| (modeled_identity(next, i, first), count));
            if !actual.eq(expected) {
                return false;
            }
            next += 1;
            true
        })
        .map_err(|error| {
            io::Error::other(format!("{source:?} model check at tick {next}: {error:?}"))
        })?;
        if next <= ticks {
            return Err(io::Error::other(format!(
                "{source:?} model archive ends before tick {next}"
            )));
        }
    }
    Ok(places)
}
