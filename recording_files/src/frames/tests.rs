use std::cell::Cell;
use std::io;

use super::{Buffers, FrameIndex, FramesWriter};
use crate::ReadError;
use crate::allocator_count::allocator_calls_in;
use crate::column::{ColumnFile, ColumnFileWriter, FORM_UNSIGNED, FramesIds};
use crate::compression::Decompressor;
use crate::read_at::ReadAt;
use crate::test_files::{columns_of, columns_written};
use crate::varint::Cursor;

const MAGIC: [u8; 8] = *b"FDTEST02";
const INDEX: u64 = 20;
const FRAMES: u64 = 21;

/// A file in memory that counts the bytes read from it.
struct Counted<'bytes> {
    bytes: &'bytes [u8],
    read: Cell<u64>,
}

impl ReadAt for Counted<'_> {
    fn length(&self) -> io::Result<u64> {
        self.bytes.length()
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        let count = self.bytes.read_at(buffer, offset)?;
        self.read
            .set(self.read.get() + u64::try_from(count).unwrap());
        Ok(count)
    }
}

/// Row `row`'s values: its number, then `row` times 800 values that compress poorly, so row
/// 0 is stored raw and the later rows lie far apart, each within a row's bound of values.
fn row_values(row: u64) -> Vec<u64> {
    let mut values = vec![row];
    values.extend((0..row * 800).map(|value| (value * 2_654_435_761 + row) % 1_000_003));
    values
}

/// A file of a small column, then an index and a frames column of `rows` rows.
fn file(rows: u64) -> Vec<u8> {
    let mut frames = FramesWriter::new();
    for row in 0..rows {
        frames
            .frame(|values| {
                let row_values = row_values(row);
                for &value in &row_values {
                    values.unsigned(value)?;
                }
                Ok(row_values.len())
            })
            .unwrap();
    }
    let mut writer = ColumnFileWriter::new(3);
    let mut bytes = Vec::new();
    writer.begin(3, |fields| fields.bytes(b"frames")).unwrap();
    writer
        .column(&mut bytes, 10, FORM_UNSIGNED, |values| {
            values.unsigned(1)?;
            Ok(1)
        })
        .unwrap();
    let ids = FramesIds {
        index: INDEX,
        frames: FRAMES,
    };
    writer.frames(&mut bytes, ids, &frames).unwrap();
    writer.finish(&mut bytes, MAGIC).unwrap();
    bytes
}

/// Row `row` of `bytes` read alone, and the bytes its read took past the header.
fn row_read(bytes: &[u8], row: usize) -> (Result<Vec<u64>, ReadError>, u64) {
    let source = Counted {
        bytes,
        read: Cell::new(0),
    };
    let mut file = ColumnFile::new();
    file.read(&source, MAGIC).unwrap();
    let (mut decompressor, mut scratch, mut output) = (Decompressor::new(), Vec::new(), Vec::new());
    let mut index = FrameIndex::new();
    let read = index
        .read(
            &file,
            &source,
            FramesIds {
                index: INDEX,
                frames: FRAMES,
            },
            Buffers {
                decompressor: &mut decompressor,
                scratch: &mut scratch,
                output: &mut output,
            },
        )
        .and_then(|()| {
            source.read.set(0);
            file.load_ranges(&source, index.ranges([row].into_iter()))?;
            let count = index.frame_read(
                &file,
                &source,
                row,
                Buffers {
                    decompressor: &mut decompressor,
                    scratch: &mut scratch,
                    output: &mut output,
                },
            )?;
            let mut cursor = Cursor::new(&output);
            (0..count)
                .map(|_| cursor.unsigned().map_err(ReadError::from))
                .collect()
        });
    (read, source.read.get())
}

#[test]
fn each_row_reads_back_alone() {
    // Goal: a reader gets back any one row of a frames column without the others.
    // Method: write five rows, the first small enough to be stored raw, and read each alone.
    let bytes = file(5);

    for row in 0..5 {
        assert_eq!(
            row_read(&bytes, row).0,
            Ok(row_values(u64::try_from(row).unwrap()))
        );
    }
}

#[test]
fn reading_one_row_reads_none_of_the_others() {
    // Goal: a page that draws one App reads that App's bytes, not the column's.
    // Method: read row 4 of five, past the file's first read, and count the bytes read.
    let bytes = file(5);
    let mut file = ColumnFile::new();
    file.read(bytes.as_slice(), MAGIC).unwrap();
    let frames = file.entry(FRAMES).unwrap().stored_bytes;

    let (read, bytes_read) = row_read(&bytes, 4);

    assert!(read.is_ok());
    assert!(
        bytes_read < u64::from(frames) / 2,
        "{bytes_read} of {frames}"
    );
}

#[test]
fn a_row_that_differs_from_its_crc_is_refused() {
    // Goal: each row is checked on its own, since a reader of one row never sees the column's
    // CRC.
    // Method: flip a bit of row 0, stored raw so only its CRC can tell, and read it, and read
    // row 1 beside it.
    let mut bytes = file(5);
    let mut file = ColumnFile::new();
    file.read(bytes.as_slice(), MAGIC).unwrap();
    let mut index = FrameIndex::new();
    index
        .read(
            &file,
            bytes.as_slice(),
            FramesIds {
                index: INDEX,
                frames: FRAMES,
            },
            Buffers {
                decompressor: &mut Decompressor::new(),
                scratch: &mut Vec::new(),
                output: &mut Vec::new(),
            },
        )
        .unwrap();
    let (start, _) = index.ranges([0].into_iter()).next().unwrap();
    bytes[usize::try_from(start).unwrap()] ^= 0x04;

    assert_eq!(row_read(&bytes, 0).0, Err(ReadError::Refused));
    assert!(row_read(&bytes, 1).0.is_ok());
}

#[test]
fn an_index_whose_rows_do_not_fill_the_column_is_refused() {
    // Goal: an index cannot place a row past its column, nor leave bytes of it unnamed.
    // Method: write the index again with its last row's stored length one byte longer.
    let bytes = file(3);
    let (mut columns, fields) = columns_of(&bytes, MAGIC);
    let index = columns
        .iter_mut()
        .find(|column| column.id == INDEX)
        .unwrap();
    let mut cursor = Cursor::new(&index.bytes);
    let mut values: Vec<u64> = (0..index.count)
        .map(|_| cursor.unsigned().unwrap())
        .collect();
    let last = values.len() - 4;
    values[last] += 1;
    let mut raw = vec![0_u8; 1_024];
    let mut writer = crate::varint::Writer::new(&mut raw);
    for &value in &values {
        writer.unsigned(value).unwrap();
    }
    let length = writer.length();
    raw.truncate(length);
    index.bytes = raw;
    let changed = columns_written(&(columns, fields), MAGIC).unwrap();

    assert_eq!(row_read(&changed, 0).0, Err(ReadError::Refused));
}

#[test]
fn writing_frames_allocates_nothing() {
    // Goal: the collector writes an hour's and a day's frames, so writing one may not allocate
    // (coding-style.md, Memory).
    // Method: make the frames writer, then count the allocator's calls over a thousand rows.
    let mut frames = FramesWriter::new();

    let calls = allocator_calls_in(|| {
        for _pass in 0..2 {
            frames.clear();
            for row in 0..1_000_u64 {
                frames
                    .frame(|values| {
                        for value in 0..row % 300 {
                            values.unsigned(value * row)?;
                        }
                        Ok(usize::try_from(row % 300).unwrap())
                    })
                    .unwrap();
            }
        }
    });

    assert_eq!(calls, 0);
}
