//! The container of a minute or hour file (docs/recording-format.md, The minute file): a 64-byte
//! prefix, a header of the file's fields and its column directory, then the columns, each a
//! zstd frame, or raw where it is under 64 bytes, with its own CRC32C. A reader takes the prefix
//! and the header in one read, checks every entry against the file before it reads a column, and
//! reads only the columns it needs.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

use crate::bounds::{
    COLUMN_BYTES_MAX, COLUMN_RAW_BELOW, COLUMN_VALUES_MAX, COLUMNS_MAX, DIRECTORY_ENTRY_BYTES,
    FILE_BYTES_MAX, FIRST_READ_BYTES, FRAMES_DECOMPRESSED_BYTES_MAX, FRAMES_STORED_BYTES_MAX,
    FRAMES_VALUES_MAX, HEADER_BYTES_MAX, NAME_BYTES_MAX, PREFIX_BYTES,
};
use crate::compression::{Compressor, Decompressor, StreamCompressor};
use crate::convert::{u32_from_u64, u32_from_usize, u64_from_usize};
use crate::crc::{crc32c, crc32c_append};
use crate::frames::{FramesWriter, INDEX_VALUES_PER_ROW};
use crate::read_at::ReadAt;
use crate::varint::{VARINT_BYTES_MAX, Writer};
use crate::{ReadError, Refusal};

#[cfg(test)]
mod tests;

pub const CONTAINER_VERSION: u32 = 1;

/// `O_NONBLOCK` and `O_NOFOLLOW` of macOS's `sys/fcntl.h`, so opening a FIFO cannot hang a
/// reader and a symbolic link is refused.
const O_NONBLOCK: i32 = 0x0004;
const O_NOFOLLOW: i32 = 0x0100;

/// How a column's bytes are stored: raw, as one zstd frame, or as rows each stored raw or as a
/// zstd frame of its own, which a frames index column places (`crate::frames`).
pub const STORED_RAW: u8 = 0;
pub const STORED_ZSTD: u8 = 1;
pub const STORED_FRAMES: u8 = 2;
/// What a column's decompressed bytes hold: signed varints, unsigned varints, or items of
/// names, whose layout the column's reader knows.
pub const FORM_SIGNED: u8 = 0;
pub const FORM_UNSIGNED: u8 = 1;
pub const FORM_NAMES: u8 = 2;
pub(crate) const FORM_EVENTS: u8 = 3;

/// One entry of a column directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub stored: u8,
    pub form: u8,
    pub value_count: u32,
    pub offset: u32,
    pub stored_bytes: u32,
    pub decompressed_bytes: u32,
    pub crc: u32,
}

impl Entry {
    #[must_use]
    pub fn encode(&self) -> [u8; DIRECTORY_ENTRY_BYTES] {
        let mut bytes = [0; DIRECTORY_ENTRY_BYTES];
        bytes[0..8].copy_from_slice(&self.id.to_le_bytes());
        bytes[8] = self.stored;
        bytes[9] = self.form;
        bytes[12..16].copy_from_slice(&self.value_count.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.offset.to_le_bytes());
        bytes[20..24].copy_from_slice(&self.stored_bytes.to_le_bytes());
        bytes[24..28].copy_from_slice(&self.decompressed_bytes.to_le_bytes());
        bytes[28..32].copy_from_slice(&self.crc.to_le_bytes());
        bytes
    }

    fn decode(bytes: &[u8]) -> Result<Self, Refusal> {
        let word = |start: usize| -> Result<u32, Refusal> {
            let field = bytes.get(start..start.strict_add(4)).ok_or(Refusal)?;
            Ok(u32::from_le_bytes([field[0], field[1], field[2], field[3]]))
        };
        let id = bytes.first_chunk::<8>().ok_or(Refusal)?;
        if bytes.get(10..12) != Some(&[0, 0]) {
            return Err(Refusal);
        }
        Ok(Self {
            id: u64::from_le_bytes(*id),
            stored: bytes[8],
            form: bytes[9],
            value_count: word(12)?,
            offset: word(16)?,
            stored_bytes: word(20)?,
            decompressed_bytes: word(24)?,
            crc: word(28)?,
        })
    }

    /// The most decompressed bytes `value_count` values of the entry's form take, so a column
    /// cannot state a length its values could not fill.
    fn widest(&self) -> Option<usize> {
        let per_value = match self.form {
            FORM_SIGNED | FORM_UNSIGNED => VARINT_BYTES_MAX,
            FORM_EVENTS if self.id == crate::minute::ids::EVENTS => {
                let fields = usize::try_from(self.value_count).ok()?;
                if !fields.is_multiple_of(crate::minute::EVENT_FIELDS) {
                    return None;
                }

                return (fields / crate::minute::EVENT_FIELDS)
                    .checked_mul(crate::minute::EVENT_BYTES_MAX);
            }
            FORM_NAMES => 1 + 2 * (2 + NAME_BYTES_MAX) + 4 * VARINT_BYTES_MAX,
            _ => return None,
        };
        usize::try_from(self.value_count)
            .ok()?
            .checked_mul(per_value)
    }
}

/// Opens a file of the recording for reading: never through a symbolic link, never blocking on a
/// FIFO, and only where it is a regular file.
pub fn open_checked(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK | O_NOFOLLOW)
        .open(path)?;
    if file.metadata()?.file_type().is_file() {
        Ok(file)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

/// Writes at an offset, to a file or to bytes in memory.
pub trait WriteAt {
    fn write_all_at(&mut self, bytes: &[u8], offset: u64) -> io::Result<()>;
}

impl WriteAt for File {
    fn write_all_at(&mut self, bytes: &[u8], offset: u64) -> io::Result<()> {
        FileExt::write_all_at(self, bytes, offset)
    }
}

impl WriteAt for Vec<u8> {
    fn write_all_at(&mut self, bytes: &[u8], offset: u64) -> io::Result<()> {
        let start = usize::try_from(offset).map_err(|_| io::ErrorKind::InvalidInput)?;
        let end = start
            .checked_add(bytes.len())
            .ok_or(io::ErrorKind::InvalidInput)?;
        if self.len() < end {
            self.resize(end, 0);
        }
        self.get_mut(start..end)
            .ok_or(io::ErrorKind::InvalidInput)?
            .copy_from_slice(bytes);
        Ok(())
    }
}

/// How a column about to be written is stored.
#[derive(Clone, Copy)]
struct Stored {
    kind: u8,
    form: u8,
    value_count: usize,
    decompressed_bytes: usize,
}

/// A file's header and directory as its columns are written: the columns in the order of their
/// ids after room left for the header, then the prefix and the header at the start.
struct ColumnDirectory {
    header: Vec<u8>,
    entries: Vec<Entry>,
    column_count: usize,
    fields_length: usize,
    next_offset: u64,
}

impl ColumnDirectory {
    fn new() -> Self {
        Self {
            header: vec![0; HEADER_BYTES_MAX],
            entries: Vec::with_capacity(COLUMNS_MAX),
            column_count: 0,
            fields_length: 0,
            next_offset: 0,
        }
    }

    /// Starts a file of `column_count` columns, whose header's fields `fields` writes.
    fn begin(
        &mut self,
        column_count: usize,
        fields: impl FnOnce(&mut Writer<'_>) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        if column_count > COLUMNS_MAX {
            return Err(Refusal);
        }
        let mut writer = Writer::new(&mut self.header[4..]);
        fields(&mut writer)?;
        self.fields_length = writer.length();
        let header = self.header_length(column_count);
        if header > HEADER_BYTES_MAX {
            return Err(Refusal);
        }
        self.entries.clear();
        self.column_count = column_count;
        self.next_offset = u64_from_usize(PREFIX_BYTES.strict_add(header));
        Ok(())
    }

    fn fields_rewrite(
        &mut self,
        fields: impl FnOnce(&mut Writer<'_>) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let mut writer = Writer::new(&mut self.header[4..]);
        fields(&mut writer)?;
        assert_eq!(
            writer.length(),
            self.fields_length,
            "rewritten fields keep their length"
        );
        Ok(())
    }

    fn header_length(&self, column_count: usize) -> usize {
        self.fields_length
            .strict_add(4)
            .strict_add(column_count.strict_mul(DIRECTORY_ENTRY_BYTES))
    }

    /// Checks that the next column is `id`, whose id must be greater than the last's.
    fn next_check(&self, id: u64) {
        assert!(self.entries.len() < self.column_count);
        if let Some(last) = self.entries.last() {
            assert!(
                id > last.id,
                "columns are written in the order of their ids"
            );
        }
    }

    /// Whether a column stored as `stored` fits its bounds, and `stored_bytes` more fit the file.
    fn fits(&self, stored: Stored, stored_bytes: usize) -> bool {
        let bounds = Bounds::of(stored.kind);
        stored.value_count <= bounds.values
            && stored.decompressed_bytes <= bounds.decompressed_bytes
            && stored_bytes <= bounds.stored_bytes
            && self.next_offset.strict_add(u64_from_usize(stored_bytes))
                <= u64_from_usize(FILE_BYTES_MAX)
    }

    /// Writes a column's stored `bytes` at the next offset and its entry.
    fn column_stored(
        &mut self,
        file: &mut impl WriteAt,
        id: u64,
        stored: Stored,
        bytes: &[u8],
    ) -> io::Result<()> {
        if !self.fits(stored, bytes.len()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        file.write_all_at(bytes, self.next_offset)?;
        self.entry_push(id, stored, bytes.len(), crc32c(bytes));
        Ok(())
    }

    /// Adds the entry of a column of `stored_bytes` bytes at the next offset, whose CRC32C is
    /// `crc`, and moves the next offset past it.
    fn entry_push(&mut self, id: u64, stored: Stored, stored_bytes: usize, crc: u32) {
        self.entries.push(Entry {
            id,
            stored: stored.kind,
            form: stored.form,
            value_count: u32_from_usize(stored.value_count),
            offset: u32_from_u64(self.next_offset),
            stored_bytes: u32_from_usize(stored_bytes),
            decompressed_bytes: u32_from_usize(stored.decompressed_bytes),
            crc,
        });
        self.next_offset = self.next_offset.strict_add(u64_from_usize(stored_bytes));
    }

    /// Writes the prefix and the header, now that every column is written, and returns the
    /// file's length.
    fn finish(&mut self, file: &mut impl WriteAt, magic: [u8; 8]) -> io::Result<u64> {
        assert_eq!(self.entries.len(), self.column_count);
        let fields = u32_from_usize(self.fields_length);
        self.header[0..4].copy_from_slice(&fields.to_le_bytes());
        let mut position = self.fields_length.strict_add(4);
        for entry in &self.entries {
            let end = position.strict_add(DIRECTORY_ENTRY_BYTES);
            self.header[position..end].copy_from_slice(&entry.encode());
            position = end;
        }
        let header = &self.header[..position];
        let mut prefix = [0_u8; PREFIX_BYTES];
        prefix[0..8].copy_from_slice(&magic);
        prefix[8..12].copy_from_slice(&CONTAINER_VERSION.to_le_bytes());
        let length = u32_from_usize(position);
        prefix[12..16].copy_from_slice(&length.to_le_bytes());
        prefix[16..20].copy_from_slice(&crc32c(header).to_le_bytes());
        file.write_all_at(&prefix, 0)?;
        file.write_all_at(header, u64_from_usize(PREFIX_BYTES))?;
        Ok(self.next_offset)
    }
}

/// Writes a minute or hour file, each column encoded whole and compressed in one call. Its
/// buffers are taken once.
pub struct ColumnFileWriter {
    compressor: Compressor,
    raw: Vec<u8>,
    frame: Vec<u8>,
    directory: ColumnDirectory,
}

/// The ids of a frames index column and of the frames column it indexes.
#[derive(Clone, Copy, Debug)]
pub struct FramesIds {
    pub index: u64,
    pub frames: u64,
}

/// What a frames column holds: its values, and its rows' bytes decompressed.
#[derive(Clone, Copy, Debug)]
pub struct FramesCounts {
    pub values: usize,
    pub decompressed_bytes: usize,
}

impl ColumnFileWriter {
    /// A writer that compresses its columns at `level`.
    #[must_use]
    pub fn new(level: i32) -> Self {
        Self {
            compressor: Compressor::new(level, COLUMN_BYTES_MAX),
            raw: vec![0; COLUMN_BYTES_MAX],
            frame: vec![0; Compressor::output_bound(COLUMN_BYTES_MAX)],
            directory: ColumnDirectory::new(),
        }
    }

    /// Starts a file of `column_count` columns, whose header's fields `fields` writes.
    pub fn begin(
        &mut self,
        column_count: usize,
        fields: impl FnOnce(&mut Writer<'_>) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        self.directory.begin(column_count, fields)
    }

    /// Writes the header's fields again, after the columns, such as a count the columns' writes
    /// added to. The fields keep their length, so the columns stay where `begin` placed them.
    pub fn fields_rewrite(
        &mut self,
        fields: impl FnOnce(&mut Writer<'_>) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        self.directory.fields_rewrite(fields)
    }

    /// Writes the next column, whose id must be greater than the last's, with the values
    /// `values` encodes, and returns nothing on success. `values` returns how many it wrote.
    pub fn column(
        &mut self,
        file: &mut impl WriteAt,
        id: u64,
        form: u8,
        values: impl FnOnce(&mut Writer<'_>) -> Result<usize, Refusal>,
    ) -> io::Result<()> {
        let refused = |_| io::Error::from(io::ErrorKind::InvalidData);
        self.directory.next_check(id);
        let mut writer = Writer::new(&mut self.raw);
        let value_count = values(&mut writer).map_err(refused)?;
        let raw_length = writer.length();
        if raw_length < COLUMN_RAW_BELOW {
            let stored = Stored {
                kind: STORED_RAW,
                form,
                value_count,
                decompressed_bytes: raw_length,
            };
            let raw = &self.raw[..raw_length];
            self.directory.column_stored(file, id, stored, raw)
        } else {
            let length = self
                .compressor
                .compress(&self.raw[..raw_length], &mut self.frame)
                .map_err(refused)?;
            let stored = Stored {
                kind: STORED_ZSTD,
                form,
                value_count,
                decompressed_bytes: raw_length,
            };
            let frame = &self.frame[..length];
            self.directory.column_stored(file, id, stored, frame)
        }
    }

    /// Writes the frames index column and the frames column `ids` names of the rows `frames`
    /// holds, one after the other.
    pub fn frames(
        &mut self,
        file: &mut impl WriteAt,
        ids: FramesIds,
        frames: &FramesWriter,
    ) -> io::Result<()> {
        let rows = frames.rows();
        self.column(file, ids.index, FORM_UNSIGNED, |values| {
            for row in rows {
                values.unsigned(u64::from(row.stored))?;
                values.unsigned(u64::from(row.stored_bytes))?;
                values.unsigned(u64::from(row.decompressed_bytes))?;
                values.unsigned(u64::from(row.value_count))?;
                values.unsigned(u64::from(row.crc))?;
            }
            Ok(rows.len().strict_mul(INDEX_VALUES_PER_ROW))
        })?;
        let counts = FramesCounts {
            values: frames.value_count(),
            decompressed_bytes: frames.decompressed_bytes(),
        };
        self.frames_stored(file, ids.frames, counts, frames.stored())
    }

    /// Writes frames column `id` from its rows' stored bytes, as they are, with `value_count`
    /// values and `decompressed_bytes` bytes decompressed: the rows a frames writer gathered, or
    /// those of a frames column copied whole.
    pub fn frames_stored(
        &mut self,
        file: &mut impl WriteAt,
        id: u64,
        counts: FramesCounts,
        stored: &[u8],
    ) -> io::Result<()> {
        let FramesCounts {
            values: value_count,
            decompressed_bytes,
        } = counts;
        self.directory.next_check(id);
        let stored_as = Stored {
            kind: STORED_FRAMES,
            form: FORM_SIGNED,
            value_count,
            decompressed_bytes,
        };
        self.directory.column_stored(file, id, stored_as, stored)
    }

    /// Writes the prefix and the header, now that every column is written, and returns the
    /// file's length.
    pub fn finish(&mut self, file: &mut impl WriteAt, magic: [u8; 8]) -> io::Result<u64> {
        self.directory.finish(file, magic)
    }
}

/// What a column holds before it is written: its bytes decompressed and its values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Measured {
    pub bytes: usize,
    pub values: usize,
}

/// Where a column's values go, a segment at a time: counted, or encoded and compressed into its
/// file. A writer that never holds a whole column takes each column twice, once to measure it
/// and once to write it, from the same values.
pub trait Segments {
    /// Takes the next values of the column, at most `bytes_max` bytes of them, which `encode`
    /// writes and returns the count of.
    fn segment(
        &mut self,
        bytes_max: usize,
        encode: impl FnOnce(&mut Writer<'_>) -> Result<usize, Refusal>,
    ) -> io::Result<()>;
}

/// The bytes a streamed column's values are encoded into before they are compressed, which
/// bounds a segment too.
pub const SEGMENT_CHUNK_BYTES: usize = 128 * 1024;

/// Counts what a column's segments hold.
pub struct ColumnMeasure<'chunk> {
    chunk: &'chunk mut [u8],
    measured: Measured,
}

impl ColumnMeasure<'_> {
    #[must_use]
    pub fn measured(&self) -> Measured {
        self.measured
    }
}

impl Segments for ColumnMeasure<'_> {
    fn segment(
        &mut self,
        bytes_max: usize,
        encode: impl FnOnce(&mut Writer<'_>) -> Result<usize, Refusal>,
    ) -> io::Result<()> {
        assert!(bytes_max <= self.chunk.len());
        let mut writer = Writer::new(&mut self.chunk[..bytes_max]);
        let values = encode(&mut writer)?;
        self.measured.bytes = self.measured.bytes.strict_add(writer.length());
        self.measured.values = self.measured.values.strict_add(values);
        Ok(())
    }
}

/// Writes a minute file without holding a whole column: each column is measured first, then
/// encoded a segment at a time into a chunk, which is compressed into the file as it fills. Its
/// buffers, the chunk and the stream's context, are taken once.
pub struct StreamedColumnWriter {
    stream: StreamCompressor,
    chunk: Vec<u8>,
    directory: ColumnDirectory,
}

impl StreamedColumnWriter {
    /// A writer that compresses its columns at `level`.
    #[must_use]
    pub fn new(level: i32) -> Self {
        Self {
            stream: StreamCompressor::new(level, COLUMN_BYTES_MAX),
            chunk: vec![0; SEGMENT_CHUNK_BYTES],
            directory: ColumnDirectory::new(),
        }
    }

    /// Starts a file of `column_count` columns, whose header's fields `fields` writes.
    pub fn begin(
        &mut self,
        column_count: usize,
        fields: impl FnOnce(&mut Writer<'_>) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        self.directory.begin(column_count, fields)
    }

    /// Measures the column whose segments `segments` gives.
    pub fn measure(
        &mut self,
        segments: impl FnOnce(&mut ColumnMeasure<'_>) -> io::Result<()>,
    ) -> io::Result<Measured> {
        let mut measure = ColumnMeasure {
            chunk: &mut self.chunk,
            measured: Measured::default(),
        };
        segments(&mut measure)?;
        Ok(measure.measured)
    }

    /// Writes the next column, whose id must be greater than the last's, from the segments
    /// `segments` gives, which must hold what `measured` says. Segments that hold anything else,
    /// such as values read again from a file that changed, fail the column.
    pub fn column<File: WriteAt>(
        &mut self,
        file: &mut File,
        id: u64,
        form: u8,
        measured: Measured,
        segments: impl FnOnce(&mut ColumnWrite<'_, File>) -> io::Result<()>,
    ) -> io::Result<()> {
        self.directory.next_check(id);
        let raw = measured.bytes < COLUMN_RAW_BELOW;
        let stored = Stored {
            kind: if raw { STORED_RAW } else { STORED_ZSTD },
            form,
            value_count: measured.values,
            decompressed_bytes: measured.bytes,
        };
        if !self.directory.fits(stored, 0) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !raw {
            self.stream.begin(measured.bytes)?;
        }
        let mut write = ColumnWrite {
            stream: &mut self.stream,
            chunk: &mut self.chunk,
            chunk_length: 0,
            file,
            offset: self.directory.next_offset,
            stored_bytes: 0,
            crc: 0,
            raw,
            taken: Measured::default(),
        };
        segments(&mut write)?;
        let (stored_bytes, crc) = write.end()?;
        if write.taken != measured || !self.directory.fits(stored, stored_bytes) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.directory.entry_push(id, stored, stored_bytes, crc);
        Ok(())
    }

    /// Writes the prefix and the header, now that every column is written, and returns the
    /// file's length.
    pub fn finish(&mut self, file: &mut impl WriteAt, magic: [u8; 8]) -> io::Result<u64> {
        self.directory.finish(file, magic)
    }
}

/// A column being written a segment at a time.
pub struct ColumnWrite<'writer, File: WriteAt> {
    stream: &'writer mut StreamCompressor,
    chunk: &'writer mut [u8],
    chunk_length: usize,
    file: &'writer mut File,
    offset: u64,
    stored_bytes: usize,
    crc: u32,
    /// Whether the column is under 64 bytes, so it is stored raw from the chunk.
    raw: bool,
    taken: Measured,
}

impl<File: WriteAt> ColumnWrite<'_, File> {
    /// Compresses the chunk's bytes into the file, the frame's last where `last`.
    fn flush(&mut self, last: bool) -> io::Result<()> {
        let Self {
            stream,
            chunk,
            chunk_length,
            file,
            offset,
            stored_bytes,
            crc,
            ..
        } = self;
        stream.feed(&chunk[..*chunk_length], last, |bytes| {
            file.write_all_at(bytes, *offset)?;
            *offset = offset.strict_add(u64_from_usize(bytes.len()));
            *stored_bytes = stored_bytes.strict_add(bytes.len());
            *crc = crc32c_append(*crc, bytes);
            Ok(())
        })?;
        *chunk_length = 0;
        Ok(())
    }

    /// Ends the column, and gives its stored length and CRC32C.
    fn end(&mut self) -> io::Result<(usize, u32)> {
        if self.raw {
            if self.chunk_length >= COLUMN_RAW_BELOW {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let bytes = &self.chunk[..self.chunk_length];
            self.file.write_all_at(bytes, self.offset)?;
            return Ok((bytes.len(), crc32c(bytes)));
        }
        self.flush(true)?;
        Ok((self.stored_bytes, self.crc))
    }
}

impl<File: WriteAt> Segments for ColumnWrite<'_, File> {
    fn segment(
        &mut self,
        bytes_max: usize,
        encode: impl FnOnce(&mut Writer<'_>) -> Result<usize, Refusal>,
    ) -> io::Result<()> {
        assert!(bytes_max <= self.chunk.len());
        if self.chunk_length.strict_add(bytes_max) > self.chunk.len() {
            if self.raw {
                // A column measured under 64 bytes whose values now take more.
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.flush(false)?;
        }
        let mut writer = Writer::new(&mut self.chunk[self.chunk_length..][..bytes_max]);
        let values = encode(&mut writer)?;
        let length = writer.length();
        self.chunk_length = self.chunk_length.strict_add(length);
        self.taken.bytes = self.taken.bytes.strict_add(length);
        self.taken.values = self.taken.values.strict_add(values);
        Ok(())
    }
}

/// The most bytes between two columns a load reads through rather than read them apart: a read
/// from the disk costs about 0.1 to 0.2 ms whatever its length up to here, and the disk reads
/// 128 KiB in about 0.04 ms (recording-research.md, The recording's files measured).
pub const LOAD_GAP_BYTES: u64 = 128 * 1024;

/// A minute or hour file's fields and directory, every entry checked against the file. Its
/// buffers are taken once, so a seal that reads minute files to build an hour reads them all
/// through one, and allocates nothing.
#[derive(Debug)]
pub struct ColumnFile {
    fields: Vec<u8>,
    entries: Vec<Entry>,
    length: u64,
    /// The file's first bytes, from its first read, and its header where that is longer.
    header: Vec<u8>,
    /// The bytes of the file the first read took.
    first_length: usize,
    /// The ranges of the file the last load read, and their bytes.
    loaded: Vec<u8>,
    loaded_ranges: Vec<Loaded>,
    wanted: Vec<(u64, u64)>,
}

/// One range of a file a load read: from `start` to `end` in the file, at `at` in its bytes.
#[derive(Clone, Copy, Debug)]
struct Loaded {
    start: u64,
    end: u64,
    at: usize,
}

/// One checked input's directory and first read. The hour builder revisits them for
/// every column. Larger directories still go through the full reader on every visit.
pub(crate) struct CheckedColumns {
    fields: Vec<u8>,
    entries: Vec<Entry>,
    length: u64,
    header: Vec<u8>,
    first_length: usize,
}

impl CheckedColumns {
    const ENTRIES: usize = 1_024;
    const FIELDS: usize = 16 * 1_024;
    pub(crate) const BYTES: usize =
        Self::ENTRIES * size_of::<Entry>() + Self::FIELDS + FIRST_READ_BYTES;

    pub(crate) fn new() -> Self {
        Self {
            fields: Vec::with_capacity(Self::FIELDS),
            entries: Vec::with_capacity(Self::ENTRIES),
            length: 0,
            header: Vec::with_capacity(FIRST_READ_BYTES),
            first_length: 0,
        }
    }

    pub(crate) fn keep(&mut self, file: &ColumnFile) -> bool {
        if file.entries.len() > Self::ENTRIES || file.fields.len() > Self::FIELDS {
            return false;
        }
        self.fields.clear();
        self.fields.extend_from_slice(&file.fields);
        self.entries.clear();
        self.entries.extend_from_slice(&file.entries);
        self.length = file.length;
        self.first_length = file.first_length;
        self.header.clear();
        self.header
            .extend_from_slice(&file.header[..file.first_length]);
        true
    }

    /// Return the reader's full buffers before its next read of an unchecked input.
    pub(crate) fn exchange(&mut self, file: &mut ColumnFile) {
        assert!(file.loaded_ranges.is_empty());
        std::mem::swap(&mut self.fields, &mut file.fields);
        std::mem::swap(&mut self.entries, &mut file.entries);
        std::mem::swap(&mut self.length, &mut file.length);
        std::mem::swap(&mut self.header, &mut file.header);
        std::mem::swap(&mut self.first_length, &mut file.first_length);
    }
}

impl ColumnFile {
    #[must_use]
    pub fn new() -> Self {
        Self {
            fields: Vec::with_capacity(HEADER_BYTES_MAX),
            entries: Vec::with_capacity(COLUMNS_MAX),
            length: 0,
            header: vec![0; PREFIX_BYTES + HEADER_BYTES_MAX],
            first_length: 0,
            loaded: Vec::new(),
            loaded_ranges: Vec::new(),
            wanted: Vec::new(),
        }
    }

    /// Reads and checks the prefix and header of `source`, which must start with `magic`: one
    /// read of its first 64 KiB, and a second where the header is longer.
    pub fn read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        magic: [u8; 8],
    ) -> Result<(), ReadError> {
        self.fields.clear();
        self.entries.clear();
        self.first_length = 0;
        self.loaded.clear();
        self.loaded_ranges.clear();
        let length = source.length().map_err(|error| ReadError::of(&error))?;
        let length_bytes = usize::try_from(length).map_err(|_| Refusal)?;
        if !(PREFIX_BYTES..=FILE_BYTES_MAX).contains(&length_bytes) {
            return Err(ReadError::Refused);
        }
        let first_length = FIRST_READ_BYTES.min(length_bytes);
        source
            .read_exact_at(&mut self.header[..first_length], 0)
            .map_err(|error| ReadError::of(&error))?;
        let prefix = &self.header[..PREFIX_BYTES];
        let word = |start: usize| {
            let mut bytes = [0; 4];
            bytes.copy_from_slice(&prefix[start..start.strict_add(4)]);
            u32::from_le_bytes(bytes)
        };
        if prefix[0..8] != magic || word(8) != CONTAINER_VERSION {
            return Err(ReadError::Refused);
        }
        let header_length = usize::try_from(word(12)).map_err(|_| Refusal)?;
        let crc = word(16);
        // A u32 length past the prefix fits a usize on every 64-bit Mac.
        let header_end = PREFIX_BYTES.strict_add(header_length);
        if !(4..=HEADER_BYTES_MAX).contains(&header_length) || header_end > length_bytes {
            return Err(ReadError::Refused);
        }
        if header_end > first_length {
            let rest = &mut self.header[first_length..header_end];
            let offset = u64::try_from(first_length).map_err(|_| Refusal)?;
            source
                .read_exact_at(rest, offset)
                .map_err(|error| ReadError::of(&error))?;
        }
        if crc32c(&self.header[PREFIX_BYTES..header_end]) != crc {
            return Err(ReadError::Refused);
        }
        self.first_length = first_length;
        self.length = length;
        self.parse(header_end).map_err(ReadError::from)
    }

    fn parse(&mut self, header_end: usize) -> Result<(), Refusal> {
        let header = &self.header[PREFIX_BYTES..header_end];
        let fields_length = header.first_chunk::<4>().ok_or(Refusal)?;
        let fields_length =
            usize::try_from(u32::from_le_bytes(*fields_length)).map_err(|_| Refusal)?;
        let fields_end = fields_length.strict_add(4);
        let directory = header.get(fields_end..).ok_or(Refusal)?;
        if directory.len() % DIRECTORY_ENTRY_BYTES != 0
            || directory.len() / DIRECTORY_ENTRY_BYTES > COLUMNS_MAX
        {
            return Err(Refusal);
        }
        let mut end = u64::try_from(header_end).map_err(|_| Refusal)?;
        for bytes in directory.as_chunks::<DIRECTORY_ENTRY_BYTES>().0 {
            let entry = Entry::decode(bytes)?;
            if let Some(last) = self.entries.last() {
                if entry.id <= last.id {
                    return Err(Refusal);
                }
            }
            entry_check(&entry, end, self.length)?;
            end = u64::from(entry.offset).strict_add(u64::from(entry.stored_bytes));
            self.entries.push(entry);
        }
        self.fields.extend_from_slice(&header[4..fields_end]);
        Ok(())
    }

    /// The prefix whose header checksum the last successful read verified.
    pub(crate) fn prefix(&self) -> &[u8] {
        &self.header[..PREFIX_BYTES]
    }

    /// The fields of the file's header, after its magic and version, as the last read checked
    /// them.
    #[must_use]
    pub fn fields(&self) -> &[u8] {
        &self.fields
    }

    /// The file's directory, every entry checked against the file, in order of id.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The file's length in bytes, as the last read found it.
    #[must_use]
    pub fn length(&self) -> u64 {
        self.length
    }

    /// The entry of column `id`, if the file has one.
    #[must_use]
    pub fn entry(&self, id: u64) -> Option<&Entry> {
        let index = self
            .entries
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()?;
        self.entries.get(index)
    }

    /// Reads the stored bytes of the columns `ids` names that the first read did not take, in
    /// as few reads as the gaps between them allow, so the columns a page draws cost one read
    /// where they lie together. An id the file has no column for is left out. What a load reads
    /// stays until the next load or read, so the bytes a file holds never pass its length, and
    /// a column the last load did not take is read on its own.
    pub fn load(&mut self, source: &(impl ReadAt + ?Sized), ids: &[u64]) -> Result<(), ReadError> {
        self.wanted.clear();
        for &id in ids {
            if let Some(entry) = self.entry(id) {
                let start = u64::from(entry.offset);
                self.wanted
                    .push((start, start.strict_add(u64::from(entry.stored_bytes))));
            }
        }
        self.load_wanted(source)
    }

    /// Reads the stored bytes of the columns whose ids `wanted` takes the same way, for a reader
    /// that decodes every column of a kind, such as every series of a reading.
    pub fn load_where(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        wanted: impl Fn(u64) -> bool,
    ) -> Result<(), ReadError> {
        self.wanted.clear();
        self.wanted.extend(
            self.entries
                .iter()
                .filter(|entry| wanted(entry.id))
                .map(|entry| {
                    let start = u64::from(entry.offset);
                    (start, start.strict_add(u64::from(entry.stored_bytes)))
                }),
        );
        self.load_wanted(source)
    }

    /// Reads the ranges of the file `ranges` names, each a start and an end, the same way.
    pub fn load_ranges(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        ranges: impl Iterator<Item = (u64, u64)>,
    ) -> Result<(), ReadError> {
        self.wanted.clear();
        self.wanted.extend(ranges);
        self.load_wanted(source)
    }

    /// Reads the ranges `wanted` names, merged where little lies between them, in place of
    /// those of the last load. Merged ranges never overlap, so they hold at most the file.
    fn load_wanted(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<(), ReadError> {
        self.loaded.clear();
        self.loaded_ranges.clear();
        let first = u64_from_usize(self.first_length);
        self.wanted
            .retain(|&(start, end)| start <= end && end <= self.length && end > first);
        self.wanted.sort_unstable();
        for index in 0..self.wanted.len() {
            let (start, end) = self.wanted[index];
            // A range ends within the file, so a gap past its end stays within a u64.
            match self.loaded_ranges.last_mut() {
                Some(last) if start <= last.end.strict_add(LOAD_GAP_BYTES) => {
                    last.end = last.end.max(end);
                }
                _ => self.loaded_ranges.push(Loaded { start, end, at: 0 }),
            }
        }
        for range in &mut self.loaded_ranges {
            let at = self.loaded.len();
            let length = usize::try_from(range.end.strict_sub(range.start)).map_err(|_| Refusal)?;
            self.loaded.resize(at.strict_add(length), 0);
            source
                .read_exact_at(&mut self.loaded[at..], range.start)
                .map_err(|error| ReadError::of(&error))?;
            range.at = at;
        }
        Ok(())
    }

    /// The stored bytes of the column of `entry`, where the first read or the last load took
    /// them.
    fn stored(&self, entry: &Entry) -> Option<&[u8]> {
        let start = u64::from(entry.offset);
        self.stored_range(start, start.strict_add(u64::from(entry.stored_bytes)))
    }

    /// The bytes of the file from `start` to `end`, where the first read or the last load took
    /// them.
    pub(crate) fn stored_range(&self, start: u64, end: u64) -> Option<&[u8]> {
        let length = usize::try_from(end.checked_sub(start)?).ok()?;
        if end <= u64::try_from(self.first_length).ok()? {
            let at = usize::try_from(start).ok()?;
            return self.header.get(at..at.checked_add(length)?);
        }
        let range = self
            .loaded_ranges
            .iter()
            .find(|range| range.start <= start && end <= range.end)?;
        let at = range
            .at
            .checked_add(usize::try_from(start.strict_sub(range.start)).ok()?)?;
        self.loaded.get(at..at.checked_add(length)?)
    }

    /// The column of `entry`, checked and decompressed into `output`: from the bytes the first
    /// read or the last load took, or else from one read of `source` into `scratch`.
    pub fn column_read(
        &self,
        source: &(impl ReadAt + ?Sized),
        entry: &Entry,
        decompressor: &mut Decompressor,
        scratch: &mut Vec<u8>,
        output: &mut Vec<u8>,
    ) -> Result<(), ReadError> {
        // Frames have a larger limit because they are read one row at a time.
        // Reject them before sizing either buffer for a whole column.
        if entry.stored == STORED_FRAMES {
            return Err(ReadError::Refused);
        }
        match self.stored(entry) {
            Some(stored) => Ok(Self::column_from(stored, entry, decompressor, output)?),
            None => Self::column(source, entry, decompressor, scratch, output),
        }
    }

    /// Reads the column of `entry` from `source`, checks its CRC32C, and decompresses it into
    /// `output`, which ends up the column's decompressed length.
    pub fn column(
        source: &(impl ReadAt + ?Sized),
        entry: &Entry,
        decompressor: &mut Decompressor,
        stored: &mut Vec<u8>,
        output: &mut Vec<u8>,
    ) -> Result<(), ReadError> {
        let stored_length = usize::try_from(entry.stored_bytes).map_err(|_| Refusal)?;
        stored.clear();
        stored.resize(stored_length, 0);
        source
            .read_exact_at(stored, u64::from(entry.offset))
            .map_err(|error| ReadError::of(&error))?;
        Self::column_from(stored, entry, decompressor, output).map_err(ReadError::from)
    }

    /// Checks and decompresses a column whose stored bytes are `stored`, as read from the file.
    pub fn column_from(
        stored: &[u8],
        entry: &Entry,
        decompressor: &mut Decompressor,
        output: &mut Vec<u8>,
    ) -> Result<(), Refusal> {
        if crc32c(stored) != entry.crc {
            return Err(Refusal);
        }
        output.clear();
        output.resize(
            usize::try_from(entry.decompressed_bytes).map_err(|_| Refusal)?,
            0,
        );
        match entry.stored {
            STORED_RAW => {
                output.copy_from_slice(stored);
                Ok(())
            }
            STORED_ZSTD => decompressor.decompress(stored, output),
            _ => Err(Refusal),
        }
    }
}

impl Default for ColumnFile {
    fn default() -> Self {
        Self::new()
    }
}

/// The bounds of a column: a frames column's follow from its rows', since a reader decompresses
/// one row at a time, and every other column's are the bounds of one buffer.
struct Bounds {
    values: usize,
    stored_bytes: usize,
    decompressed_bytes: usize,
}

impl Bounds {
    fn of(stored: u8) -> Self {
        if stored == STORED_FRAMES {
            Self {
                values: FRAMES_VALUES_MAX,
                stored_bytes: FRAMES_STORED_BYTES_MAX,
                decompressed_bytes: FRAMES_DECOMPRESSED_BYTES_MAX,
            }
        } else {
            Self {
                values: COLUMN_VALUES_MAX,
                stored_bytes: COLUMN_BYTES_MAX,
                decompressed_bytes: COLUMN_BYTES_MAX,
            }
        }
    }
}

/// Checks one entry against the bounds, against the end of the column before it, and against
/// the file's length.
fn entry_check(entry: &Entry, previous_end: u64, length: u64) -> Result<(), Refusal> {
    let stored = usize::try_from(entry.stored_bytes).map_err(|_| Refusal)?;
    let decompressed = usize::try_from(entry.decompressed_bytes).map_err(|_| Refusal)?;
    let widest = entry.widest().ok_or(Refusal)?;
    let fits = match entry.stored {
        STORED_RAW => stored == decompressed && stored < COLUMN_RAW_BELOW,
        STORED_ZSTD => stored >= 4,
        STORED_FRAMES => true,
        _ => false,
    };
    let bounds = Bounds::of(entry.stored);
    if !fits
        || usize::try_from(entry.value_count).map_err(|_| Refusal)? > bounds.values
        || stored > bounds.stored_bytes
        || decompressed > bounds.decompressed_bytes
        || decompressed > widest
        || u64::from(entry.offset) < previous_end
        || u64::from(entry.offset).strict_add(u64::from(entry.stored_bytes)) > length
    {
        return Err(Refusal);
    }
    Ok(())
}
