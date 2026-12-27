//! Where a seal's passes read a minute from, and the checks that every pass hands out the same one
//! (docs/recording-format.md, How a seal transposes).
use std::io;

use crate::ReadError;
use crate::Refusal;
use crate::bounds::{PROCESS_ROWS_MAX, SECOND_PROCESSES_MAX, SECONDS_MAX};
use crate::convert::{u16_from_usize, usize_from_u32};
use crate::open_file::{
    DecodedCoalition, DecodedEvent, DecodedFile, DecodedProcess, FileCoalition, FileProcess,
    OpenFileReader, OpenHeader, OpenTables, Visit,
};
use crate::read_at::ReadAt;
use crate::second::{MachineValue, NetworkBytes, NetworkRow, Series, Tick};

/// Where a seal reads a minute's seconds from, a pass at a time: each second's tick, whole-Mac
/// values, rows and events, in the order the open file holds them.
pub(crate) trait MinuteRows {
    fn pass(&mut self, visit: &mut impl Visit) -> io::Result<()>;
}

/// A decoded file hands out its seconds from memory, for tests and tools that hold a minute.
pub(crate) struct DecodedRows<'file>(pub(crate) &'file DecodedFile);

impl MinuteRows for DecodedRows<'_> {
    fn pass(&mut self, visit: &mut impl Visit) -> io::Result<()> {
        let file = self.0;
        assert_eq!(file.seconds.len(), file.tables.ticks.len());
        let of =
            |range: &std::ops::Range<u32>| usize_from_u32(range.start)..usize_from_u32(range.end);
        let mut network = file.network.as_slice();
        for (second, &tick) in file.seconds.iter().zip(&file.tables.ticks) {
            visit.second(tick)?;
            for &value in &file.machine[of(&second.machine)] {
                visit.machine(value)?;
            }
            for row in &file.process_rows[of(&second.processes)] {
                visit.process_row(row)?;
            }
            while let Some((row, rest)) = network.split_first() {
                if row.row >= second.processes.end {
                    break;
                }

                visit.network(&NetworkRow {
                    row: row.row.checked_sub(second.processes.start).ok_or(Refusal)?,
                    bytes: row.bytes,
                })?;
                network = rest;
            }
            for row in &file.coalition_rows[of(&second.coalitions)] {
                visit.coalition_row(row)?;
            }
            for event in &file.events[of(&second.events)] {
                visit.event(event)?;
            }
            visit.second_end()?;
        }
        if !network.is_empty() {
            return Err(Refusal.into());
        }

        Ok(())
    }
}

/// An open file hands out its seconds by reading its first `whole_length` bytes again, which
/// the read of its tables found whole, each pass.
pub(super) struct OpenFileRows<'pass, Source: ReadAt + ?Sized> {
    pub(super) reader: &'pass mut OpenFileReader,
    pub(super) source: &'pass Source,
    pub(super) whole_length: u64,
}

impl<Source: ReadAt + ?Sized> MinuteRows for OpenFileRows<'_, Source> {
    fn pass(&mut self, visit: &mut impl Visit) -> io::Result<()> {
        self.reader.replay(self.source, self.whole_length, visit)
    }
}

/// Rows whose every pass must hand out the seconds of `ticks`, in their order, and no other, so
/// a file that changed between the read of its tables and a pass fails the seal.
pub(super) struct TicksChecked<'pass, Rows: MinuteRows> {
    pub(super) rows: &'pass mut Rows,
    pub(super) tables: &'pass OpenTables,
    pub(super) network: NetworkStaged,
    pub(super) census: bool,
}

impl<Rows: MinuteRows> MinuteRows for TicksChecked<'_, Rows> {
    fn pass(&mut self, visit: &mut impl Visit) -> io::Result<()> {
        let mut checked = TickCheck {
            tables: self.tables,
            seconds: 0,
            network: &mut self.network,
            census: self.census,
            readings: 0,
            visit,
        };
        self.rows.pass(&mut checked)?;
        if checked.seconds != self.tables.ticks.len()
            || checked.readings != checked.network.rows.len()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }

        self.census = false;
        Ok(())
    }
}

/// A pass's visitor that refuses a second the tables do not hold in its place, and hands every
/// item on to `visit`.
struct TickCheck<'pass, Visitor: Visit> {
    tables: &'pass OpenTables,
    /// The seconds the pass has handed out.
    seconds: usize,
    network: &'pass mut NetworkStaged,
    census: bool,
    readings: usize,
    visit: &'pass mut Visitor,
}

impl<Visitor: Visit> Visit for TickCheck<'_, Visitor> {
    fn header(&mut self, header: &OpenHeader<'_>) -> Result<(), Refusal> {
        self.visit.header(header)
    }

    fn second(&mut self, tick: Tick) -> Result<(), Refusal> {
        if self.tables.ticks.get(self.seconds) != Some(&tick) {
            return Err(Refusal);
        }
        self.seconds = self.seconds.strict_add(1);
        self.network.owners.clear();
        self.visit.second(tick)
    }

    fn program(
        &mut self,
        executable_name: &[u8],
        app_path: Option<&[u8]>,
    ) -> Result<(), ReadError> {
        self.visit.program(executable_name, app_path)
    }

    fn process(&mut self, process: FileProcess) -> Result<(), ReadError> {
        self.visit.process(process)
    }

    fn coalition(&mut self, coalition: FileCoalition) -> Result<(), Refusal> {
        self.visit.coalition(coalition)
    }

    fn label(&mut self, series: Series, number: u64, text: &[u8]) -> Result<(), Refusal> {
        self.visit.label(series, number, text)
    }

    fn machine(&mut self, value: MachineValue) -> Result<(), Refusal> {
        self.visit.machine(value)
    }

    fn process_row(&mut self, row: &DecodedProcess) -> Result<(), Refusal> {
        if self.census || !self.network.rows.is_empty() {
            if self.network.owners.len() == SECOND_PROCESSES_MAX {
                return Err(Refusal);
            }

            self.network.owners.push(row.process);
        }

        self.visit.process_row(row)
    }

    fn network(&mut self, row: &NetworkRow) -> Result<(), Refusal> {
        let second = self.seconds.checked_sub(1).ok_or(Refusal)?;
        let index = usize_from_u32(row.row);
        let owner = *self.network.owners.get(index).ok_or(Refusal)?;
        let process = self
            .tables
            .processes
            .get(usize_from_u32(owner))
            .ok_or(Refusal)?;
        if !self.tables.ticks[second].has_network_interval()
            || !process.identity.can_attribute_network()
            || self.readings == PROCESS_ROWS_MAX
        {
            return Err(Refusal);
        }

        let reading = NetworkReading {
            second: u16_from_usize(second),
            row: u16_from_usize(index),
            owner,
            bytes: row.bytes,
        };
        if self.census {
            self.network.rows.push(reading);
        } else if self.network.rows.get(self.readings) != Some(&reading) {
            return Err(Refusal);
        }

        self.readings = self.readings.strict_add(1);
        Ok(())
    }

    fn coalition_row(&mut self, row: &DecodedCoalition) -> Result<(), Refusal> {
        self.visit.coalition_row(row)
    }

    fn event(&mut self, event: &DecodedEvent) -> Result<(), Refusal> {
        let index = self.seconds.checked_sub(1).ok_or(Refusal)?;
        event.check_exit(self.tables, self.tables.ticks[index].tick)?;
        self.visit.event(event)
    }

    fn second_end(&mut self) -> Result<(), Refusal> {
        self.visit.second_end()
    }
}

/// The census keeps the sparse readings in input order. Later passes must agree on both
/// the row within the tick and the process that row names.
#[derive(Default)]
pub(super) struct NetworkStaged {
    pub(super) owners: Vec<u32>,
    pub(super) rows: Vec<NetworkReading>,
}

#[derive(PartialEq, Eq)]
pub(super) struct NetworkReading {
    pub(super) owner: u32,
    pub(super) second: u16,
    row: u16,
    pub(super) bytes: NetworkBytes,
}

const _: () = {
    assert!(SECOND_PROCESSES_MAX <= 1 << 16);
    assert!(SECONDS_MAX <= 1 << 16);
    assert!(size_of::<NetworkReading>() == size_of::<NetworkRow>());
};
