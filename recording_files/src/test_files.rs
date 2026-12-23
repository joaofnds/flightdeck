//! The fixtures the crate's tests share: a header's facts, and a minute, hour or day file taken
//! apart into its columns and written again, every CRC made to match, so a test can change one
//! column's decompressed bytes and reach that column's decoder.
use std::sync::LazyLock;

use crate::bounds::FACTS_BYTES_MAX;
use crate::column::{ColumnFile, ColumnFileWriter, FramesCounts, STORED_FRAMES};
use crate::compression::Decompressor;
use crate::facts::{Facts, Level, facts_encode};
use crate::level;
use crate::lines::LineCode;
use crate::minute::MINUTE_MAGIC;
use crate::period::Period;
use crate::summary::{
    High, LineForm, LineSummary, NAMED_VALUES, Name, Named, Reading, named_encode,
};
use crate::varint::{Cursor, Writer};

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
    for entry in file.entries() {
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
        if let Some(decompressed) = column.frames {
            let decompressed = usize::try_from(decompressed).unwrap();
            writer
                .frames_stored(
                    &mut bytes,
                    column.id,
                    FramesCounts {
                        values: count,
                        decompressed_bytes: decompressed,
                    },
                    &column.bytes,
                )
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

/// `sealed`, an hour or a day file of `period` or a minute file where it is none, as Flightdeck
/// 0.7.3 sealed it: each span of a line kept the first of its readings, here `first`, in place of
/// their count and sum.
pub(crate) fn sealed_with_firsts(sealed: &[u8], period: Option<Period>, first: f64) -> Vec<u8> {
    let magic = period.map_or(MINUTE_MAGIC, Period::magic);
    let (mut columns, fields) = columns_of(sealed, magic);
    let mut lines = 0;
    for column in &mut columns {
        let Some((id, spans)) = first_form_of(column.id, period) else {
            continue;
        };
        lines += 1;
        column.id = id;
        (column.bytes, column.count) = firsts_written(&column.bytes, spans, first);
    }
    assert!(lines > 0, "the file keeps a line");
    columns_written(&(columns, fields), magic).unwrap()
}

/// The id that column `id` of a line had before files kept a sum, and the spans of each of its
/// rows, none for another column.
fn first_form_of(id: u64, period: Option<Period>) -> Option<(u64, usize)> {
    use crate::minute::{SPANS, ids as minute_ids};
    use crate::period::ids;
    let Some(period) = period else {
        let minute_ids::Column::LineSummary { code, .. } = minute_ids::column_of(id)? else {
            return None;
        };
        return Some((minute_ids::line_summary(LineForm::First, code), SPANS));
    };
    level::Level::ALL.into_iter().find_map(|level| {
        let (line, chunk): (LineCode, u16) = ids::line_of(level, id)?;
        let first = ids::line(level, (LineForm::First, line), chunk);
        Some((first, period.spans(level)))
    })
}

/// The rows of a line column `bytes` with `first` in place of each count and sum, and how many
/// values they hold.
fn firsts_written(bytes: &[u8], spans: usize, first: f64) -> (Vec<u8>, u32) {
    let mut raw = vec![0; 1 << 20];
    let mut writer = Writer::new(&mut raw);
    let mut cursor = Cursor::new(bytes);
    let mut count = 0;
    while !cursor.is_empty() {
        writer.unsigned(cursor.unsigned().unwrap()).unwrap();
        count += 1;
        for _ in 0..spans {
            let (summary, _) = LineForm::Sum.decode(&mut cursor, u64::MAX).unwrap();
            writer.unsigned(u64::from(summary.high.is_some())).unwrap();
            count += 1;
            let Some(high) = summary.high else {
                continue;
            };
            for value in [first, high.value] {
                let reading = Reading {
                    value: value.to_bits().cast_signed(),
                    elapsed: 1,
                };
                let name = high.name;
                named_encode(Named { reading, name }, &mut writer).unwrap();
                count += u32::try_from(NAMED_VALUES).unwrap();
            }
        }
    }
    let length = writer.length();
    raw.truncate(length);
    (raw, count)
}

/// `valid`, a minute file, with its header changed by `change`, every CRC made to match.
pub(crate) fn minute_with_header(
    valid: &[u8],
    change: impl FnOnce(&mut crate::minute::MinuteHeader),
) -> Vec<u8> {
    use crate::minute::{MINUTE_MAGIC, MinuteFile};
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
    let (columns, _) = columns_of(valid, MINUTE_MAGIC);
    columns_written(&(columns, buffer), MINUTE_MAGIC).unwrap()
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
