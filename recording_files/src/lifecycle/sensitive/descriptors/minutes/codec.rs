//! A run followed by ticks. Each observation names a list by its first-use ordinal.
//! Only that first occurrence carries the process image and rows. Encoding a suffix
//! therefore drops every unused list and renumbers every surviving reference.
use super::{Access, Error, Interval, Observation, Place, ProcessIdentity, Report, Sample, Source};
use crate::compression::{Compressor, Decompressor};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::lifecycle::sensitive::descriptors::read_count;
use crate::lifecycle::sensitive::storage::MINUTE_MAX;
use std::collections::{HashMap, HashSet};

const DECODED_MAX: usize = 8 * 1024 * 1024;
const PROCESSES_MAX: usize = 12_000;
const OWNER: usize = 4 + 8 + 4 + 8;
const OBSERVATION: usize = 4 + 5 * 4 + 1;
const TICK: usize = 4 + 5 * 8 + 4;

pub(super) struct Tick<'a> {
    pub place: Place,
    pub sampled_ns: u64,
    pub interval: Interval,
    pub processes: Vec<Observation<'a>>,
}

pub(super) fn pack(source: Source, samples: &[Sample<'_>]) -> Result<Vec<u8>, Error> {
    let mut bytes = samples.first().ok_or(Error::Expired)?.place.run.to_vec();
    let mut lists = HashMap::new();
    for sample in samples {
        if sample.processes.len() > PROCESSES_MAX || bytes.len() > DECODED_MAX - TICK {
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
        bytes.extend_from_slice(&u32_from_usize(sample.processes.len()).to_le_bytes());

        let mut owners = Owners::default();
        for process in sample.processes {
            owners.insert(&process.identity)?;
            if process.rows.len() > DECODED_MAX || bytes.len() > DECODED_MAX - OBSERVATION {
                return Err(Error::Full);
            }

            let report = process.report(sample.interval);
            report.validate(source, process.rows)?;
            let owner = owner(&process.identity);
            let next = u32_from_usize(lists.len());
            let index = *lists.entry((owner, process.rows)).or_insert(next);

            bytes.extend_from_slice(&index.to_le_bytes());
            report.append(&mut bytes);
            if index == next {
                if bytes
                    .len()
                    .strict_add(OWNER + 4)
                    .strict_add(process.rows.len())
                    > DECODED_MAX
                {
                    return Err(Error::Full);
                }
                bytes.extend_from_slice(&owner);
                bytes.extend_from_slice(&u32_from_usize(process.rows.len()).to_le_bytes());
                bytes.extend_from_slice(process.rows);
            }
        }
    }

    let mut packed = vec![0; MINUTE_MAX];
    packed[..4].copy_from_slice(&u32_from_usize(bytes.len()).to_le_bytes());
    let length = Compressor::new(1, DECODED_MAX)
        .compress(&bytes, &mut packed[4..])
        .map_err(|_| Error::Full)?;
    packed.truncate(length.strict_add(4));

    Ok(packed)
}

fn owner(identity: &ProcessIdentity) -> [u8; OWNER] {
    let mut bytes = [0; OWNER];
    bytes[..4].copy_from_slice(&identity.pid.to_le_bytes());
    bytes[4..12].copy_from_slice(&identity.unique_id.to_le_bytes());
    bytes[12..16].copy_from_slice(&identity.pid_version.to_le_bytes());
    bytes[16..].copy_from_slice(&identity.start_awake_ns.to_le_bytes());

    bytes
}

#[derive(Default)]
struct Owners {
    pids: HashSet<i32>,
    unique: HashSet<u64>,
}

impl Owners {
    fn insert(&mut self, identity: &ProcessIdentity) -> Result<(), Error> {
        if identity.pid <= 0
            || identity.unique_id == 0
            || !self.pids.insert(identity.pid)
            || !self.unique.insert(identity.unique_id)
        {
            return Err(Error::Damaged);
        }

        Ok(())
    }
}

pub(super) fn unpack(mut input: &[u8]) -> Result<Vec<u8>, Error> {
    let size = usize_from_u32(read_count(&mut input)?);
    if size > DECODED_MAX {
        return Err(Error::Damaged);
    }

    let mut bytes = vec![0; size];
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
    mut input: &'a [u8],
) -> Result<Vec<Tick<'a>>, Error> {
    let run = take(&mut input)?;
    let mut ticks = Vec::new();
    let mut lists = Vec::new();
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
        if count > PROCESSES_MAX || input.len() < count.strict_mul(OBSERVATION) {
            return Err(Error::Damaged);
        }

        let mut processes = Vec::with_capacity(count);
        let mut owners = Owners::default();
        for _ in 0..count {
            let process = decode_process(source, interval, &mut lists, &mut input)?;
            owners.insert(&process.identity)?;
            processes.push(process);
        }
        ticks.push(Tick {
            place,
            sampled_ns,
            interval,
            processes,
        });
    }

    let samples: Vec<_> = ticks.iter().map(Tick::sample).collect();
    if !input.is_empty() || super::check(state, &samples).map_err(|_| Error::Damaged)? != key {
        return Err(Error::Damaged);
    }

    Ok(ticks)
}

fn decode_process<'a>(
    source: Source,
    interval: Interval,
    lists: &mut Vec<Observation<'a>>,
    input: &mut &'a [u8],
) -> Result<Observation<'a>, Error> {
    let index = usize_from_u32(read_count(input)?);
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
        lists.push(Observation {
            identity,
            rows,
            coverage: report.coverage,
            count: report.count,
        });
    }

    let list = lists.get(index).ok_or(Error::Damaged)?;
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
