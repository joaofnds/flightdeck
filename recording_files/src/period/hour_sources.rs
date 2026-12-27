//! What an hour file says of the minutes it was made from, which the seal thread asks before it
//! lets go of them and before it replaces the file (docs/recording-format.md, Retention). It takes
//! its room when it is made and reads an hour file's header and its sources alone.
use std::fs::File;

use super::sources::Source;
use super::{LeftOut, Period, PeriodHeader, header_decode, ids};
use crate::column::{ColumnFile, FORM_NAMES};
use crate::compression::Decompressor;
use crate::convert::usize_from_u32;
use crate::names::FileName;
use crate::varint::{Cursor, VARINT_BYTES_MAX};
use crate::{ReadError, Refusal};

/// The most bytes the sources of an hour take: a run and seven numbers each.
const SOURCES_BYTES_MAX: usize = 480 * (16 + 7 * VARINT_BYTES_MAX);

/// The minutes an hour file was made from.
pub(crate) struct HourSources {
    columns: ColumnFile,
    header: PeriodHeader,
    decompressor: Decompressor,
    stored: Vec<u8>,
    output: Vec<u8>,
    /// Each minute's name and inode, in the order of the names, and whether a listing found a
    /// file of its minute, run and part.
    minutes: Vec<(FileName, u64, bool)>,
}

impl HourSources {
    pub(crate) fn new() -> Self {
        assert!(Period::Hour.ranges_max() <= 480);
        let mut header = PeriodHeader::empty();
        header.totals = Period::Hour
            .levels()
            .iter()
            .map(|&level| Vec::with_capacity(Period::Hour.spans(level)))
            .collect();
        Self {
            columns: ColumnFile::new(),
            header,
            decompressor: Decompressor::new(),
            stored: Vec::with_capacity(SOURCES_BYTES_MAX),
            output: Vec::with_capacity(SOURCES_BYTES_MAX),
            minutes: Vec::with_capacity(Period::Hour.ranges_max()),
        }
    }

    /// Reads the hour file `file`, named `name`.
    pub(crate) fn read(&mut self, file: &File, name: &FileName) -> Result<(), ReadError> {
        self.minutes.clear();
        self.columns.read(file, Period::Hour.magic())?;
        header_decode(Period::Hour, self.columns.fields(), &mut self.header)?;
        name.period_check(Period::Hour, &self.header)?;
        let entry = *self.columns.entry(ids::SOURCES).ok_or(Refusal)?;
        let ranges = usize_from_u32(entry.value_count);
        let fits = [entry.stored_bytes, entry.decompressed_bytes]
            .into_iter()
            .all(|bytes| usize_from_u32(bytes) <= SOURCES_BYTES_MAX);
        if entry.form != FORM_NAMES || !fits || ranges > Period::Hour.ranges_max() {
            return Err(ReadError::Refused);
        }
        self.columns.column_read(
            file,
            &entry,
            &mut self.decompressor,
            &mut self.stored,
            &mut self.output,
        )?;
        let mut cursor = Cursor::new(&self.output);
        for _ in 0..ranges {
            let (minute, inode) = Source::read(&mut cursor)?.generation();
            self.minutes.push((minute, inode, false));
        }
        if !cursor.is_empty() {
            return Err(ReadError::Refused);
        }
        self.minutes.sort_unstable();
        self.minutes.dedup();
        Ok(())
    }

    /// Whether the file holds every reading of its minutes, none left out of its build.
    pub(crate) fn complete(&self) -> bool {
        self.header.left_out == LeftOut::default() && !self.minutes.is_empty()
    }

    /// The file's directory, as the last read checked it.
    pub(crate) fn columns(&self) -> &ColumnFile {
        &self.columns
    }

    /// Whether the file was made from the minute file `name` of inode `inode`.
    pub(crate) fn made_from(&self, name: FileName, inode: u64) -> bool {
        let found = self
            .minutes
            .binary_search_by_key(&(name, inode), |&(name, inode, _)| (name, inode));
        found.is_ok()
    }

    /// Notes that a listing found the minute file `name`.
    pub(crate) fn listed(&mut self, name: &FileName) {
        for (minute, _, listed) in &mut self.minutes {
            *listed |= minute.same_minute(name);
        }
    }

    /// Whether a minute the file was made from had no file in what `listed` was given, so nothing
    /// but this file holds its readings.
    pub(crate) fn alone(&self) -> bool {
        self.minutes.iter().any(|&(_, _, listed)| !listed)
    }
}
