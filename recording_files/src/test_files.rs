//! The fixtures the crate's tests share: a header's facts, and a minute, hour or day file taken
//! apart into its columns and written again, every CRC made to match, so a test can change one
//! column's decompressed bytes and reach that column's decoder.
use std::sync::LazyLock;

use crate::Refusal;
use crate::bounds::FACTS_BYTES_MAX;
use crate::column::{ColumnFile, ColumnFileWriter, FORM_CODES, Segments};
use crate::compression::Decompressor;
use crate::facts::{Facts, Level, facts_encode};
use crate::minute::MINUTE_MAGIC;
use crate::period::Period;
use crate::sparse::{BLOCK_CODES, Codes, CodesWriter};
use crate::summary::{High, LineSummary, Name};
use crate::varint::Writer;

/// Facts that pass their checks and name no fact, for a test that needs a file's facts but none
/// of what they hold.
pub(crate) const FACTS_NONE: [u8; 8] = [0; 8];

/// The facts of a chip of two performance levels of one CPU each, as many as the full second
/// of the lines' tests reads.
pub(crate) static FACTS_TWO_LEVELS: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let facts = Facts {
        model: Some(b"Mac17,8"),
        levels: Some([
            Level {
                name: b"Super",
                logical_cpus: 1,
            },
            Level {
                name: b"Performance",
                logical_cpus: 1,
            },
        ]),
        ..Facts::default()
    };
    let mut bytes = vec![0; FACTS_BYTES_MAX];
    let length = facts_encode(&facts, &mut bytes).unwrap();
    bytes.truncate(length);
    bytes
});

/// A minute with every kind of item, as the recorder's open file and as Flightdeck 0.8.17 sealed
/// it: 60 seconds with a missed tick, processes that start, exec and exit, one nobody read before
/// it exited, a coalition that counts for an App in some seconds, traffic, and CPUs and a fan that
/// go unread for a while.
pub(crate) const EVERY_ITEM_OPEN: &[u8] = include_bytes!("../fixtures/minute4/every_item.open");
pub(crate) const EVERY_ITEM_OLDER: &[u8] = include_bytes!("../fixtures/minute4/every_item.minute");
/// The hour and the day Flightdeck 0.8.32 built of that minute.
pub(crate) const EVERY_ITEM_HOUR: &[u8] = include_bytes!("../fixtures/period/every_item.hour");
pub(crate) const EVERY_ITEM_DAY: &[u8] = include_bytes!("../fixtures/period/every_item.day");
/// Six seconds of six processes and one coalition, as Flightdeck 0.8.20's open file.
pub(crate) const COALITIONS_OPEN: &[u8] = include_bytes!("../fixtures/minute5/coalitions.open");
/// Eight seconds of four processes, as Flightdeck 0.8.30's open file and as the minute it sealed.
pub(crate) const NO_NETWORK_OPEN: &[u8] = include_bytes!("../fixtures/minute5/no_network.open");
pub(crate) const NO_NETWORK_MINUTE: &[u8] = include_bytes!("../fixtures/minute5/no_network.minute");

/// The summary of a span of a line that read `readings`, computed apart from `LineSummary`'s own
/// merge: their count and sum, and the highest value, of the earliest name among equals.
pub(crate) fn span_summary(readings: &[(Name, f64)]) -> LineSummary {
    let highest = readings
        .iter()
        .max_by(|(left_name, left), (right_name, right)| {
            left.total_cmp(right).then(right_name.cmp(left_name))
        });
    LineSummary {
        count: u64::try_from(readings.len()).unwrap(),
        sum: readings.iter().map(|(_, value)| value).sum(),
        high: highest.map(|&(name, value)| High { value, name }),
    }
}

/// One column of a file: its id, form, value count and decompressed bytes.
#[derive(Clone)]
pub(crate) struct Column {
    pub id: u64,
    pub form: u8,
    pub count: u32,
    pub bytes: Vec<u8>,
}

/// The columns of a file and its header's fields.
pub(crate) type Columns = (Vec<Column>, Vec<u8>);

pub(crate) fn columns_of(valid: &[u8], magic: [u8; 8]) -> Columns {
    let mut file = ColumnFile::new();
    file.read(valid, magic).unwrap();
    let mut decompressor = Decompressor::new();
    let mut columns = Vec::new();
    for entry in file.entries() {
        let (mut stored, mut raw) = (Vec::new(), Vec::new());
        ColumnFile::column(valid, entry, &mut decompressor, &mut stored, &mut raw).unwrap();
        columns.push(Column {
            id: entry.id,
            form: entry.form,
            count: entry.value_count,
            bytes: raw,
        });
    }
    (columns, file.fields().to_vec())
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
        writer
            .column(&mut bytes, column.id, column.form, |values| {
                values.bytes(&column.bytes)?;
                Ok(count)
            })
            .ok()?;
    }
    writer.finish(&mut bytes, magic).ok()?;
    Some(bytes)
}

/// A column held in memory, and how many values its segments say it holds.
#[derive(Default)]
pub(crate) struct ColumnHeld {
    pub bytes: Vec<u8>,
    pub values: usize,
}

impl Segments for ColumnHeld {
    fn segment(
        &mut self,
        bytes_max: usize,
        encode: impl FnOnce(&mut Writer<'_>) -> Result<usize, Refusal>,
    ) -> std::io::Result<()> {
        let mut bytes = vec![0; bytes_max];
        let mut writer = Writer::new(&mut bytes);
        self.values += encode(&mut writer)?;
        let length = writer.length();
        self.bytes.extend_from_slice(&bytes[..length]);
        Ok(())
    }
}

/// A column of the codes `codes`.
pub(crate) fn codes_written(codes: &[u64]) -> ColumnHeld {
    let mut column = ColumnHeld::default();
    let mut block = Vec::with_capacity(BLOCK_CODES);
    let mut writer = CodesWriter::new(&mut column, &mut block);
    for &code in codes {
        writer.push(code).unwrap();
    }
    writer.end().unwrap();
    column
}

/// The codes `fill` pushes.
pub(crate) fn codes_pushed(
    fill: impl FnOnce(&mut dyn FnMut(u64) -> std::io::Result<()>) -> std::io::Result<()>,
) -> std::io::Result<Vec<u64>> {
    let mut codes = Vec::new();
    fill(&mut |code| {
        codes.push(code);
        Ok(())
    })?;
    Ok(codes)
}

/// What `read` makes of a column of the codes `codes`.
pub(crate) fn codes_read<Read>(codes: &[u64], read: impl FnOnce(Codes<'_>) -> Read) -> Read {
    let column = codes_written(codes);
    read(Codes::new(&column.bytes, codes.len()))
}

/// The codes of a column of them.
pub(crate) fn codes_of(column: &Column) -> Vec<u64> {
    assert_eq!(column.form, FORM_CODES);
    let count = usize::try_from(column.count).unwrap();
    let mut codes = Codes::new(&column.bytes, count);
    let held = (0..count).map(|_| codes.next().unwrap()).collect();
    codes.end().unwrap();
    held
}

/// `valid`, a minute file, with the codes of its column `id` changed by `edit`, every CRC made to
/// match.
pub(crate) fn minute_with_codes(
    valid: &[u8],
    id: u64,
    edit: impl FnOnce(&mut Vec<u64>),
) -> Vec<u8> {
    let (mut columns, fields) = columns_of(valid, MINUTE_MAGIC);
    let column = columns.iter_mut().find(|column| column.id == id).unwrap();
    let mut codes = codes_of(column);
    edit(&mut codes);
    let written = codes_written(&codes);
    column.count = u32::try_from(written.values).unwrap();
    column.bytes = written.bytes;
    columns_written(&(columns, fields), MINUTE_MAGIC).unwrap()
}

/// What `file` starts with, which says what kind of file it is.
pub(crate) fn magic_of(file: &[u8]) -> [u8; 8] {
    file[..8].try_into().unwrap()
}

/// `valid`, a minute file, with its header changed by `change`, every CRC made to match.
pub(crate) fn minute_with_header(
    valid: &[u8],
    change: impl FnOnce(&mut crate::minute::MinuteHeader),
) -> Vec<u8> {
    use crate::minute::MinuteFile;
    let mut header = MinuteFile::read(valid).unwrap().header().clone();
    change(&mut header);
    let mut buffer = vec![0; 64 * 1024];
    let mut fields = Writer::new(&mut buffer);
    fields.bytes(&header.run).unwrap();
    fields.unsigned(u64::from(header.part)).unwrap();
    fields.unsigned(header.wall_minute).unwrap();
    fields.bytes(&header.boot.to_be_bytes()).unwrap();
    fields.signed(header.retention_offset_ns).unwrap();
    fields.unsigned(header.stamp).unwrap();
    fields
        .unsigned(u64::try_from(header.facts.len()).unwrap())
        .unwrap();
    fields.bytes(&header.facts).unwrap();
    fields
        .unsigned(u64::try_from(header.seconds).unwrap())
        .unwrap();
    for span in &header.spans {
        fields.unsigned(span.seconds).unwrap();
        fields.unsigned(span.elapsed_ns).unwrap();
    }
    let length = fields.length();
    buffer.truncate(length);
    let (columns, _) = columns_of(valid, magic_of(valid));
    columns_written(&(columns, buffer), magic_of(valid)).unwrap()
}

/// `valid`, a file of `period`, with its header changed by `change`, every CRC made to match.
pub(crate) fn period_with_header(
    valid: &[u8],
    period: Period,
    change: impl FnOnce(&mut crate::period::PeriodHeader),
) -> Vec<u8> {
    use crate::period::{HeaderParts, PeriodFile, header_encode};
    let mut header = PeriodFile::read(valid, period).unwrap().header().clone();
    change(&mut header);
    let mut buffer = vec![0; 1024 * 1024];
    let mut fields = Writer::new(&mut buffer);
    let parts = HeaderParts {
        start: header.start,
        stamp: header.stamp,
        left_out: header.left_out,
        places: header.places,
        runs: header.runs,
        apps: header.apps,
        groups: header.groups,
        facts: &header.facts,
        totals: &header.totals,
    };
    header_encode(&parts, &mut fields).unwrap();
    let length = fields.length();
    buffer.truncate(length);
    let (columns, _) = columns_of(valid, period.magic());
    columns_written(&(columns, buffer), period.magic()).unwrap()
}

/// One second of a minute an open file holds: its offset in the minute, its tick number, its
/// elapsed time and its processes.
pub(crate) struct MinuteSecond {
    pub offset: u64,
    pub tick: u64,
    pub elapsed_ns: Option<u64>,
    pub processes: Vec<crate::second::SecondProcess>,
}

/// The minute file sealed from run `run`'s part `part` of wall minute `wall_minute`, holding
/// `seconds`, its processes all of program 0, `tool`, with a whole-Mac CPU reading each second.
pub(crate) fn minute_sealed(
    (run, part, wall_minute): ([u8; 16], u32, u64),
    seconds: &[MinuteSecond],
) -> Vec<u8> {
    use model::programs::Program;

    use crate::minute::MinuteEncoder;
    use crate::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
    use crate::second::{MachineValue, Second, Series, Tick};

    let header = OpenHeader {
        run,
        part,
        wall_minute,
        boot: 1,
        retention_offset_ns: 0,
        facts: &FACTS_NONE,
    };
    let mut writer = OpenFileWriter::new();
    let mut open = Vec::new();
    writer.begin(&header, &mut open).unwrap();
    let mut second = Second::new();
    for one in seconds {
        second.clear();
        second.tick = Tick {
            tick: one.tick,
            wall_ns: (wall_minute * 60 + one.offset) * 1_000_000_000,
            continuous_ns: one.offset,
            awake_ns: one.offset,
            elapsed_ns: one.elapsed_ns,
            sources: 0,
        };
        second.machine.push(MachineValue {
            series: Series {
                reading: 30,
                instance: 0,
            },
            value: 10,
        });
        second.processes.extend(one.processes.iter().copied());
        let programs = |_| Program {
            executable_name: b"tool",
            app_path: None,
        };
        writer.append(&second, programs, &mut open).unwrap();
    }
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(open.as_slice(), &mut file);
    let mut sealed = Vec::new();
    MinuteEncoder::new().encode(&file, 7, &mut sealed).unwrap();
    sealed
}

/// Bytes whose reads fail from `fails_from` on, as a disk that cannot read a file's later blocks,
/// which is no damage to the bytes.
pub(crate) struct FailingSource<'bytes> {
    pub bytes: &'bytes [u8],
    pub fails_from: u64,
}

impl crate::read_at::ReadAt for FailingSource<'_> {
    fn length(&self) -> std::io::Result<u64> {
        self.bytes.length()
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
        let end = offset + u64::try_from(buffer.len()).unwrap();
        if end > self.fails_from {
            return Err(std::io::Error::other("a read the disk failed"));
        }
        self.bytes.read_at(buffer, offset)
    }
}

/// Bytes whose read number `fails_at` fails, and no other, as a disk that recovers.
pub(crate) struct FailingOnceSource<'bytes> {
    pub bytes: &'bytes [u8],
    pub fails_at: usize,
    pub reads: std::cell::Cell<usize>,
}

impl crate::read_at::ReadAt for FailingOnceSource<'_> {
    fn length(&self) -> std::io::Result<u64> {
        self.bytes.length()
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
        let read = self.reads.get();
        self.reads.set(read + 1);
        if read == self.fails_at {
            return Err(std::io::Error::other("a read the disk failed"));
        }
        self.bytes.read_at(buffer, offset)
    }
}

/// Bytes that count how many of the bytes read from them lie within `counted`, ranges of the
/// file each a start and an end, in every read but those from the file's start, which a reader
/// takes for the header each time it opens or reads the file again.
pub(crate) struct CountingSource<'bytes> {
    pub bytes: &'bytes [u8],
    pub counted: Vec<(u64, u64)>,
    pub read: std::cell::Cell<u64>,
}

impl crate::read_at::ReadAt for CountingSource<'_> {
    fn length(&self) -> std::io::Result<u64> {
        self.bytes.length()
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
        let count = self.bytes.read_at(buffer, offset)?;
        if offset == 0 {
            return Ok(count);
        }
        let end = offset + u64::try_from(count).unwrap();
        let within: u64 = self
            .counted
            .iter()
            .map(|&(start, stop)| stop.min(end).saturating_sub(start.max(offset)))
            .sum();
        self.read.set(self.read.get() + within);
        Ok(count)
    }
}

/// Bytes that count the reads made of them, as a disk a cold read waits on once a read.
pub(crate) struct ReadsCounted<'bytes> {
    pub bytes: &'bytes [u8],
    pub reads: std::cell::Cell<u32>,
}

impl crate::read_at::ReadAt for ReadsCounted<'_> {
    fn length(&self) -> std::io::Result<u64> {
        self.bytes.length()
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
        self.reads.set(self.reads.get() + 1);
        self.bytes.read_at(buffer, offset)
    }
}
