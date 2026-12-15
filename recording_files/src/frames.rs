//! Frames columns (docs/recording-format.md, Frames): a column whose rows, one an App or a
//! process group, are each stored raw or as a zstd frame of their own, with a CRC32C each, and
//! an index column before it that gives each row's stored and decompressed lengths, value count
//! and CRC. A page ranks Apps from a small column, then reads and decodes the rows of only the
//! Apps it draws.
use crate::bounds::{
    COLUMN_RAW_BELOW, FRAME_RAW_BYTES_MAX, FRAME_ROW_VALUES_MAX, FRAME_ROWS_MAX,
    FRAME_STORED_BYTES_MAX, FRAMES_DECOMPRESSED_BYTES_MAX, FRAMES_STORED_BYTES_MAX,
    FRAMES_VALUES_MAX,
};
use crate::column::{ColumnFile, FORM_UNSIGNED, FramesIds, STORED_FRAMES, STORED_RAW, STORED_ZSTD};
use crate::compression::{Compressor, Decompressor};
use crate::convert::u32_from_usize;
use crate::crc::crc32c;
use crate::read_at::ReadAt;
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer};
use crate::{ReadError, Refusal};

#[cfg(test)]
mod tests;

/// The values each row takes in a frames index: how it is stored, its stored and decompressed
/// lengths, its value count and its CRC32C.
pub const INDEX_VALUES_PER_ROW: usize = 5;

/// One row of a frames column as its index gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRow {
    pub stored: u8,
    pub stored_bytes: u32,
    pub decompressed_bytes: u32,
    pub value_count: u32,
    pub crc: u32,
}

/// Gathers the rows of one frames column, each compressed as it is written, through buffers
/// taken once, so the collector writes an hour's or a day's frames without allocating.
pub struct FramesWriter {
    compressor: Compressor,
    raw: Vec<u8>,
    stored: Vec<u8>,
    rows: Vec<FrameRow>,
    value_count: usize,
    decompressed_bytes: usize,
}

impl FramesWriter {
    #[must_use]
    pub fn new() -> Self {
        Self::with_row_bytes(FRAME_RAW_BYTES_MAX)
    }

    /// A writer of a known row shape reserves only the bytes those rows can use.
    pub(crate) fn with_row_bytes(bytes: usize) -> Self {
        assert!(bytes <= FRAME_RAW_BYTES_MAX);
        let room = FRAME_ROWS_MAX.strict_mul(Compressor::output_bound(bytes));
        assert!(room <= FRAMES_STORED_BYTES_MAX);
        Self {
            compressor: Compressor::new(3, FRAME_RAW_BYTES_MAX),
            raw: vec![0; bytes],
            // Room for the most rows at their largest, which a build touches only as far as its
            // rows fill it.
            stored: Vec::with_capacity(room),
            rows: Vec::with_capacity(FRAME_ROWS_MAX),
            value_count: 0,
            decompressed_bytes: 0,
        }
    }

    pub fn clear(&mut self) {
        self.stored.clear();
        self.rows.clear();
        self.value_count = 0;
        self.decompressed_bytes = 0;
    }

    /// Adds the next row, whose values `values` writes and counts. It refuses a row past a row's
    /// bounds, and the rows' bound, which hold the column's.
    pub fn frame(
        &mut self,
        values: impl FnOnce(&mut Writer<'_>) -> Result<usize, Refusal>,
    ) -> Result<(), Refusal> {
        if self.rows.len() == FRAME_ROWS_MAX {
            return Err(Refusal);
        }
        let mut writer = Writer::new(&mut self.raw);
        let value_count = values(&mut writer)?;
        let raw_length = writer.length();
        if value_count > FRAME_ROW_VALUES_MAX {
            return Err(Refusal);
        }
        let at = self.stored.len();
        let kind = if raw_length < COLUMN_RAW_BELOW {
            self.stored.extend_from_slice(&self.raw[..raw_length]);
            STORED_RAW
        } else {
            let bound = Compressor::output_bound(raw_length);
            assert!(bound <= FRAME_STORED_BYTES_MAX);
            self.stored.resize(at.strict_add(bound), 0);
            let compressed = self
                .compressor
                .compress(&self.raw[..raw_length], &mut self.stored[at..]);
            let Ok(length) = compressed else {
                self.stored.truncate(at);
                return Err(Refusal);
            };
            self.stored.truncate(at.strict_add(length));
            STORED_ZSTD
        };
        // At most `FRAME_ROWS_MAX` rows of a row's bounds each hold the column's.
        let value_total = self.value_count.strict_add(value_count);
        let decompressed_total = self.decompressed_bytes.strict_add(raw_length);
        assert!(value_total <= FRAMES_VALUES_MAX);
        assert!(decompressed_total <= FRAMES_DECOMPRESSED_BYTES_MAX);
        assert!(self.stored.len() <= FRAMES_STORED_BYTES_MAX);
        self.rows.push(FrameRow {
            stored: kind,
            stored_bytes: u32_from_usize(self.stored.len().strict_sub(at)),
            decompressed_bytes: u32_from_usize(raw_length),
            value_count: u32_from_usize(value_count),
            crc: crc32c(&self.stored[at..]),
        });
        self.value_count = value_total;
        self.decompressed_bytes = decompressed_total;
        Ok(())
    }

    #[must_use]
    pub fn rows(&self) -> &[FrameRow] {
        &self.rows
    }

    #[must_use]
    pub fn stored(&self) -> &[u8] {
        &self.stored
    }

    #[must_use]
    pub fn value_count(&self) -> usize {
        self.value_count
    }

    #[must_use]
    pub fn decompressed_bytes(&self) -> usize {
        self.decompressed_bytes
    }
}

impl Default for FramesWriter {
    fn default() -> Self {
        Self::new()
    }
}

/// A frames column's index as a reader has checked it: each row's place in the file.
pub struct FrameIndex {
    rows: Vec<(u64, FrameRow)>,
}

/// The buffers a column is read and decompressed through: the stored bytes of a read into
/// `scratch`, and the decompressed bytes into `output`.
pub struct Buffers<'buffers> {
    pub decompressor: &'buffers mut Decompressor,
    pub scratch: &'buffers mut Vec<u8>,
    pub output: &'buffers mut Vec<u8>,
}

impl FrameIndex {
    #[must_use]
    pub fn new() -> Self {
        Self { rows: Vec::new() }
    }

    /// An index with room for the most rows a frames column holds, so a build that reads index
    /// after index allocates nothing.
    #[must_use]
    pub fn with_room() -> Self {
        Self {
            rows: Vec::with_capacity(FRAME_ROWS_MAX),
        }
    }

    /// Reads and checks the index column `index_id` of frames column `frames_id`: every row's
    /// lengths within their bounds, and the rows filling the frames column exactly.
    pub fn read(
        &mut self,
        file: &ColumnFile,
        source: &(impl ReadAt + ?Sized),
        ids: FramesIds,
        buffers: Buffers<'_>,
    ) -> Result<(), ReadError> {
        self.rows.clear();
        let Buffers {
            decompressor,
            scratch,
            output,
        } = buffers;
        let index = *file.entry(ids.index).ok_or(Refusal)?;
        let frames = *file.entry(ids.frames).ok_or(Refusal)?;
        if index.form != FORM_UNSIGNED || frames.stored != STORED_FRAMES {
            return Err(ReadError::Refused);
        }
        file.column_read(source, &index, decompressor, scratch, output)?;
        let values = usize::try_from(index.value_count).map_err(|_| Refusal)?;
        let rows = values / INDEX_VALUES_PER_ROW;
        if values % INDEX_VALUES_PER_ROW != 0 || rows > FRAME_ROWS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(output);
        let mut start = u64::from(frames.offset);
        let (mut decompressed, mut value_count) = (0_u64, 0_u64);
        // At most `FRAME_ROWS_MAX` rows of `u32` lengths, after a `u32` offset, add up within a
        // `u64`.
        for _row in 0..rows {
            let row = row_decode(&mut cursor)?;
            self.rows.push((start, row));
            start = start.strict_add(u64::from(row.stored_bytes));
            decompressed = decompressed.strict_add(u64::from(row.decompressed_bytes));
            value_count = value_count.strict_add(u64::from(row.value_count));
        }
        let end = u64::from(frames.offset).strict_add(u64::from(frames.stored_bytes));
        let filled = start == end;
        if !cursor.is_empty()
            || !filled
            || decompressed != u64::from(frames.decompressed_bytes)
            || value_count != u64::from(frames.value_count)
        {
            self.rows.clear();
            return Err(ReadError::Refused);
        }
        Ok(())
    }

    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows.len()
    }

    /// The places in the file of the rows `rows` names, each a start and an end, for
    /// `ColumnFile::load_ranges`. A row past the index names nothing.
    pub fn ranges(&self, rows: impl Iterator<Item = usize>) -> impl Iterator<Item = (u64, u64)> {
        rows.filter_map(|row| self.rows.get(row))
            .map(|(start, row)| (*start, start.strict_add(u64::from(row.stored_bytes))))
    }

    /// Checks and decompresses row `row` into `output` from `column`, the whole frames column's
    /// stored bytes, which start at `column_start` in the file, and returns its value count.
    pub fn frame_from_column(
        &self,
        (column, column_start): (&[u8], u64),
        row: usize,
        decompressor: &mut Decompressor,
        output: &mut Vec<u8>,
    ) -> Result<usize, Refusal> {
        let &(start, frame) = self.rows.get(row).ok_or(Refusal)?;
        let at = usize::try_from(start.checked_sub(column_start).ok_or(Refusal)?)
            .map_err(|_| Refusal)?;
        let length = usize::try_from(frame.stored_bytes).map_err(|_| Refusal)?;
        let end = at.checked_add(length).ok_or(Refusal)?;
        let stored = column.get(at..end).ok_or(Refusal)?;
        frame_decompressed(stored, frame, decompressor, output)
    }

    /// Reads row `row`, checks its CRC32C and decompresses it into `output`, from the bytes the
    /// file's first read or last load took or else from one read into `scratch`, and returns its
    /// value count.
    pub fn frame_read(
        &self,
        file: &ColumnFile,
        source: &(impl ReadAt + ?Sized),
        row: usize,
        buffers: Buffers<'_>,
    ) -> Result<usize, ReadError> {
        let Buffers {
            decompressor,
            scratch,
            output,
        } = buffers;
        let &(start, frame) = self.rows.get(row).ok_or(Refusal)?;
        let end = start.strict_add(u64::from(frame.stored_bytes));
        let stored = if let Some(stored) = file.stored_range(start, end) {
            stored
        } else {
            scratch.clear();
            scratch.resize(usize::try_from(frame.stored_bytes).map_err(|_| Refusal)?, 0);
            source
                .read_exact_at(scratch, start)
                .map_err(|error| ReadError::of(&error))?;
            scratch.as_slice()
        };
        frame_decompressed(stored, frame, decompressor, output).map_err(ReadError::from)
    }
}

/// Checks a row's stored bytes against its CRC32C and decompresses them into `output`, and
/// returns its value count.
fn frame_decompressed(
    stored: &[u8],
    frame: FrameRow,
    decompressor: &mut Decompressor,
    output: &mut Vec<u8>,
) -> Result<usize, Refusal> {
    if crc32c(stored) != frame.crc {
        return Err(Refusal);
    }
    output.clear();
    output.resize(
        usize::try_from(frame.decompressed_bytes).map_err(|_| Refusal)?,
        0,
    );
    if frame.stored == STORED_RAW {
        output.copy_from_slice(stored);
    } else {
        decompressor.decompress(stored, output)?;
    }
    usize::try_from(frame.value_count).map_err(|_| Refusal)
}

impl Default for FrameIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads and checks one row of an index.
fn row_decode(cursor: &mut Cursor<'_>) -> Result<FrameRow, Refusal> {
    let stored = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
    let row = FrameRow {
        stored,
        stored_bytes: cursor.unsigned_u32()?,
        decompressed_bytes: cursor.unsigned_u32()?,
        value_count: cursor.unsigned_u32()?,
        crc: cursor.unsigned_u32()?,
    };
    let (stored_bytes, decompressed) = (
        usize::try_from(row.stored_bytes).map_err(|_| Refusal)?,
        usize::try_from(row.decompressed_bytes).map_err(|_| Refusal)?,
    );
    let values = usize::try_from(row.value_count).map_err(|_| Refusal)?;
    let fits = match row.stored {
        STORED_RAW => stored_bytes == decompressed && stored_bytes < COLUMN_RAW_BELOW,
        STORED_ZSTD => stored_bytes >= 4,
        _ => false,
    };
    if !fits
        || decompressed > FRAME_RAW_BYTES_MAX
        || stored_bytes > FRAME_STORED_BYTES_MAX
        || values > FRAME_ROW_VALUES_MAX
        || decompressed > values.saturating_mul(VARINT_BYTES_MAX)
    {
        return Err(Refusal);
    }
    Ok(row)
}
