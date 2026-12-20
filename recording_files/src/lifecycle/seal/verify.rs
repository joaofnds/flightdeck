//! Read back a published minute before giving up its source. The encoded prefix commits to
//! the header CRC, and the header commits to every column's offset, length and CRC.
use std::fs::File;
use std::io;

use crate::ReadError;
use crate::bounds::PREFIX_BYTES;
use crate::column::WriteAt;
use crate::convert::{u64_from_usize, usize_from_u32};
use crate::crc::crc32c_append;
use crate::directory::Directory;
use crate::minute::{MinuteFile, MinuteHeader};
use crate::names::FileName;
use crate::open_file::{DecodedFile, OpenFileReader, OpenTables};
use crate::read_at::ReadAt;

/// With no destination, the encoder computes the expected prefix of a previous seal in place.
pub(super) struct Output<'file> {
    file: Option<&'file mut File>,
    prefix: [u8; PREFIX_BYTES],
}

impl<'file> Output<'file> {
    pub(super) fn new(file: Option<&'file mut File>) -> Self {
        Self {
            file,
            prefix: [0; PREFIX_BYTES],
        }
    }

    pub(super) fn expected(self, length: u64) -> Expected {
        Expected {
            prefix: self.prefix,
            length,
        }
    }
}

impl WriteAt for Output<'_> {
    fn write_all_at(&mut self, bytes: &[u8], offset: u64) -> io::Result<()> {
        if offset == 0 {
            self.prefix.copy_from_slice(bytes);
        }
        if let Some(file) = &mut self.file {
            file.write_all_at(bytes, offset)?;
        }
        Ok(())
    }
}

pub(super) struct Expected {
    prefix: [u8; PREFIX_BYTES],
    length: u64,
}

pub(super) struct Verification {
    minute: MinuteFile,
    scratch: Vec<u8>,
}

#[derive(PartialEq, Eq)]
pub(super) enum MinuteCopy {
    Matches,
    Longer,
    Different,
}

impl Verification {
    pub(super) fn new() -> Self {
        Self {
            minute: MinuteFile::with_header_room(),
            scratch: vec![0; 64 * 1024],
        }
    }

    /// A stamp in a directory listing alone cannot authorize expiry.
    pub(super) fn dated_minute(
        &mut self,
        day: &Directory,
        name: &FileName,
    ) -> io::Result<Option<&MinuteHeader>> {
        let file = match day.open_regular(&name.name()) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::InvalidData => return Ok(None),
            Err(error) => return Err(error),
        };
        match self.minute.reread(&file) {
            Ok(()) => {
                let header = self.minute.header();
                Ok(name.minute_check(header).is_ok().then_some(header))
            }
            Err(ReadError::Refused) => Ok(None),
            Err(ReadError::Unreadable(error)) => Err(error.into()),
        }
    }

    /// A clean end on a record boundary can still be a truncated source. Keep a longer,
    /// intact minute of the same run in that case and save the shorter source separately.
    pub(super) fn check(
        &mut self,
        file: &File,
        name: &FileName,
        tables: &OpenTables,
        expected: Option<&Expected>,
    ) -> io::Result<MinuteCopy> {
        match self.checked(file, name, tables, expected) {
            Ok(copy) => Ok(copy),
            Err(ReadError::Refused) => Ok(MinuteCopy::Different),
            Err(ReadError::Unreadable(kind)) => Err(kind.into()),
        }
    }

    /// Only startup takes this path. Materialize one exceptional pair within the format's
    /// row limits, then drop both before acquisition starts. A complete prefix wins a
    /// disagreement. Never join rows from different identities or different tick boundaries.
    pub(super) fn joined(
        source: &File,
        existing: &File,
        reader: &mut OpenFileReader,
        tables: &OpenTables,
    ) -> io::Result<Option<Box<DecodedFile>>> {
        let mut prefix = DecodedFile::for_recovery()?;
        let recovered = reader.read(source, &mut prefix);
        if let Some(kind) = recovered.unreadable {
            return Err(kind.into());
        }
        if recovered.whole_length != tables.whole_length {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut full = Box::new(DecodedFile::for_recovery()?);
        let decoded = MinuteFile::read(existing)
            .and_then(|mut minute| minute.decode_rows(existing, &mut full));
        match decoded {
            Err(ReadError::Unreadable(error)) => return Err(error.into()),
            Err(ReadError::Refused) => return Ok(None),
            Ok(()) => {}
        }
        let a = &prefix.tables;
        let b = &full.tables;
        if a.run != b.run
            || a.part != b.part
            || a.wall_minute != b.wall_minute
            || a.boot != b.boot
            || a.facts != b.facts
            || a.retention_offset_ns != b.retention_offset_ns
            || !b.ticks.starts_with(&a.ticks)
            || !b.programs.starts_with(&a.programs)
            || !b.program_text.starts_with(&a.program_text)
            || !b.processes.starts_with(&a.processes)
            || !b.coalitions.starts_with(&a.coalitions)
            || !b.labels.starts_with(&a.labels)
            || !b.label_text.starts_with(&a.label_text)
            || !full.seconds.starts_with(&prefix.seconds)
        {
            return Ok(None);
        }
        full.machine[..prefix.machine.len()].copy_from_slice(&prefix.machine);
        full.process_rows[..prefix.process_rows.len()].copy_from_slice(&prefix.process_rows);
        let suffix = full
            .network
            .partition_point(|row| usize_from_u32(row.row) < prefix.process_rows.len());
        full.network.splice(..suffix, prefix.network);
        full.coalition_rows[..prefix.coalition_rows.len()].copy_from_slice(&prefix.coalition_rows);
        full.events[..prefix.events.len()].copy_from_slice(&prefix.events);
        Ok(Some(full))
    }

    fn checked(
        &mut self,
        file: &File,
        name: &FileName,
        tables: &OpenTables,
        expected: Option<&Expected>,
    ) -> Result<MinuteCopy, ReadError> {
        self.minute.reread(file)?;
        let header = self.minute.header();
        if header.seconds > tables.ticks.len() {
            same_part(name, header)?;
        } else {
            name.minute_check(header)?;
        }
        if header.boot != tables.boot
            || header.facts != tables.facts
            || header.retention_offset_ns != tables.retention_offset_ns
        {
            return Ok(MinuteCopy::Different);
        }
        let columns = self.minute.columns();
        let copy = if expected.is_some_and(|expected| {
            columns.length() == expected.length && columns.prefix() == expected.prefix
        }) {
            MinuteCopy::Matches
        } else if header.seconds > tables.ticks.len() {
            // Decode the raw rows before deciding. A damaged summary can be regenerated.
            return Ok(MinuteCopy::Longer);
        } else {
            return Ok(MinuteCopy::Different);
        };
        if !self.columns_intact(file)? {
            return Ok(MinuteCopy::Different);
        }
        Ok(copy)
    }

    /// With no open header, check the unique minute's identity and raw rows. Its summaries
    /// and retention stamp can be regenerated independently.
    pub(super) fn standalone(file: &File, name: &FileName) -> io::Result<Option<Box<DecodedFile>>> {
        let mut rows = Box::new(DecodedFile::for_recovery()?);
        let checked = MinuteFile::read(file).and_then(|mut minute| {
            same_part(name, minute.header())?;
            minute.decode_rows(file, &mut rows)
        });
        match checked {
            Ok(()) => Ok(Some(rows)),
            Err(ReadError::Refused) => Ok(None),
            Err(ReadError::Unreadable(error)) => Err(error.into()),
        }
    }

    fn columns_intact(&mut self, file: &File) -> Result<bool, ReadError> {
        let columns = self.minute.columns();
        let mut end = 0;
        for entry in columns.entries() {
            let mut crc = 0;
            end = u64::from(entry.offset);
            let mut left = usize_from_u32(entry.stored_bytes);
            for _ in 0..left.div_ceil(self.scratch.len()) {
                let take = left.min(self.scratch.len());
                let bytes = &mut self.scratch[..take];
                file.read_exact_at(bytes, end)
                    .map_err(|error| ReadError::of(&error))?;
                crc = crc32c_append(crc, bytes);
                end = end.strict_add(u64_from_usize(take));
                left = left.strict_sub(take);
            }
            if crc != entry.crc {
                return Ok(false);
            }
        }
        Ok(end == columns.length())
    }
}

/// A crash can leave a corrected name on a minute whose stamp still needs rewriting.
fn same_part(name: &FileName, header: &MinuteHeader) -> Result<(), crate::Refusal> {
    match name {
        FileName::Minute {
            wall_minute,
            run,
            part,
            ..
        } if *wall_minute == header.wall_minute && *run == header.run && *part == header.part => {
            Ok(())
        }
        _ => Err(crate::Refusal),
    }
}
