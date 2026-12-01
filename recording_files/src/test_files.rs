//! Takes a minute or hour file apart into its columns and writes it again, every CRC made to
//! match, so a test can change one column's decompressed bytes and reach that column's decoder.
use crate::column::{ColumnFile, ColumnFileWriter};
use crate::compression::Decompressor;

/// The columns of a minute or hour file, each its id, form, value count and decompressed bytes,
/// and its header's fields.
pub(crate) type Columns = (Vec<(u64, u8, u32, Vec<u8>)>, Vec<u8>);

pub(crate) fn columns_of(valid: &[u8], magic: [u8; 8]) -> Columns {
    let mut file = ColumnFile::new();
    file.read(valid, magic).unwrap();
    let mut decompressor = Decompressor::new();
    let mut columns = Vec::new();
    for entry in &file.entries {
        let (mut stored, mut raw) = (Vec::new(), Vec::new());
        ColumnFile::column(valid, entry, &mut decompressor, &mut stored, &mut raw).unwrap();
        columns.push((entry.id, entry.form, entry.value_count, raw));
    }
    (columns, file.fields.clone())
}

/// Writes `columns` and `fields` as a file again, every CRC made to match, none where the
/// writer refuses them.
pub(crate) fn columns_written((columns, fields): &Columns, magic: [u8; 8]) -> Option<Vec<u8>> {
    let mut writer = ColumnFileWriter::new(3);
    let mut bytes = Vec::new();
    writer
        .begin(columns.len(), |writer| writer.bytes(fields))
        .ok()?;
    for (id, form, count, raw) in columns {
        writer
            .column(&mut bytes, *id, *form, |values| {
                values.bytes(raw)?;
                Ok(usize::try_from(*count).unwrap())
            })
            .ok()?;
    }
    writer.finish(&mut bytes, magic).ok()?;
    Some(bytes)
}
