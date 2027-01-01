//! Evidence behind a whole-Mac line and losses that affect an entire tick.
use super::{LINES_MAX, Line, SecondReadings, line_readings, reading_value, readings_of};
use crate::Refusal;
use crate::column::{Entry, FORM_NAMES};
use crate::convert::{u64_from_usize, usize_from_u32, usize_from_u64};
use crate::machine::code;
use crate::read::{Evidence, Losses};
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer};

pub(crate) const LOSS_READINGS: [u16; 7] = [
    code("interfaces_seen"),
    code("interfaces_left_out"),
    code("disks_left_out"),
    code("machine_values_left_out"),
    code("process_rows_left_out"),
    code("processes_refused"),
    code("processes_gone"),
];

impl SecondReadings<'_> {
    fn count(&self, reading: u16, result: &mut Evidence) -> u64 {
        if !self.refused.contains(&reading) {
            let Some(value) = reading_value(self.machine, reading) else {
                return 0;
            };
            if let Ok(count) = u32::try_from(value) {
                return u64::from(count);
            }
        }
        result.refused = result.refused.strict_add(1);
        0
    }

    pub(crate) fn process_losses(&self) -> Losses {
        // A PID that disappeared or refused the sweep never supplied a process row.
        let mut anyone = Evidence::default();
        anyone.dropped = self.count(code("process_rows_left_out"), &mut anyone);
        anyone.missing = self.count(code("processes_gone"), &mut anyone);

        let mut refused = Evidence::default();
        let processes = self.count(code("processes_refused"), &mut refused);
        Losses {
            anyone,
            processes_refused: refused.refused.strict_add(processes),
        }
    }

    pub(crate) fn machine_evidence(&self, measured: bool) -> Evidence {
        let mut result = Evidence {
            measured: u64::from(measured),
            missing: u64::from(!measured),
            ..Evidence::default()
        };
        result.dropped = self.count(code("machine_values_left_out"), &mut result);
        result
    }

    pub(crate) fn evidence(&self, line: Line, measured: bool) -> Evidence {
        let mut result = self.machine_evidence(measured);
        let readings = line_readings(line);
        if matches!(
            line,
            Line::NetworkReceived
                | Line::NetworkSent
                | Line::NetworkReceivedPackets
                | Line::NetworkSentPackets
                | Line::NetworkReceiveErrors
                | Line::NetworkSendErrors
                | Line::NetworkReceivedSent
        ) {
            let present = readings.iter();
            let present = present.map(|&reading| readings_of(self.machine, reading).len());
            let present = u64_from_usize(present.min().unwrap_or(0));
            result.measured = if measured { present } else { 0 };
            let expected = self
                .count(code("interfaces_seen"), &mut result)
                .max(present)
                .max(1);
            result.missing = expected.strict_sub(result.measured);
            result.dropped = result
                .dropped
                .strict_add(self.count(code("interfaces_left_out"), &mut result));
        } else if readings.contains(&code("disk_failed")) {
            let disks = readings_of(self.machine, code("disk_failed"));
            let failed = disks.iter().filter(|disk| disk.value != 0).count();
            let mut refused = u64_from_usize(failed);
            if reading_value(self.machine, code("disks_scan_state")).is_some_and(|state| state != 0)
            {
                refused = refused.strict_add(1);
            }
            if refused > 0 {
                result.refused = result.refused.strict_add(refused);
                result.missing = 0;
            }
            result.dropped = result
                .dropped
                .strict_add(self.count(code("disks_left_out"), &mut result));
        }
        result
    }
}

pub(crate) const PERIOD_COUNTS: u64 = 5 << 56;
const ROWS: usize = LINES_MAX + 1;
const SPANS: usize = 360;
const _: () = assert!(ROWS * (2 + 5 * SPANS) * VARINT_BYTES_MAX <= crate::bounds::COLUMN_BYTES_MAX);

/// A line may not exist in every input. An absent instance adds one missing
/// observation per tick, computed from the file's totals after merging.
#[derive(Clone, Copy, Default)]
pub(crate) struct Count {
    pub(crate) ticks: u64,
    pub(crate) evidence: Evidence,
}

impl Count {
    pub(crate) fn merge(&mut self, other: &Self) -> Result<(), Refusal> {
        self.ticks = self.ticks.checked_add(other.ticks).ok_or(Refusal)?;
        self.evidence.merge(&other.evidence)
    }
}

/// One row per line at the finest saved level. The first, unnamed row records
/// process losses even when every process row was dropped.
pub struct Counts {
    spans: usize,
    rows: Vec<(Option<Line>, usize)>,
    cells: Vec<Count>,
}

impl Counts {
    pub(crate) fn new(spans: usize) -> Self {
        assert!(spans <= SPANS);
        Self {
            spans,
            rows: Vec::with_capacity(ROWS),
            cells: Vec::with_capacity(ROWS.strict_mul(spans)),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.cells.clear();
        self.rows.clear();
    }

    pub(crate) fn add(
        &mut self,
        line: Option<Line>,
        span: usize,
        count: &Count,
    ) -> Result<(), Refusal> {
        assert!(span < self.spans);
        let start = match self.rows.binary_search_by_key(&line, |row| row.0) {
            Ok(index) => self.rows[index].1,
            Err(index) => {
                if self.rows.len() >= ROWS {
                    return Err(Refusal);
                }
                let start = self.cells.len();
                self.cells
                    .resize(start.strict_add(self.spans), Count::default());
                self.rows.insert(index, (line, start));
                start
            }
        };
        self.cells[start.strict_add(span)].merge(count)
    }

    pub(crate) fn write(&self, writer: &mut Writer<'_>) -> Result<usize, Refusal> {
        for &row in &self.rows {
            self.write_row(row, writer)?;
        }
        Ok(self.rows.len())
    }

    fn write_row(
        &self,
        (line, start): (Option<Line>, usize),
        writer: &mut Writer<'_>,
    ) -> Result<usize, Refusal> {
        writer.unsigned(line.map_or(0, |key| u64::from(key.code())))?;
        writer.unsigned(line.map_or(0, |key| u64::from(key.instance())))?;
        for cell in &self.cells[start..start.strict_add(self.spans)] {
            writer.unsigned(cell.ticks)?;
            if cell.ticks > 0 {
                writer.unsigned(cell.evidence.measured)?;
                writer.unsigned(cell.evidence.missing)?;
                writer.unsigned(cell.evidence.refused)?;
                writer.unsigned(cell.evidence.dropped)?;
            }
        }
        Ok(1)
    }

    /// Takes in the counts of an hour's minute `place`, one of each ten seconds.
    pub(crate) fn take_minute(&mut self, place: usize, minute: &Self) -> Result<(), Refusal> {
        assert_eq!(self.spans, crate::minute::SPANS.strict_mul(60));
        assert_eq!(minute.spans, crate::minute::SPANS);
        let start = place.strict_mul(minute.spans);
        for &(line, cells) in &minute.rows {
            for (span, count) in minute.cells[cells..][..minute.spans].iter().enumerate() {
                self.add(line, start.strict_add(span), count)?;
            }
        }
        Ok(())
    }

    /// Takes in the counts of a day's hour `place`, whose column is `column`, into the coarser
    /// spans of the day.
    pub(crate) fn take_hour(
        &mut self,
        place: usize,
        column: (Entry, &[u8]),
    ) -> Result<(), Refusal> {
        let within = self
            .spans
            .strict_div(usize_from_u64(crate::period::Period::Day.places()));
        let start = place.strict_mul(within);
        each(column, SPANS, |line, index, count| {
            let span = index.strict_mul(within).strict_div(SPANS); // floors
            self.add(line, start.strict_add(span), count)
        })
    }
}

pub(crate) fn each(
    (entry, bytes): (Entry, &[u8]),
    spans: usize,
    mut take: impl FnMut(Option<Line>, usize, &Count) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let rows = usize_from_u32(entry.value_count);
    if entry.form != FORM_NAMES || !(1..=ROWS).contains(&rows) || spans > SPANS {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    let mut previous = None;
    for row in 0..rows {
        let code = u16::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
        let instance = cursor.unsigned_u32()?;
        let line = if row == 0 && code == 0 && instance == 0 {
            None
        } else {
            let current = Line::of(code, instance).ok_or(Refusal)?;
            if row == 0 || previous >= Some(current) {
                return Err(Refusal);
            }
            previous = Some(current);
            Some(current)
        };
        for span in 0..spans {
            let ticks = u64::from(cursor.unsigned_u32()?);
            if ticks == 0 {
                continue;
            }
            let evidence = Evidence {
                measured: cursor.unsigned()?,
                missing: cursor.unsigned()?,
                refused: cursor.unsigned()?,
                dropped: cursor.unsigned()?,
            };
            let max = ticks.checked_mul(1 << 33).ok_or(Refusal)?;
            if [
                evidence.measured,
                evidence.missing,
                evidence.refused,
                evidence.dropped,
            ]
            .iter()
            .any(|&value| value > max)
            {
                return Err(Refusal);
            }
            take(line, span, &Count { ticks, evidence })?;
        }
    }
    if !cursor.is_empty() {
        return Err(Refusal);
    }
    Ok(())
}
