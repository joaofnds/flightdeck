//! Private socket between the recorder and its same-build scanner.
//! Only appended times, lifetimes and each process's count of Unix system calls cross it. Paths and
//! sockets stay in the helper.
use super::{AppendPosition, Failure, ProcessIdentity, Second, selection::Selection};
use crate::processes::Process;
use recording_files::bounds::SECOND_PROCESSES_MAX;
use recording_files::second::Tick;
use std::io::{self, Read, Write};
use std::num::NonZeroU64;

#[cfg(feature = "incident-probe")]
mod model;
#[cfg(test)]
mod tests;
#[cfg(feature = "incident-probe")]
pub use model::{MODEL_COUNT, MODEL_ROTATION, check_models};

/// One-shot rendezvous inside the controlled history trial directory.
#[cfg(feature = "incident-probe")]
pub const EXIT_SOCKET: &str = "scan";

pub struct Start {
    pub device: u64,
    pub inode: u64,
    pub boot: u128,
    pub run: [u8; 16],
    pub files: u128,
    pub network: u128,
    pub only: Option<NonZeroU64>,
    pub model_holder: Option<NonZeroU64>,
    pub flush_ticks: u8,
}

impl Start {
    pub fn send(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&self.device.to_le_bytes())?;
        out.write_all(&self.inode.to_le_bytes())?;
        out.write_all(&self.boot.to_le_bytes())?;
        out.write_all(&self.run)?;
        out.write_all(&self.only.map_or(0, NonZeroU64::get).to_le_bytes())?;
        out.write_all(&self.model_holder.map_or(0, NonZeroU64::get).to_le_bytes())?;
        out.write_all(&self.files.to_le_bytes())?;
        out.write_all(&self.network.to_le_bytes())?;
        out.write_all(&[self.flush_ticks])
    }

    pub fn read(input: &mut impl Read) -> io::Result<Self> {
        let device = u64::from_le_bytes(read(input)?);
        let inode = u64::from_le_bytes(read(input)?);
        let boot = u128::from_le_bytes(read(input)?);
        let run = read(input)?;
        let only = NonZeroU64::new(u64::from_le_bytes(read(input)?));
        let model_holder = NonZeroU64::new(u64::from_le_bytes(read(input)?));
        let files = u128::from_le_bytes(read(input)?);
        let network = u128::from_le_bytes(read(input)?);
        let [flush_ticks @ 1..=60] = read(input)? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        #[cfg(not(feature = "incident-probe"))]
        if model_holder.is_some() || flush_ticks != 60 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            device,
            inode,
            boot,
            run,
            files,
            network,
            only,
            model_holder,
            flush_ticks,
        })
    }
}

fn read<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub struct Encoder {
    selection: Selection,
    only: Option<NonZeroU64>,
}

const COUNT_AT: usize = 28;
const HEADER_BYTES: usize = 49;
const IDENTITY_BYTES: usize = 24;
const PROCESS_BYTES: usize = IDENTITY_BYTES + size_of::<i32>();
/// Stands in a sample for a count the recorder has not read. The kernel's own never falls below 0.
const CALLS_UNREAD: i32 = -1;

impl Encoder {
    #[must_use]
    pub fn new(boot: u128, only: Option<NonZeroU64>) -> Self {
        Self {
            selection: Selection::new(boot),
            only,
        }
    }

    #[must_use]
    pub fn buffer() -> Vec<u8> {
        Vec::with_capacity(HEADER_BYTES + PROCESS_BYTES * SECOND_PROCESSES_MAX)
    }

    /// `readings` are those of the sweep that found the processes of `second`, in order of pid.
    pub fn encode(
        &mut self,
        position: AppendPosition,
        second: &Second,
        readings: &[Process],
        bytes: &mut Vec<u8>,
    ) -> io::Result<()> {
        let place = self
            .selection
            .select(position, second)
            .ok_or(io::ErrorKind::InvalidData)?;
        let rows = &mut self.selection.processes;
        if let Some(only) = self.only {
            rows.retain(|row| row.unique_id == only.get());
        }
        let count = u32::try_from(rows.len()).map_err(|_| io::ErrorKind::InvalidData)?;
        bytes.clear();
        bytes.extend_from_slice(&place.tick.to_le_bytes());
        bytes.extend_from_slice(&place.wall_ns.to_le_bytes());
        bytes.extend_from_slice(&second.tick.continuous_ns.to_le_bytes());
        bytes.extend_from_slice(&place.part.to_le_bytes());
        assert_eq!(bytes.len(), COUNT_AT);
        bytes.extend_from_slice(&count.to_le_bytes());
        bytes.extend_from_slice(&second.tick.awake_ns.to_le_bytes());
        bytes.extend_from_slice(&second.tick.elapsed_ns.unwrap_or(0).to_le_bytes());
        bytes.push(second.tick.sources);
        assert_eq!(bytes.len(), HEADER_BYTES);
        let mut readings = readings.iter().peekable();
        for row in rows {
            while readings.next_if(|reading| reading.pid < row.pid).is_some() {}
            let calls = readings
                .next_if(|reading| reading.pid == row.pid)
                .map_or(CALLS_UNREAD, |reading| reading.task.unix_syscalls);

            bytes.extend_from_slice(&row.pid.to_le_bytes());
            bytes.extend_from_slice(&row.pid_version.to_le_bytes());
            bytes.extend_from_slice(&row.unique_id.to_le_bytes());
            bytes.extend_from_slice(&row.start_awake_ns.to_le_bytes());
            bytes.extend_from_slice(&calls.to_le_bytes());
        }
        Ok(())
    }
}

/// Restrict a completed handoff in place. The trial must exercise selection
/// and encoding over the full sample, but only its children may reach the scanner.
pub fn restrict(
    bytes: &mut Vec<u8>,
    mut keep: impl FnMut(&ProcessIdentity) -> bool,
) -> io::Result<()> {
    let mut field = bytes.get(COUNT_AT..).ok_or(io::ErrorKind::InvalidData)?;
    let count = u32::from_le_bytes(read(&mut field)?);
    if crate::usize_from_u32(count) > SECOND_PROCESSES_MAX
        || bytes.len() != HEADER_BYTES + PROCESS_BYTES * crate::usize_from_u32(count)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut end = HEADER_BYTES;
    let mut kept = 0_u32;
    for offset in (HEADER_BYTES..bytes.len()).step_by(PROCESS_BYTES) {
        let row = identity(&mut &bytes[offset..offset + IDENTITY_BYTES])?;
        if keep(&row) {
            bytes.copy_within(offset..offset + PROCESS_BYTES, end);
            end += PROCESS_BYTES;
            kept += 1;
        }
    }
    bytes[COUNT_AT..COUNT_AT + 4].copy_from_slice(&kept.to_le_bytes());
    bytes.truncate(end);
    Ok(())
}

fn identity(input: &mut impl Read) -> io::Result<ProcessIdentity> {
    Ok(ProcessIdentity {
        pid: i32::from_le_bytes(read(input)?),
        pid_version: i32::from_le_bytes(read(input)?),
        unique_id: u64::from_le_bytes(read(input)?),
        start_awake_ns: u64::from_le_bytes(read(input)?),
    })
}

/// A zero tick explicitly closes the stream. EOF anywhere else is a failed handoff.
pub struct Samples {
    rows: Vec<ProcessIdentity>,
    /// The Unix system calls each of `rows` had made when the recorder swept it, in their order.
    calls: Vec<i32>,
    last: u64,
    #[cfg(feature = "incident-probe")]
    holder: Option<ProcessIdentity>,
}

impl Samples {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            rows: Vec::with_capacity(SECOND_PROCESSES_MAX),
            calls: Vec::with_capacity(SECOND_PROCESSES_MAX),
            last: 0,
            #[cfg(feature = "incident-probe")]
            holder: None,
        }
    }

    pub fn read(&mut self, input: &mut impl Read) -> io::Result<Option<(Tick, u32)>> {
        self.rows.clear();
        self.calls.clear();
        #[cfg(feature = "incident-probe")]
        {
            self.holder = None;
        }
        let tick = u64::from_le_bytes(read(input)?);
        if tick == 0 {
            return Ok(None);
        }
        let wall_ns = u64::from_le_bytes(read(input)?);
        let continuous_ns = u64::from_le_bytes(read(input)?);
        let part = u32::from_le_bytes(read(input)?);
        let count = u32::from_le_bytes(read(input)?);
        if tick <= self.last || crate::usize_from_u32(count) > SECOND_PROCESSES_MAX {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let awake_ns = u64::from_le_bytes(read(input)?);
        let elapsed_ns = NonZeroU64::new(u64::from_le_bytes(read(input)?)).map(NonZeroU64::get);
        let [sources] = read(input)?;
        let mut previous = 0;
        for _ in 0..count {
            let row = identity(input)?;
            if row.pid <= previous || row.pid > crate::processes::PID_MAX || row.unique_id == 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            previous = row.pid;
            self.rows.push(row);
            self.calls.push(i32::from_le_bytes(read(input)?));
        }
        self.last = tick;
        Ok(Some((
            Tick {
                tick,
                wall_ns,
                continuous_ns,
                awake_ns,
                elapsed_ns,
                sources,
            },
            part,
        )))
    }

    #[must_use]
    pub fn rows(&self) -> &[ProcessIdentity] {
        &self.rows
    }

    /// The Unix system calls the process of `pid` had made at this sample's sweep.
    pub(super) fn calls(&self, pid: i32) -> Result<i32, Failure> {
        assert_eq!(self.rows.len(), self.calls.len());

        match self.rows.binary_search_by_key(&pid, |row| row.pid) {
            Ok(row) if self.calls[row] >= 0 => Ok(self.calls[row]),
            Ok(_) | Err(_) => Err(Failure::Unreadable),
        }
    }
}
