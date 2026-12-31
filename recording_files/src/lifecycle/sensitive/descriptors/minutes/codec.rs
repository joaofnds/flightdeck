//! A run followed by ticks. A tick says what it keeps of the processes the tick before it held and
//! writes only the others, so a process nothing changed about costs a minute one entry. An entry
//! names a list by its first-use ordinal, and only that first use carries the process image and
//! rows. Encoding a suffix therefore drops every unused list and renumbers every surviving
//! reference.
use super::{
    Access, Error, IndexedSample, Input, Interval, Observation, PROCESSES_MAX, Place,
    ProcessIdentity, Report, Sample, Source,
};
use crate::compression::{Compressor, Decompressor};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::lifecycle::sensitive::descriptors::read_count;
use crate::lifecycle::sensitive::storage::MINUTE_MAX;
use crate::open_file::Rows;

mod held;
mod lists;
mod owners;
mod view;

use held::{Held, Step};
use lists::Lists;
use view::View;

const DECODED_MAX: usize = 8 * 1024 * 1024;

const OWNER: usize = 4 + 8 + 4 + 8;
const TICK: usize = 4 + 5 * 8 + 4;
const _: () = assert!(DECODED_MAX < 1 << u32::BITS);

/// Every process the minute's entries name, and the ones each tick held.
pub(super) struct Minute<'a> {
    pub(super) processes: Vec<Observation<'a>>,
    pub(super) ticks: Vec<Tick>,
}

pub(super) struct Tick {
    pub(super) place: Place,
    pub(super) sampled_ns: u64,
    pub(super) interval: Interval,
    pub(super) indexes: Vec<u32>,
}

impl Minute<'_> {
    pub(super) fn samples(&self) -> Vec<IndexedSample<'_>> {
        self.ticks
            .iter()
            .map(|tick| IndexedSample {
                sample: Sample {
                    place: tick.place,
                    sampled_ns: tick.sampled_ns,
                    interval: tick.interval,
                    processes: &self.processes,
                },
                indexes: &tick.indexes,
            })
            .collect()
    }

    pub(super) fn processes_at(&self, tick: &Tick) -> impl Iterator<Item = &Observation<'_>> {
        tick.indexes
            .iter()
            .map(|&index| &self.processes[usize_from_u32(index)])
    }
}

// Scratch is reserved before publication. Busy lets the worker retry the
// same batch. Storage could mean a rename succeeded before a failed sync.
fn scratch(size: usize) -> Result<Rows<u8>, Error> {
    Rows::mapped(size).map_err(|_| Error::Busy)
}

pub(super) fn pack(source: Source, samples: &[impl Input]) -> Result<Vec<u8>, Error> {
    compress(&encode(source, samples)?)
}

pub(super) fn encode(source: Source, samples: &[impl Input]) -> Result<Rows<u8>, Error> {
    let first = samples.first().ok_or(Error::Expired)?.sample();
    let mut encoder = Encoder {
        source,
        bytes: scratch(DECODED_MAX)?,
        lists: Lists::default(),
        held: Held::default(),
    };
    encoder.write(&first.place.run)?;
    let mut before = View::default();
    for input in samples {
        let now = View::new(input)?;
        encoder.tick(input.sample(), &before, &now)?;
        before = now;
    }

    Ok(encoder.bytes)
}

pub(super) fn compress(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let mut packed = vec![0; MINUTE_MAX];
    packed[..4].copy_from_slice(&u32_from_usize(bytes.len()).to_le_bytes());
    let length = Compressor::new(1, DECODED_MAX)
        .compress(bytes, &mut packed[4..])
        .map_err(|_| Error::Full)?;
    packed.truncate(length.strict_add(4));

    Ok(packed)
}

struct Encoder<'a> {
    source: Source,
    bytes: Rows<u8>,
    lists: Lists<'a>,
    held: Held,
}

impl<'a> Encoder<'a> {
    fn write(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > DECODED_MAX.strict_sub(self.bytes.len()) {
            return Err(Error::Full);
        }

        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn tick(
        &mut self,
        sample: &Sample<'_>,
        before: &View<'a>,
        now: &View<'a>,
    ) -> Result<(), Error> {
        self.write(&header(sample, now.count()))?;
        self.held.begin_tick();
        let mut passed = 0;
        let mut position = 0;
        for _ in 0..now.count() {
            if position == now.count() {
                break;
            }
            let step = now.step(position, before, passed);
            assert!(step.held() > 0);

            self.write(&step.encoded())?;
            self.held.step(step)?;
            passed = passed.strict_add(step.passed());
            let added = position.strict_add(usize_from_u32(step.kept));
            position = position.strict_add(step.held());
            for process in (added..position).map(|added| now.process(added)) {
                self.add(process, sample.interval)?;
            }
        }
        assert_eq!(position, now.count());

        self.held.end_tick()?;
        Ok(())
    }

    fn add(&mut self, process: &Observation<'a>, interval: Interval) -> Result<(), Error> {
        let report = process.report(interval);
        let next = self.lists.next();
        let ordinal = self.lists.ordinal(self.source, process, &report)?;
        self.held.add(&process.identity)?;

        self.write(&ordinal.to_le_bytes())?;
        self.write(&report.encoded())?;
        if ordinal == next {
            self.write(&owner(&process.identity))?;
            self.write(&u32_from_usize(process.rows.len()).to_le_bytes())?;
            self.write(process.rows)?;
        }

        Ok(())
    }
}

fn header(sample: &Sample<'_>, count: usize) -> [u8; TICK] {
    let mut bytes = [0; TICK];
    bytes[..4].copy_from_slice(&sample.place.part.to_le_bytes());
    let times = [
        sample.place.tick,
        sample.place.wall_ns,
        sample.sampled_ns,
        sample.interval.first_ns,
        sample.interval.last_ns,
    ];
    for (field, time) in bytes[4..].as_chunks_mut::<8>().0.iter_mut().zip(times) {
        field.copy_from_slice(&time.to_le_bytes());
    }
    bytes[TICK - 4..].copy_from_slice(&u32_from_usize(count).to_le_bytes());

    bytes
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

/// Every read validates the whole minute.
pub(super) fn decode<'a>(
    source: Source,
    state: &Access,
    key: u64,
    mut input: &'a [u8],
) -> Result<Minute<'a>, Error> {
    let run = take(&mut input)?;
    let mut decoder = Decoder {
        source,
        lists: Vec::new(),
        held: Held::default(),
        processes: Vec::new(),
    };
    let mut ticks = Vec::new();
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
        ticks.push(Tick {
            place,
            sampled_ns,
            interval,
            indexes: decoder.tick(interval, &mut input)?,
        });
    }

    let minute = Minute {
        processes: decoder.processes,
        ticks,
    };
    if !input.is_empty()
        || super::check_times(state, &minute.samples()).map_err(|_| Error::Damaged)? != key
    {
        return Err(Error::Damaged);
    }

    Ok(minute)
}

struct Decoder<'a> {
    source: Source,
    lists: Vec<List<'a>>,
    held: Held,
    processes: Vec<Observation<'a>>,
}

struct List<'a> {
    identity: ProcessIdentity,
    count: u32,
    rows: &'a [u8],
}

impl<'a> Decoder<'a> {
    fn tick(&mut self, interval: Interval, input: &mut &'a [u8]) -> Result<Vec<u32>, Error> {
        let count = usize_from_u32(read_count(input)?);
        if count == 0 || count > PROCESSES_MAX {
            return Err(Error::Damaged);
        }

        self.held.begin_tick();
        for _ in 0..count {
            if self.held.count() == count {
                break;
            }
            let step = Step::read(input)?;
            if !(1..=count.strict_sub(self.held.count())).contains(&step.held()) {
                return Err(Error::Damaged);
            }

            self.held.step(step)?;
            for _ in 0..step.added {
                let process = self.process(interval, input)?;
                self.held.add(&process.identity)?;
                self.processes.push(process);
            }
        }
        assert_eq!(self.held.count(), count);

        Ok(self.held.end_tick()?.to_vec())
    }

    fn process(
        &mut self,
        interval: Interval,
        input: &mut &'a [u8],
    ) -> Result<Observation<'a>, Error> {
        let index = usize_from_u32(read_count(input)?);
        let report = Report::read(interval.first_ns, input)?;
        report.validate_counts()?;
        if index == self.lists.len() {
            let list = List::read(report.count, input)?;
            report.validate_rows(self.source, list.rows)?;
            self.lists.push(list);
        }
        let list = self.lists.get(index).ok_or(Error::Damaged)?;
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
}

impl<'a> List<'a> {
    fn read(count: u32, input: &mut &'a [u8]) -> Result<Self, Error> {
        let identity = ProcessIdentity {
            pid: i32::from_le_bytes(take(input)?),
            unique_id: u64::from_le_bytes(take(input)?),
            pid_version: i32::from_le_bytes(take(input)?),
            start_awake_ns: u64::from_le_bytes(take(input)?),
        };
        let length = usize_from_u32(read_count(input)?);
        let rows = input.split_off(..length).ok_or(Error::Damaged)?;

        Ok(Self {
            identity,
            count,
            rows,
        })
    }
}

fn take<const SIZE: usize>(input: &mut &[u8]) -> Result<[u8; SIZE], Error> {
    let (value, rest) = input.split_first_chunk().ok_or(Error::Damaged)?;
    *input = rest;

    Ok(*value)
}
