use super::{
    ColumnFile, ColumnFileWriter, FORM_SIGNED, FORM_UNSIGNED, Segments, StreamedColumnWriter,
    open_checked,
};
use crate::bounds::{DIRECTORY_ENTRY_BYTES, PREFIX_BYTES};
use crate::compression::Decompressor;
use crate::crc::crc32c;
use crate::varint::Cursor;
use crate::{ReadError, Refusal};

const MAGIC: [u8; 8] = *b"FDTEST01";

/// A file of three columns: a small one stored raw, then two that compress.
fn file() -> Vec<u8> {
    let mut writer = ColumnFileWriter::new(3);
    let mut bytes = Vec::new();
    writer
        .begin(3, |fields| fields.bytes(b"minute 13:04"))
        .unwrap();
    writer
        .column(&mut bytes, 10, FORM_UNSIGNED, |values| {
            values.unsigned(7)?;
            Ok(1)
        })
        .unwrap();
    for id in [20, 30] {
        writer
            .column(&mut bytes, id, FORM_SIGNED, |values| {
                for value in 0..1_000 {
                    values.signed(value % 13 - 6)?;
                }
                Ok(1_000)
            })
            .unwrap();
    }
    writer.finish(&mut bytes, MAGIC).unwrap();
    bytes
}

fn values(file: &ColumnFile, bytes: &[u8], id: u64) -> Result<Vec<i64>, ReadError> {
    let entry = file.entry(id).ok_or(Refusal)?;
    let mut stored = Vec::new();
    let mut output = Vec::new();
    ColumnFile::column(
        bytes,
        entry,
        &mut Decompressor::new(),
        &mut stored,
        &mut output,
    )?;
    let mut cursor = Cursor::new(&output);
    let mut read = Vec::new();
    for _value in 0..entry.value_count {
        read.push(cursor.signed()?);
    }
    Ok(read)
}

/// Rewrites the header's CRC32C after a test changed the header, so only the change it made is
/// left for the reader to find.
fn header_crc_fixed(bytes: &mut [u8]) {
    let length = usize::try_from(u32::from_le_bytes(bytes[12..16].try_into().unwrap())).unwrap();
    let crc = crc32c(&bytes[PREFIX_BYTES..PREFIX_BYTES + length]);
    bytes[16..20].copy_from_slice(&crc.to_le_bytes());
}

/// The offset of directory entry `index` in the file.
fn entry_offset(bytes: &[u8], index: usize) -> usize {
    let fields = usize::try_from(u32::from_le_bytes(bytes[64..68].try_into().unwrap())).unwrap();
    PREFIX_BYTES + 4 + fields + index * DIRECTORY_ENTRY_BYTES
}

#[test]
fn a_file_s_columns_read_back_as_written() {
    // Goal: a reader gets back each column's values and the header's fields.
    // Method: write three columns, one raw and two compressed, and read each.
    let bytes = file();
    let mut read = ColumnFile::new();

    read.read(bytes.as_slice(), MAGIC).unwrap();

    assert_eq!(read.fields, b"minute 13:04");
    assert_eq!(read.entries.len(), 3);
    assert_eq!(read.entries[0].stored, super::STORED_RAW);
    assert_eq!(read.entries[1].stored, super::STORED_ZSTD);
    assert_eq!(values(&read, &bytes, 30).unwrap().len(), 1_000);
    assert_eq!(values(&read, &bytes, 30).unwrap()[14], 14 % 13 - 6);
}

mod when_the_file_is_damaged {
    use super::*;

    fn refused(bytes: &[u8]) -> bool {
        ColumnFile::new().read(bytes, MAGIC) == Err(ReadError::Refused)
    }

    #[test]
    fn a_changed_header_is_refused_by_its_crc() {
        // Goal: a header whose bytes changed is never parsed.
        // Method: flip a bit of the fields.
        let mut bytes = file();
        bytes[PREFIX_BYTES + 5] ^= 4;

        assert!(refused(&bytes));
    }

    #[test]
    fn a_changed_column_is_refused_by_its_crc() {
        // Goal: a column whose bytes changed is refused, while the rest of the file reads.
        // Method: flip a bit inside the last column and read it and the one before.
        let mut bytes = file();
        let last = bytes.len() - 3;
        bytes[last] ^= 1;
        let mut read = ColumnFile::new();

        read.read(bytes.as_slice(), MAGIC).unwrap();

        assert_eq!(values(&read, &bytes, 30), Err(ReadError::Refused));
        assert!(values(&read, &bytes, 20).is_ok());
    }

    #[test]
    fn ids_out_of_order_are_refused() {
        // Goal: each id appears once, in order, so no column can be counted twice.
        // Method: give the third entry the second's id and fix the header's CRC.
        let mut bytes = file();
        let third = entry_offset(&bytes, 2);
        bytes[third..third + 8].copy_from_slice(&20_u64.to_le_bytes());
        header_crc_fixed(&mut bytes);

        assert!(refused(&bytes));
    }

    #[test]
    fn a_column_past_the_file_s_end_is_refused() {
        // Goal: no column is read past the file.
        // Method: cut the file's last byte.
        let bytes = file();

        assert!(refused(&bytes[..bytes.len() - 1]));
    }

    #[test]
    fn overlapping_columns_are_refused() {
        // Goal: no two columns share bytes.
        // Method: point the third column at the second's offset and fix the header's CRC.
        let mut bytes = file();
        let second = entry_offset(&bytes, 1);
        let third = entry_offset(&bytes, 2);
        let offset: [u8; 4] = bytes[second + 16..second + 20].try_into().unwrap();
        bytes[third + 16..third + 20].copy_from_slice(&offset);
        header_crc_fixed(&mut bytes);

        assert!(refused(&bytes));
    }

    #[test]
    fn a_length_its_values_could_not_fill_is_refused() {
        // Goal: a column cannot state a decompressed length past ten bytes a value, which a
        // frame could use to claim memory.
        // Method: say the second column holds one value and fix the header's CRC.
        let mut bytes = file();
        let second = entry_offset(&bytes, 1);
        bytes[second + 12..second + 16].copy_from_slice(&1_u32.to_le_bytes());
        header_crc_fixed(&mut bytes);

        assert!(refused(&bytes));
    }

    #[test]
    fn another_magic_is_refused() {
        // Goal: an hour file is never read as a minute file, nor any other file as either.
        // Method: read a file under another magic.
        assert_eq!(
            ColumnFile::new().read(file().as_slice(), *b"FDHOURF1"),
            Err(ReadError::Refused)
        );
    }
}

mod open_checked {
    use super::*;

    fn directory() -> std::path::PathBuf {
        let directory = scratch::directory().join(format!(
            "recording-files-open-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn refuses_a_fifo_without_waiting_for_a_writer() {
        // Goal: a FIFO named like a minute file cannot hang the reading thread.
        // Method: make a FIFO and open it; a blocking open would never return.
        let directory = directory();
        let path = directory.join("13-04Z-run-0-1.minute");
        let made = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap();

        let (sender, receiver) = std::sync::mpsc::channel();
        let opening = path.clone();
        std::thread::spawn(move || sender.send(open_checked(&opening).is_err()));
        let refused = receiver.recv_timeout(std::time::Duration::from_secs(5));
        std::fs::remove_dir_all(&directory).unwrap();

        assert!(made.success());
        assert_eq!(refused, Ok(true));
    }

    #[test]
    fn refuses_a_symbolic_link() {
        // Goal: a link in a crafted recording cannot point a reader at another file.
        // Method: link to a regular file and open the link.
        let directory = directory();
        let target = directory.join("target");
        std::fs::write(&target, b"bytes").unwrap();
        let link = directory.join("13-04Z-run-0-1.minute");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let opened = open_checked(&link);
        let direct = open_checked(&target);
        std::fs::remove_dir_all(&directory).unwrap();

        assert!(opened.is_err());
        assert!(direct.is_ok());
    }
}

mod when_a_page_loads_its_columns {
    use std::cell::Cell;
    use std::io;

    use super::*;
    use crate::read_at::ReadAt;

    /// A file in memory that counts the reads made of it.
    struct Counted<'bytes> {
        bytes: &'bytes [u8],
        reads: Cell<u32>,
    }

    impl ReadAt for Counted<'_> {
        fn length(&self) -> io::Result<u64> {
            self.bytes.length()
        }

        fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
            self.reads.set(self.reads.get() + 1);
            self.bytes.read_at(buffer, offset)
        }
    }

    /// A file whose columns 20 and 30 lie together past its first read, column 40 fills
    /// about 190 KB after them, and column 50 follows it.
    fn spread() -> Vec<u8> {
        let mut writer = ColumnFileWriter::new(3);
        let mut bytes = Vec::new();
        writer.begin(5, |fields| fields.bytes(b"spread")).unwrap();
        for (id, values_count) in [(10, 20_000), (20, 40), (30, 40), (40, 40_000), (50, 40)] {
            writer
                .column(&mut bytes, id, FORM_SIGNED, |values| {
                    for value in 0..values_count {
                        let noise = (value * 2_654_435_761_u64) ^ (id << 40);
                        values.signed((noise % 9_000_000_000).cast_signed())?;
                    }
                    Ok(usize::try_from(values_count).unwrap())
                })
                .unwrap();
        }
        writer.finish(&mut bytes, MAGIC).unwrap();
        bytes
    }

    /// The reads `ids` take once the header is read, and each column's values.
    fn loaded(bytes: &[u8], ids: &[u64]) -> (u32, Vec<Result<usize, ReadError>>) {
        let source = Counted {
            bytes,
            reads: Cell::new(0),
        };
        let mut file = ColumnFile::new();
        file.read(&source, MAGIC).unwrap();
        source.reads.set(0);
        let (mut decompressor, mut scratch, mut output) =
            (Decompressor::new(), Vec::new(), Vec::new());

        let loaded = file.load(&source, ids);
        let columns = ids
            .iter()
            .map(|&id| {
                let entry = *file.entry(id).ok_or(Refusal)?;
                loaded?;
                file.column_read(
                    &source,
                    &entry,
                    &mut decompressor,
                    &mut scratch,
                    &mut output,
                )?;
                Ok(output.len())
            })
            .collect();
        (source.reads.get(), columns)
    }

    #[test]
    fn a_column_within_the_first_read_takes_no_other_read() {
        // Goal: a small file's columns come from the read that took its header.
        // Method: load and read every column of a file shorter than the first read.
        let bytes = file();

        let (reads, columns) = loaded(&bytes, &[10, 20, 30]);

        assert_eq!(reads, 0);
        assert!(columns.iter().all(Result::is_ok));
    }

    #[test]
    fn columns_lying_together_take_one_read() {
        // Goal: a page's columns that lie next to each other cost one read, not one each.
        // Method: load two adjacent columns past the first read.
        let bytes = spread();

        let (reads, columns) = loaded(&bytes, &[20, 30]);

        assert_eq!(reads, 1);
        assert!(columns.iter().all(Result::is_ok));
    }

    #[test]
    fn columns_far_apart_take_a_read_each() {
        // Goal: a load never reads hundreds of kilobytes a page does not need to save a read.
        // Method: load two columns with about 190 KB of another column between them.
        let bytes = spread();

        let (reads, columns) = loaded(&bytes, &[20, 50]);

        assert_eq!(reads, 2);
        assert!(columns.iter().all(Result::is_ok));
    }

    #[test]
    fn a_second_load_takes_the_place_of_the_first() {
        // Goal: what loads keep never passes the file, however many a page makes, and a column
        // only an earlier load took still reads, in one read of its own.
        // Method: load column 20, then column 50, and read column 20 again.
        let bytes = spread();
        let source = Counted {
            bytes: &bytes,
            reads: Cell::new(0),
        };
        let mut file = ColumnFile::new();
        file.read(&source, MAGIC).unwrap();
        let (mut decompressor, mut scratch, mut output) =
            (Decompressor::new(), Vec::new(), Vec::new());
        file.load(&source, &[20]).unwrap();
        file.load(&source, &[50]).unwrap();
        source.reads.set(0);

        let entry = *file.entry(20).unwrap();
        let read = file.column_read(
            &source,
            &entry,
            &mut decompressor,
            &mut scratch,
            &mut output,
        );

        assert!(read.is_ok());
        assert_eq!(source.reads.get(), 1);
    }

    #[test]
    fn a_loaded_column_that_differs_from_its_crc_is_refused() {
        // Goal: a column taken from a load is checked as one read on its own is.
        // Method: flip a byte of column 20 and load it.
        let mut bytes = spread();
        let mut file = ColumnFile::new();
        file.read(bytes.as_slice(), MAGIC).unwrap();
        let offset = usize::try_from(file.entry(20).unwrap().offset).unwrap();
        bytes[offset + 2] ^= 0x10;

        let (_, columns) = loaded(&bytes, &[20]);

        assert_eq!(columns, [Err(ReadError::Refused)]);
    }
}

#[test]
fn a_file_that_cannot_be_read_is_unreadable_rather_than_refused() {
    // Goal: a read the disk fails is told from damaged bytes, so a caller tries again rather
    // than draw a gap or leave the file out (review ST6).
    // Method: read a file whose every read fails.
    let bytes = file();
    let source = crate::test_files::FailingSource {
        bytes: &bytes,
        fails_from: 0,
    };

    let read = ColumnFile::new().read(&source, MAGIC);

    assert_eq!(read, Err(ReadError::Unreadable(std::io::ErrorKind::Other)));
}

/// The values of the streamed file's columns: one value, none, and 300,000 that take more than one
/// chunk, each column's values as segments of at most 1,000.
fn streamed_values(id: u64) -> Vec<i64> {
    match id {
        10 => vec![7],
        20 => Vec::new(),
        _ => (0..300_000).map(|value| value % 977 - 400).collect(),
    }
}

/// Gives `values` to `segments` 1,000 at a time.
fn segments_of(values: &[i64], segments: &mut impl Segments) -> std::io::Result<()> {
    for chunk in values.chunks(1_000) {
        segments.segment(1_000 * 10, |writer| {
            for &value in chunk {
                writer.signed(value)?;
            }
            Ok(chunk.len())
        })?;
    }
    Ok(())
}

#[test]
fn a_streamed_column_is_the_column_one_call_writes() {
    // Goal: a writer that never holds a whole column writes the same file as one that encodes
    // each column whole, for a column stored raw, an empty one and one of several chunks.
    // Method: write three columns with each writer, the streamed one measuring each column and
    // then writing it in segments, and compare the two files.
    let ids = [10, 20, 30];
    let mut whole = ColumnFileWriter::new(3);
    let mut whole_bytes = Vec::new();
    whole.begin(ids.len(), |fields| fields.bytes(b"m")).unwrap();
    for id in ids {
        let values = streamed_values(id);
        whole
            .column(&mut whole_bytes, id, FORM_SIGNED, |writer| {
                for &value in &values {
                    writer.signed(value)?;
                }
                Ok(values.len())
            })
            .unwrap();
    }
    whole.finish(&mut whole_bytes, MAGIC).unwrap();
    let mut streamed = StreamedColumnWriter::new(3);
    let mut streamed_bytes = Vec::new();

    streamed
        .begin(ids.len(), |fields| fields.bytes(b"m"))
        .unwrap();
    for id in ids {
        let values = streamed_values(id);
        let measured = streamed
            .measure(|measure| segments_of(&values, measure))
            .unwrap();
        streamed
            .column(&mut streamed_bytes, id, FORM_SIGNED, measured, |write| {
                segments_of(&values, write)
            })
            .unwrap();
    }
    streamed.finish(&mut streamed_bytes, MAGIC).unwrap();

    assert_eq!(streamed_bytes, whole_bytes);
}

/// `values` with its value at 5 encoding to another length.
fn values_changed(mut values: Vec<i64>) -> Vec<i64> {
    values[5] = 1 << 40;
    values
}

macro_rules! values_differ_cases {
    ($($name:ident: $measured:expr, $written:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a column is measured and then written from a second read of its values,
                // so values that changed between the two, as a file changed on disk would give,
                // fail the column rather than write an entry that does not describe it.
                // Method: measure one list of values and write another.
                let measured_values: Vec<i64> = $measured;
                let written: Vec<i64> = $written;
                let mut writer = StreamedColumnWriter::new(3);
                let mut bytes = Vec::new();
                writer.begin(1, |fields| fields.bytes(b"m")).unwrap();
                let measured = writer
                    .measure(|measure| segments_of(&measured_values, measure))
                    .unwrap();

                let column = writer.column(&mut bytes, 30, FORM_SIGNED, measured, |write| {
                    segments_of(&written, write)
                });

                assert_eq!(column.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
            }
        )*
    };
}

values_differ_cases! {
    a_streamed_column_with_a_value_changed_since_its_measure_fails:
        streamed_values(30), values_changed(streamed_values(30));
    a_streamed_column_with_a_value_fewer_than_its_measure_fails:
        streamed_values(30), streamed_values(30)[1..].to_vec();
    a_raw_column_with_more_values_than_its_measure_fails: streamed_values(10), vec![7, 7];
}
