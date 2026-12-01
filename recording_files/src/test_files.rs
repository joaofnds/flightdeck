//! Takes a minute, hour or day file apart into its columns and writes it again, every CRC made to
//! match, so a test can change one column's decompressed bytes and reach that column's decoder.
use crate::column::{ColumnFile, ColumnFileWriter, STORED_FRAMES};
use crate::compression::Decompressor;

/// One column of a file: its id, form, value count and decompressed bytes, or for a frames
/// column its stored rows, which `frames` marks with their decompressed length.
#[derive(Clone)]
pub(crate) struct Column {
    pub id: u64,
    pub form: u8,
    pub count: u32,
    pub bytes: Vec<u8>,
    pub frames: Option<u32>,
}

/// The columns of a file and its header's fields.
pub(crate) type Columns = (Vec<Column>, Vec<u8>);

pub(crate) fn columns_of(valid: &[u8], magic: [u8; 8]) -> Columns {
    let mut file = ColumnFile::new();
    file.read(valid, magic).unwrap();
    let mut decompressor = Decompressor::new();
    let mut columns = Vec::new();
    for entry in &file.entries {
        let (mut stored, mut raw) = (Vec::new(), Vec::new());
        let frames = (entry.stored == STORED_FRAMES).then_some(entry.decompressed_bytes);
        if frames.is_some() {
            let start = usize::try_from(entry.offset).unwrap();
            let end = start + usize::try_from(entry.stored_bytes).unwrap();
            raw.extend_from_slice(&valid[start..end]);
        } else {
            ColumnFile::column(valid, entry, &mut decompressor, &mut stored, &mut raw).unwrap();
        }
        columns.push(Column {
            id: entry.id,
            form: entry.form,
            count: entry.value_count,
            bytes: raw,
            frames,
        });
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
    for column in columns {
        let count = usize::try_from(column.count).unwrap();
        if let Some(decompressed) = column.frames {
            let decompressed = usize::try_from(decompressed).unwrap();
            writer
                .frames_stored(&mut bytes, column.id, (count, decompressed), &column.bytes)
                .ok()?;
        } else {
            writer
                .column(&mut bytes, column.id, column.form, |values| {
                    values.bytes(&column.bytes)?;
                    Ok(count)
                })
                .ok()?;
        }
    }
    writer.finish(&mut bytes, magic).ok()?;
    Some(bytes)
}
