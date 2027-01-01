//! The rows of a minute's processes and coalitions, from the columns of either layout
//! (docs/recording-format.md, The rows): which seconds each owner has a row in, what each row
//! withholds, and each reading's values, owner by owner and each owner's by its seconds.
use super::older::{self, ReadingValues};
use super::processes::seconds_read;
use super::status::{RowStatus, StatusReader};
use super::values::ValuesReader;
use super::{Format, MinuteFile, ids};
use crate::bounds::{
    COALITION_ROWS_MAX, PROCESS_ROWS_MAX, SECOND_COALITIONS_MAX, SECOND_PROCESSES_MAX, SECONDS_MAX,
};
use crate::convert::usize_from_u32;
use crate::read_at::ReadAt;
use crate::second::{
    COALITION_CPU_NS, COALITION_FASTEST_NS, COALITION_FOOTPRINT_BYTES,
    COALITION_NETWORK_RECEIVED_BYTES, COALITION_NETWORK_SENT_BYTES, COALITION_READINGS, FASTEST_NS,
    NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES, PROCESS_READINGS, SYSTEM_NS, USER_NS,
    coalition_gauge, process_gauge,
};
use crate::sparse::Codes;
use crate::{ReadError, Refusal};

/// The kinds of owner a minute holds rows of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Process,
    Coalition,
}

impl RowKind {
    /// The most rows of the kind a file holds, and the most one second does.
    fn rows_max(self) -> [usize; 2] {
        match self {
            Self::Process => [PROCESS_ROWS_MAX, SECOND_PROCESSES_MAX],
            Self::Coalition => [COALITION_ROWS_MAX, SECOND_COALITIONS_MAX],
        }
    }

    /// The readings Flightdeck came to record after the first version of the format, each with the
    /// readings it is a part of: how much of its CPU time an owner spent on the Mac's fastest
    /// cores, after 0.8.19, the memory of a coalition, after 0.8.20, and the network, after 0.8.33.
    fn later(self) -> &'static [(usize, &'static [usize])] {
        match self {
            Self::Process => &[
                (FASTEST_NS, &[USER_NS, SYSTEM_NS]),
                (NETWORK_RECEIVED_BYTES, &[]),
                (NETWORK_SENT_BYTES, &[]),
            ],
            Self::Coalition => &[
                (COALITION_FASTEST_NS, &[COALITION_CPU_NS]),
                (COALITION_FOOTPRINT_BYTES, &[]),
                (COALITION_NETWORK_RECEIVED_BYTES, &[]),
                (COALITION_NETWORK_SENT_BYTES, &[]),
            ],
        }
    }

    /// Whether reading `reading` is a gauge.
    pub(super) fn gauge(self, reading: usize) -> bool {
        match self {
            Self::Process => process_gauge(reading),
            Self::Coalition => coalition_gauge(reading),
        }
    }
}

/// The rows of one kind of owner a read placed: each owner's seconds, and what each row
/// withholds.
#[derive(Default)]
pub(super) struct RowsPlaced {
    pub(super) presence: Vec<u128>,
    pub(super) statuses: Vec<RowStatus>,
}

/// The seconds a bitmap of seconds holds, from the first.
pub(super) fn seconds_of(bitmap: u128) -> impl Iterator<Item = usize> {
    let mut left = bitmap;
    std::iter::from_fn(move || {
        if left == 0 {
            return None;
        }
        let second = usize_from_u32(left.trailing_zeros());
        left &= left.strict_sub(1);
        Some(second)
    })
}

impl MinuteFile {
    /// Reads which seconds each of `owners` owners of `kind` has a row in, and what each row
    /// withholds, into `placed`. Refuses more rows than the format's bounds.
    pub(super) fn rows_place(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        kind: RowKind,
        owners: usize,
        placed: &mut RowsPlaced,
    ) -> Result<(), ReadError> {
        let seconds = self.header.seconds;
        let RowsPlaced { presence, statuses } = placed;
        presence.clear();
        statuses.clear();
        match self.format {
            Format::Older => {
                let column = self.column(source, older::ids::presence(kind))?;
                older::presence_decode(column, owners, seconds, presence)?;
            }
            Format::Current => {
                let mut codes = self.codes(source, ids::row_seconds(kind))?;
                seconds_read(&mut codes, owners, seconds, presence)?;
                codes.end()?;
            }
        }
        let rows = rows_counted(kind, presence)?;
        match (self.format, kind) {
            (Format::Older, _) => {
                statuses.resize(rows, RowStatus::default());
                let column = self.column(source, older::ids::absences(kind))?;
                older::absences_decode(column, older::readings(kind), statuses)?;
                if kind == RowKind::Process {
                    let column = self.column(source, older::ids::ATTRIBUTIONS)?;
                    older::attributions_decode(column, statuses)?;
                }
            }
            (Format::Current, RowKind::Process) => {
                let codes = self.codes(source, ids::row_statuses(kind))?;
                statuses_read(
                    codes,
                    StatusReader::<PROCESS_READINGS>::default(),
                    rows,
                    statuses,
                )?;
            }
            (Format::Current, RowKind::Coalition) => {
                let codes = self.codes(source, ids::row_statuses(kind))?;
                let reader = StatusReader::<COALITION_READINGS>::default();
                statuses_read(codes, reader, rows, statuses)?;
            }
        }
        for &(reading, whole) in kind.later() {
            if !self.holds_values(kind, reading) {
                for status in &mut *statuses {
                    status.withhold_part(reading, whole);
                }
            }
        }
        Ok(())
    }

    /// Whether the file is of a version that kept the memory of the coalitions whose processes
    /// macOS refuses, which Flightdeck 0.8.20 and before did not.
    pub(super) fn holds_coalition_footprints(&self) -> bool {
        self.holds_values(RowKind::Coalition, COALITION_FOOTPRINT_BYTES)
    }

    /// Whether the file holds reading `reading` of the owners of `kind`, for one that Flightdeck
    /// came to record after the first version of the format.
    fn holds_values(&self, kind: RowKind, reading: usize) -> bool {
        let column = ids::row_values(kind, reading);
        self.format == Format::Current && self.columns.entry(column).is_some()
    }

    /// Hands `each` the value of reading `reading` of each row of `placed`, by the row's place,
    /// or none where the row withholds it.
    pub(super) fn rows_values(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (kind, reading): (RowKind, usize),
        placed: &RowsPlaced,
        mut each: impl FnMut(usize, Option<i64>),
    ) -> Result<(), ReadError> {
        let later = kind.later().iter().any(|&(later, _)| later == reading);
        if later && !self.holds_values(kind, reading) {
            (0..placed.statuses.len()).for_each(|place| each(place, None));
            return Ok(());
        }
        let id = match self.format {
            Format::Older => older::ids::values(kind, reading),
            Format::Current => ids::row_values(kind, reading),
        };
        let mut place = 0_usize;
        match self.format {
            Format::Older => {
                let (entry, bytes) = self.column(source, id)?;
                let present = placed.statuses.iter().filter(|status| status.has(reading));
                if usize_from_u32(entry.value_count) != present.count() {
                    return Err(ReadError::Refused);
                }
                let mut values = ReadingValues::new(bytes, kind.gauge(reading));
                for &bitmap in &placed.presence {
                    values.owner();
                    for status in &placed.statuses[place..][..usize_from_u32(bitmap.count_ones())] {
                        let held = status.has(reading);
                        each(place, if held { Some(values.next()?) } else { None });
                        place = place.strict_add(1);
                    }
                }
                values.end()?;
            }
            Format::Current => {
                let mut codes = self.codes(source, id)?;
                let mut values = ValuesReader::read(&mut codes)?;
                let least = if kind.gauge(reading) { i64::MIN } else { 0 };
                for &bitmap in &placed.presence {
                    values.owner();
                    for status in &placed.statuses[place..][..usize_from_u32(bitmap.count_ones())] {
                        let value = if status.has(reading) {
                            Some(values.value(codes.next()?)?)
                        } else {
                            None
                        };
                        // A counter never falls, so a change below zero is no reading.
                        if value.is_some_and(|value| value < least) {
                            return Err(ReadError::Refused);
                        }
                        each(place, value);
                        place = place.strict_add(1);
                    }
                }
                codes.end()?;
            }
        }
        Ok(())
    }
}

fn statuses_read<const READINGS: usize>(
    mut codes: Codes<'_>,
    mut reader: StatusReader<READINGS>,
    rows: usize,
    statuses: &mut Vec<RowStatus>,
) -> Result<(), Refusal> {
    for _ in 0..rows {
        statuses.push(reader.read(&mut codes)?);
    }
    codes.end()
}

/// How many rows the bitmaps `presence` of owners of `kind` place, refused past the bounds of a
/// file and of one second.
fn rows_counted(kind: RowKind, presence: &[u128]) -> Result<usize, Refusal> {
    let [rows_max, second_max] = kind.rows_max();
    let mut rows = 0_usize;
    let mut counts = [0_usize; SECONDS_MAX];
    for &bitmap in presence {
        for second in seconds_of(bitmap) {
            let count = &mut counts[second];
            *count = count.strict_add(1);
        }
        rows = rows.strict_add(usize_from_u32(bitmap.count_ones()));
        if rows > rows_max {
            return Err(Refusal);
        }
    }
    if counts.iter().any(|&count| count > second_max) {
        return Err(Refusal);
    }
    Ok(rows)
}
