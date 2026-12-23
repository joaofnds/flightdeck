//! An hour or day file as its build would have written it of the minute files that lie beside it,
//! in a recording generated from one hour or in a copy of a recording. A reader takes one only
//! where the minute files it names are those of its day directory, by name and inode
//! (docs/recording-format.md, Verifying the inputs of a summary), and otherwise reads the
//! minutes, so a file copied byte for byte would be timed reading every minute it stands for.
use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use recording_files::column::{
    CONTAINER_VERSION, ColumnFile, ColumnFileWriter, Entry, FORM_NAMES, FORM_UNSIGNED,
};
use recording_files::compression::Decompressor;
use recording_files::names::minute_name;
use recording_files::period::{Period, ids};
use recording_files::varint::{Cursor, Writer};
use recording_files::{ReadAt, Refusal};

use super::{date, invalid};

/// The zstd level a build compresses its columns at.
const COMPRESSION_LEVEL: i32 = 3;
/// The magic of a file that holds the rewritten columns until the placed file takes them.
const REWRITTEN_MAGIC: [u8; 8] = *b"placed\0\0";

/// A generated minute file's bytes under a stand-in inode, so an hour builds from them before
/// they are files. `placed` gives the hour the inodes of the files it stands beside.
pub(super) struct Unplaced<'bytes>(pub(super) &'bytes [u8]);

impl ReadAt for Unplaced<'_> {
    fn inode(&self) -> io::Result<Option<u64>> {
        Ok(Some(0))
    }

    fn length(&self) -> io::Result<u64> {
        self.0.length()
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        self.0.read_at(buffer, offset)
    }
}

/// `template`, an hour or day file, as the file of wall hour or day `start`: its fields and its
/// sources at that start, each source under the inode `inode_of` gives its minute file's path
/// within the recording, or its own where that gives none, and its other columns' stored bytes
/// as they were.
pub(super) fn placed(
    template: &[u8],
    (period, start): (Period, u64),
    inode_of: impl Fn(&Path) -> io::Result<Option<u64>>,
) -> io::Result<Vec<u8>> {
    let mut file = ColumnFile::new();
    file.read(template, period.magic()).map_err(invalid)?;
    let mut cursor = Cursor::new(file.fields());
    let move_seconds = Move {
        from: cursor.unsigned()? * period.seconds(),
        to: start * period.seconds(),
    };
    let stamp = move_seconds.of(cursor.unsigned()?);
    let mut fields = vec![0; 32];
    let mut writer = Writer::new(&mut fields);
    writer.unsigned(start)?;
    writer.unsigned(stamp)?;
    let length = writer.length();
    fields.truncate(length);
    fields.extend_from_slice(cursor.take(cursor.remaining())?);

    let mut sources = sources(&file, template)?;
    for source in &mut sources {
        source.minute = move_seconds.of(source.minute * 60) / 60; // exact, as a period is minutes
        source.stamp = move_seconds.of(source.stamp);
        source.inode = inode_of(&source.path())?.unwrap_or(source.inode);
    }
    let oldest_stamp = move_seconds.of(oldest_stamp(&file, template)?);
    let rewritten = rewritten(oldest_stamp, &sources)?;
    let mut rewritten_file = ColumnFile::new();
    rewritten_file
        .read(rewritten.as_slice(), REWRITTEN_MAGIC)
        .map_err(invalid)?;

    let mut columns = Vec::with_capacity(file.entries().len());
    for entry in file.entries() {
        columns.push(match rewritten_file.entry(entry.id) {
            Some(entry) => (*entry, stored(&rewritten, entry)?),
            None => (*entry, stored(template, entry)?),
        });
    }
    assembled(period.magic(), &fields, &columns)
}

/// The inode of the minute file at `path`, made empty where there is none. A real day's
/// directory holds each minute file its hour and day files name, so listing the generated one
/// costs what listing a real one does.
pub(super) fn minute_inode(path: &Path) -> io::Result<Option<u64>> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    Ok(Some(file.metadata()?.ino()))
}

/// A move of a period's wall seconds from the period that starts at `from` to that at `to`.
struct Move {
    from: u64,
    to: u64,
}

impl Move {
    fn of(&self, second: u64) -> u64 {
        second + self.to - self.from
    }
}

/// A range of ticks of one minute file, as the sources column holds it.
struct Source {
    minute: u64,
    run: [u8; 16],
    part: u32,
    stamp: u64,
    inode: u64,
    /// The range's first tick, its wall second within the minute and its count of ticks.
    ticks: [u64; 3],
}

impl Source {
    fn read(cursor: &mut Cursor<'_>) -> Result<Self, Refusal> {
        let minute = cursor.unsigned()?;
        let mut run = [0; 16];
        run.copy_from_slice(cursor.take(16)?);
        Ok(Self {
            minute,
            run,
            part: cursor.unsigned_u32()?,
            stamp: cursor.unsigned()?,
            inode: cursor.unsigned()?,
            ticks: [cursor.unsigned()?, cursor.unsigned()?, cursor.unsigned()?],
        })
    }

    fn write(&self, writer: &mut Writer<'_>) -> Result<(), Refusal> {
        writer.unsigned(self.minute)?;
        writer.bytes(&self.run)?;
        writer.unsigned(u64::from(self.part))?;
        writer.unsigned(self.stamp)?;
        writer.unsigned(self.inode)?;
        self.ticks
            .iter()
            .try_for_each(|&tick| writer.unsigned(tick))
    }

    /// Its minute file's path within the recording.
    fn path(&self) -> PathBuf {
        let name = minute_name(self.minute, self.run, self.part, self.stamp);
        let day = date(self.minute / 1_440); // floors to the day that holds the minute
        Path::new(&day).join(name.as_str())
    }
}

fn sources(file: &ColumnFile, template: &[u8]) -> io::Result<Vec<Source>> {
    let (count, bytes) = column(file, template, ids::SOURCES)?;
    let mut cursor = Cursor::new(&bytes);
    let sources = (0..count)
        .map(|_| Source::read(&mut cursor))
        .collect::<Result<_, _>>()?;
    if !cursor.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(sources)
}

fn oldest_stamp(file: &ColumnFile, template: &[u8]) -> io::Result<u64> {
    let (_, bytes) = column(file, template, ids::OLDEST_STAMP)?;
    Ok(Cursor::new(&bytes).unsigned()?)
}

/// The count of values of column `id` of `file`, whose bytes are `template`, and its bytes
/// decompressed.
fn column(file: &ColumnFile, template: &[u8], id: u64) -> io::Result<(u32, Vec<u8>)> {
    let entry = file.entry(id).ok_or(io::ErrorKind::InvalidData)?;
    let mut bytes = Vec::new();
    ColumnFile::column_from(
        stored(template, entry)?,
        entry,
        &mut Decompressor::new(),
        &mut bytes,
    )?;
    Ok((entry.value_count, bytes))
}

/// A file of the two columns a placed file holds anew.
fn rewritten(oldest_stamp: u64, sources: &[Source]) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut writer = ColumnFileWriter::new(COMPRESSION_LEVEL);
    writer.begin(2, |_| Ok(()))?;
    writer.column(&mut bytes, ids::OLDEST_STAMP, FORM_UNSIGNED, |values| {
        values.unsigned(oldest_stamp)?;
        Ok(1)
    })?;
    writer.column(&mut bytes, ids::SOURCES, FORM_NAMES, |values| {
        sources.iter().try_for_each(|source| source.write(values))?;
        Ok(sources.len())
    })?;
    writer.finish(&mut bytes, REWRITTEN_MAGIC)?;
    Ok(bytes)
}

/// The stored bytes of `entry` in the file whose bytes are `file`, whose directory passed its
/// checks, so the entry lies within it.
fn stored<'file>(file: &'file [u8], entry: &Entry) -> io::Result<&'file [u8]> {
    let index = |value: u32| usize::try_from(value).map_err(io::Error::other);
    let start = index(entry.offset)?;
    Ok(&file[start..start + index(entry.stored_bytes)?])
}

/// The file of `fields` and `columns`, each an entry and its stored bytes, one after the other.
fn assembled(magic: [u8; 8], fields: &[u8], columns: &[(Entry, &[u8])]) -> io::Result<Vec<u8>> {
    let word = |value: usize| u32::try_from(value).map_err(io::Error::other);
    let mut header = word(fields.len())?.to_le_bytes().to_vec();
    header.extend_from_slice(fields);
    let mut offset = 64 + header.len() + columns.len() * 32;
    for (entry, bytes) in columns {
        let placed = Entry {
            offset: word(offset)?,
            ..*entry
        };
        header.extend_from_slice(&placed.encode());
        offset += bytes.len();
    }

    let mut file = vec![0; 64];
    file[0..8].copy_from_slice(&magic);
    file[8..12].copy_from_slice(&CONTAINER_VERSION.to_le_bytes());
    file[12..16].copy_from_slice(&word(header.len())?.to_le_bytes());
    file[16..20].copy_from_slice(&recording_files::crc32c(&header).to_le_bytes());
    file.extend_from_slice(&header);
    for (_, bytes) in columns {
        file.extend_from_slice(bytes);
    }
    assert_eq!(file.len(), offset);
    Ok(file)
}
