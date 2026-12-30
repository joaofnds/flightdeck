//! A run followed by ticks. Each observation names a list by its first-use ordinal.
//! Only that first occurrence carries the process image and rows. Encoding a suffix
//! therefore drops every unused list and renumbers every surviving reference.
use super::{
    Access, Error, Interval, Observation, PROCESSES_MAX, Place, ProcessIdentity, Report, Sample,
    Source,
};
use crate::compression::{Compressor, Decompressor};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::lifecycle::sensitive::descriptors::read_count;
use crate::lifecycle::sensitive::storage::MINUTE_MAX;
use crate::open_file::Rows;
use std::collections::HashMap;

mod owners;
use owners::Owners;

const DECODED_MAX: usize = 8 * 1024 * 1024;

const OWNER: usize = 4 + 8 + 4 + 8;
const OBSERVATION: usize = 4 + Report::BYTES;
const TICK: usize = 4 + 5 * 8 + 4;
const UNSEEN: u32 = u32::MAX;
const _: () = assert!(DECODED_MAX < 1 << u32::BITS);

pub(super) struct Tick<'a> {
    pub place: Place,
    pub sampled_ns: u64,
    pub interval: Interval,
    pub processes: Vec<Observation<'a>>,
}

// Scratch is reserved before publication. Busy lets the worker retry the
// same batch. Storage could mean a rename succeeded before a failed sync.
fn scratch(size: usize) -> Result<Rows<u8>, Error> {
    Rows::mapped(size).map_err(|_| Error::Busy)
}

pub(super) fn pack(source: Source, samples: &[impl super::Input]) -> Result<Vec<u8>, Error> {
    let first = samples.first().ok_or(Error::Expired)?.sample();
    let mut bytes = scratch(DECODED_MAX)?;
    bytes.extend_from_slice(&first.place.run);
    let mut lists = Lists::default();
    // Only a shared immutable table makes an index mean the same observation
    // across ticks. Cache at most one full tick's worth of ordinals.
    let mut ordinals = if samples.len() > 1 && samples[0].indexes().is_some() {
        vec![UNSEEN; first.processes.len().min(PROCESSES_MAX)]
    } else {
        Vec::new()
    };

    for input in samples {
        let sample = input.sample();
        let count = input.count();
        if count > PROCESSES_MAX || bytes.len() > DECODED_MAX - TICK {
            return Err(Error::Full);
        }

        bytes.extend_from_slice(&sample.place.part.to_le_bytes());
        for value in [
            sample.place.tick,
            sample.place.wall_ns,
            sample.sampled_ns,
            sample.interval.first_ns,
            sample.interval.last_ns,
        ] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&u32_from_usize(count).to_le_bytes());
        pack_processes(
            source,
            input,
            &mut bytes,
            &mut lists,
            first.processes,
            &mut ordinals,
        )?;
    }

    let mut packed = vec![0; MINUTE_MAX];
    packed[..4].copy_from_slice(&u32_from_usize(bytes.len()).to_le_bytes());
    let length = Compressor::new(1, DECODED_MAX)
        .compress(&bytes, &mut packed[4..])
        .map_err(|_| Error::Full)?;
    packed.truncate(length.strict_add(4));

    Ok(packed)
}

/// The ordinal of every list written so far, with its process.
#[derive(Default)]
struct Lists<'a> {
    ordinals: HashMap<([u8; OWNER], &'a [u8]), u32>,
    /// The ordinal by where the rows lie and how many there are. The ticks of a decoded minute
    /// borrow the same rows, so a trim neither reads nor hashes them again at each tick.
    borrowed: HashMap<([u8; OWNER], *const [u8], u32), u32>,
    owners: Owners,
}

fn pack_processes<'a>(
    source: Source,
    input: &'a impl super::Input,
    bytes: &mut Rows<u8>,
    lists: &mut Lists<'a>,
    table: &[Observation<'_>],
    ordinals: &mut [u32],
) -> Result<(), Error> {
    let sample = input.sample();
    let ordinals = if std::ptr::eq(sample.processes, table) {
        ordinals
    } else {
        &mut []
    };
    lists.owners.begin_tick();
    for position in 0..input.count() {
        let index = input
            .indexes()
            .map_or(position, |indexes| usize_from_u32(indexes[position]));
        let process = sample.processes.get(index).ok_or(Error::Damaged)?;
        if process.rows.len() > DECODED_MAX || bytes.len() > DECODED_MAX - OBSERVATION {
            return Err(Error::Full);
        }

        let report = process.report(sample.interval);
        let next = u32_from_usize(lists.ordinals.len());
        let mut ordinal = ordinals.get(index).copied().unwrap_or(UNSEEN);
        if ordinal == UNSEEN {
            report.validate_counts()?;
            let owner = owner(&process.identity);
            let borrowed = (owner, std::ptr::from_ref(process.rows), process.count);
            ordinal = if let Some(&known) = lists.borrowed.get(&borrowed) {
                known
            } else {
                report.validate_rows(source, process.rows)?;
                let known = *lists.ordinals.entry((owner, process.rows)).or_insert(next);
                if known == next {
                    lists.owners.add_list(&process.identity)?;
                }
                lists.borrowed.insert(borrowed, known);
                known
            };
            if let Some(slot) = ordinals.get_mut(index) {
                *slot = ordinal;
            }
        }

        lists.owners.place(ordinal)?;
        bytes.extend_from_slice(&ordinal.to_le_bytes());
        bytes.extend_from_slice(&report.encoded());
        if ordinal == next {
            let length = process.rows.len().strict_add(OWNER + 4);
            if bytes.len().strict_add(length) > DECODED_MAX {
                return Err(Error::Full);
            }

            bytes.extend_from_slice(&owner(&process.identity));
            bytes.extend_from_slice(&u32_from_usize(process.rows.len()).to_le_bytes());
            bytes.extend_from_slice(process.rows);
        }
    }

    Ok(())
}

fn owner(identity: &ProcessIdentity) -> [u8; OWNER] {
    let mut bytes = [0; OWNER];
    bytes[..4].copy_from_slice(&identity.pid.to_le_bytes());
    bytes[4..12].copy_from_slice(&identity.unique_id.to_le_bytes());
    bytes[12..16].copy_from_slice(&identity.pid_version.to_le_bytes());
    bytes[16..].copy_from_slice(&identity.start_awake_ns.to_le_bytes());

    bytes
}

pub(super) fn unpack(mut input: &[u8]) -> Result<Rows<u8>, Error> {
    let size = usize_from_u32(read_count(&mut input)?);
    if size == 0 || size > DECODED_MAX {
        return Err(Error::Damaged);
    }

    let mut bytes = scratch(size)?;
    bytes.resize(size, 0);
    Decompressor::new()
        .decompress(input, &mut bytes)
        .map_err(|_| Error::Damaged)?;

    Ok(bytes)
}

impl Tick<'_> {
    pub(super) fn sample(&self) -> Sample<'_> {
        Sample {
            place: self.place,
            sampled_ns: self.sampled_ns,
            interval: self.interval,
            processes: &self.processes,
        }
    }
}

pub(super) fn decode<'a>(
    source: Source,
    state: &Access,
    key: u64,
    input: &'a [u8],
) -> Result<Vec<Tick<'a>>, Error> {
    read_ticks(source, state, key, input, Keep::All)
}

/// Every read validates the whole minute. Only lookups and a cut
/// inside the minute need the processes after validation.
#[derive(Clone, Copy)]
pub(super) enum Keep {
    All,
    None,
    Suffix,
}

pub(super) fn read_ticks<'a>(
    source: Source,
    state: &Access,
    key: u64,
    mut input: &'a [u8],
    keep: Keep,
) -> Result<Vec<Tick<'a>>, Error> {
    let run = take(&mut input)?;
    let mut ticks = Vec::new();
    let mut lists = Vec::new();
    let mut owners = Owners::default();
    let mut trimming = false;
    for _ in 0..60 {
        if input.is_empty() {
            break;
        }

        let place = Place {
            run,
            boot: state.boot,
            part: read_count(&mut input)?,
            tick: u64::from_le_bytes(take(&mut input)?),
            wall_ns: u64::from_le_bytes(take(&mut input)?),
        };
        let sampled_ns = u64::from_le_bytes(take(&mut input)?);
        let interval = Interval {
            first_ns: u64::from_le_bytes(take(&mut input)?),
            last_ns: u64::from_le_bytes(take(&mut input)?),
        };
        let count = usize_from_u32(read_count(&mut input)?);
        if count == 0 || count > PROCESSES_MAX || input.len() < count.strict_mul(OBSERVATION) {
            return Err(Error::Damaged);
        }

        let expired = interval.first_ns < state.earliest_ns;
        trimming |= expired;
        let retain = match keep {
            Keep::All => true,
            Keep::None => false,
            Keep::Suffix => trimming && !expired,
        };
        let mut processes = Vec::with_capacity(if retain { count } else { 0 });
        owners.begin_tick();
        for _ in 0..count {
            let process = decode_process(source, interval, &mut lists, &mut owners, &mut input)?;
            if retain {
                processes.push(process);
            }
        }
        ticks.push(Tick {
            place,
            sampled_ns,
            interval,
            processes,
        });
    }

    let samples: Vec<_> = ticks.iter().map(Tick::sample).collect();
    if !input.is_empty() || super::check_times(state, &samples).map_err(|_| Error::Damaged)? != key
    {
        return Err(Error::Damaged);
    }

    Ok(ticks)
}

fn decode_process<'a>(
    source: Source,
    interval: Interval,
    lists: &mut Vec<Observation<'a>>,
    owners: &mut Owners,
    input: &mut &'a [u8],
) -> Result<Observation<'a>, Error> {
    let ordinal = read_count(input)?;
    let index = usize_from_u32(ordinal);
    let report = Report::read(interval.first_ns, input)?;
    report.validate_counts()?;
    if index == lists.len() {
        let identity = ProcessIdentity {
            pid: i32::from_le_bytes(take(input)?),
            unique_id: u64::from_le_bytes(take(input)?),
            pid_version: i32::from_le_bytes(take(input)?),
            start_awake_ns: u64::from_le_bytes(take(input)?),
        };
        let length = usize_from_u32(read_count(input)?);
        let rows = input.split_off(..length).ok_or(Error::Damaged)?;
        report.validate_rows(source, rows)?;
        owners.add_list(&identity)?;
        lists.push(Observation {
            identity,
            rows,
            coverage: report.coverage,
            count: report.count,
        });
    }

    let list = lists.get(index).ok_or(Error::Damaged)?;
    owners.place(ordinal)?;
    if list.count != report.count {
        return Err(Error::Damaged);
    }

    Ok(Observation {
        identity: list.identity,
        rows: list.rows,
        coverage: report.coverage,
        count: report.count,
    })
}

fn take<const SIZE: usize>(input: &mut &[u8]) -> Result<[u8; SIZE], Error> {
    let (value, rest) = input.split_first_chunk().ok_or(Error::Damaged)?;
    *input = rest;

    Ok(*value)
}
